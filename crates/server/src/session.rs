//! One accepted connection, from the first UDP packet to `initserver`.
//!
//! This is the server-side counterpart of `tsproto::client::Client`. It drives
//! the same [`Connection`] the client uses — that type is direction-agnostic —
//! and adds the steps that only a server performs: answering `Init0` and `Init2`
//! with `Init1` and `Init3`, building the licence, answering `clientek` with the
//! shared IV, and replying to `clientinit` with `initserver`.
//!
//! # Why the handshake lives outside `Connection`
//!
//! `Connection` already knows how to encrypt, fragment, resend and decode; what it
//! does not know is *what to say*. The client's `client.rs` is the state machine
//! that decides that, and it is written from the client's side. This module is
//! the same state machine from the other side, which is why it can reuse every
//! layer below without reimplementing one.
//!
//! # The order that matters
//!
//! The shared IV cannot be computed when `Init4` arrives, even though that is
//! where `alpha` shows up: the client picks its ephemeral key only after reading
//! `initivexpand2`. So the reply goes out with [`Connection::params`] still empty,
//! and `clientek` is what closes the exchange. Getting this order wrong is not a
//! compile error — it silently derives an IV the client never agrees with, and
//! every later packet dies on its MAC.

use std::net::SocketAddr;

use futures::StreamExt;
use tokio::net::UdpSocket;
use tsproto::connection::{Connection, StreamItem};
use tsproto::resend::ResenderState;
use tsproto_packets::commands::CommandParser;
use tsproto_packets::packets::{C2SInitData, Direction, Flags, OutCommand, PacketType};
use tsproto_types::crypto::EccKeyPubP256;

use crate::handshake::Handshake;

/// What the session knows about a client once it has finished the handshake.
#[derive(Debug, Clone)]
pub struct ClientInfo {
    /// The id assigned in `ConnectedParams`, echoed in every packet header.
    pub client_id: u16,
    /// The nickname the client asked for in `clientinit`.
    pub nickname: String,
    /// The client's long-term public key, as its `clientinitiv` reported it.
    pub key: EccKeyPubP256,
}

/// The result of serving one connection.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// The handshake was refused or the client sent something unexpected.
    #[error("handshake failed: {0}")]
    Handshake(#[from] crate::handshake::HandshakeError),
    /// The connection ended before `clientinit` arrived.
    #[error("the connection ended before the handshake finished")]
    Ended,
    /// A command the server does not answer arrived before `clientinit`.
    #[error("unexpected command `{0}` before clientinit")]
    Unexpected(&'static str),
    /// A connection-level error, e.g. a packet that failed its MAC.
    #[error("connection error: {0}")]
    Connection(#[from] tsproto::Error),
}

/// Serves one client until it sends `clientinit`, then returns what it said.
///
/// The connection is left open: a caller that wants to keep talking to this
/// client takes the [`Connection`] and continues, which is what the world state
/// will do. Keeping the handshake separate from the session loop is what lets
/// this be tested without a world.
pub async fn accept(
    socket: UdpSocket,
    peer: SocketAddr,
    client_id: u16,
) -> Result<(Connection, ClientInfo), SessionError> {
    let mut connection = Connection::new(false, peer, Box::new(socket));
    connection.resender.set_state(ResenderState::Connecting);

    let mut handshake = Handshake::new(peer);
    let mut client_key: Option<EccKeyPubP256> = None;
    // Set once `clientek` has been verified; `clientinit` is only answered after
    // both sides share the IV.
    let mut negotiated = false;

    loop {
        let Some(item) = connection.next().await else {
            return Err(SessionError::Ended);
        };
        let item = item?;

        match item {
            StreamItem::C2SInit(init) => match init.data().data().get_step() {
                // The client opened the exchange; answer with Init1.
                0 => {
                    let C2SInitData::Init0 { random0, .. } = init.data().data() else {
                        return Err(SessionError::Unexpected("Init0"));
                    };
                    connection.send_packet(handshake.answer_init0(random0))?;
                }
                // The client echoed random1; the puzzle is next.
                2 => {
                    connection.send_packet(handshake.answer_init2())?;
                }
                // The client solved the puzzle and sent its key. The reply is
                // `initivexpand2`; the IV is still unknown.
                4 => {
                    let result = handshake.answer_init4(init.data())?;
                    client_key = Some(result.client_key);
                    connection.send_packet(result.reply)?;
                }
                step => {
                    log::warn!("unexpected init step {step}");
                    return Err(SessionError::Unexpected("init step"));
                }
            },
            StreamItem::Command(command) => {
                let content = command.data().packet().content();
                let (name, _) = CommandParser::new(content);
                match name {
                    // The client's ephemeral key. Verifying it and deriving the
                    // IV is the last step before the connection can carry
                    // encrypted commands.
                    b"clientek" => {
                        let params = handshake.answer_clientek(content)?;
                        // `c_id` stays 0 here on purpose. The client only learns
                        // its id from `initserver`'s `aclid`, so everything it
                        // sends up to and including `clientinit` carries 0; the
                        // server checks the header against `params.c_id`, so
                        // assigning the id now would reject the very next packet.
                        connection.params = Some(params);
                        negotiated = true;
                    }
                    b"clientinit" => {
                        if !negotiated {
                            return Err(SessionError::Unexpected("clientinit"));
                        }
                        let nickname = argument_of(content, b"client_nickname").unwrap_or_default();
                        let key = client_key.clone().ok_or(SessionError::Ended)?;

                        connection.send_packet(initserver(client_id, &nickname).into_packet())?;

                        // The client now knows its id and will stamp it on every
                        // packet from here on, so the check has to start agreeing
                        // with it.
                        if let Some(params) = connection.params.as_mut() {
                            params.c_id = client_id;
                        }

                        return Ok((
                            connection,
                            ClientInfo {
                                client_id,
                                nickname,
                                key,
                            },
                        ));
                    }
                    // The client may send `clientupdate`-style noise early; it is
                    // harmless before `clientinit` and the world answers it later.
                    _ => {}
                }
            }
            StreamItem::Error(error) => {
                // A MAC failure lands here, which is what a wrong IV looks like.
                return Err(SessionError::Connection(error));
            }
            _ => {}
        }
    }
}

/// The `initserver` the client needs before it will consider itself connected.
///
/// The body is the minimum a real client accepts: every attribute the client's
/// parser declares required, and nothing optional. `aclid` is the client's own
/// id — the client uses it to recognise itself in later book events, and
/// without it the connection is refused with `NoClientId`.
///
/// The field set is pinned by `crates/core/tests/handshake_contract.rs`, which
/// parses bodies captured from 3.11 and 3.13 servers.
fn initserver(client_id: u16, nickname: &str) -> OutCommand {
    let created = time::OffsetDateTime::now_utc().unix_timestamp();

    let mut cmd = OutCommand::new(
        Direction::S2C,
        Flags::empty(),
        PacketType::Command,
        "initserver",
    );
    // Server identity.
    cmd.write_arg("virtualserver_name", &"litespeak");
    cmd.write_arg("virtualserver_welcomemessage", &"");
    cmd.write_arg("virtualserver_platform", &std::env::consts::OS);
    cmd.write_arg("virtualserver_version", &env!("CARGO_PKG_VERSION"));
    cmd.write_arg("virtualserver_maxclients", &32);
    cmd.write_arg("virtualserver_created", &created);
    cmd.write_arg("virtualserver_codec_encryption_mode", &0);
    cmd.write_arg("virtualserver_hostmessage", &"");
    cmd.write_arg("virtualserver_hostmessage_mode", &0);
    cmd.write_arg("virtualserver_default_server_group", &8);
    cmd.write_arg("virtualserver_default_channel_group", &8);
    cmd.write_arg("virtualserver_id", &1);
    cmd.write_arg("virtualserver_ask_for_privilegekey", &0);
    cmd.write_arg("virtualserver_hostbanner_url", &"");
    cmd.write_arg("virtualserver_hostbanner_gfx_url", &"");
    cmd.write_arg("virtualserver_hostbanner_gfx_interval", &0);
    cmd.write_arg(
        "virtualserver_priority_speaker_dimm_modificator",
        &"-18.0000",
    );
    cmd.write_arg("virtualserver_hostbutton_tooltip", &"");
    cmd.write_arg("virtualserver_hostbutton_url", &"");
    cmd.write_arg("virtualserver_hostbutton_gfx_url", &"");
    cmd.write_arg("virtualserver_name_phonetic", &"");
    cmd.write_arg("virtualserver_icon_id", &0);
    cmd.write_arg("virtualserver_hostbanner_mode", &0);
    cmd.write_arg("virtualserver_channel_temp_delete_delay_default", &0);
    // This client's own state, echoed back.
    cmd.write_arg("acn", &nickname);
    cmd.write_arg("aclid", &client_id);
    cmd.write_arg("pv", &7);
    cmd.write_arg("client_talk_power", &75);
    cmd.write_arg("client_needed_serverquery_view_power", &75);
    cmd
}

/// Reads one string argument out of a command body.
fn argument_of(command: &[u8], wanted: &[u8]) -> Option<String> {
    let (_, mut args) = CommandParser::new(command);
    for item in &mut args {
        if let tsproto_packets::commands::CommandItem::Argument(arg) = item {
            if arg.name() == wanted {
                return arg.value().get_str().ok().map(|s| s.into_owned());
            }
        }
    }
    None
}
