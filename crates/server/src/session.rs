//! One accepted connection: the handshake, then the command loop.
//!
//! This is the server-side counterpart of `tsproto::client::Client`. It drives
//! the same [`Connection`] the client uses — that type is direction-agnostic —
//! and adds the steps that only a server performs: answering the init exchange,
//! building the licence, deriving the shared IV, and then dispatching commands
//! against the world.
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
//!
//! The same is true of `c_id`: the client stamps 0 on everything until
//! `initserver` tells it its id, so the header check must not start before that
//! packet has been sent.
//!
//! # Broadcasts
//!
//! A session owns its `Connection`, so the world cannot send on it. The session
//! registers a channel with the world and selects on it alongside the
//! connection's own stream; packets arriving there are forwarded into the
//! connection. That is the only place a `Connection` is touched, which is what
//! keeps the borrowing honest.

use std::net::SocketAddr;
use std::sync::Arc;

use futures::StreamExt;
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tsproto::connection::{Connection, StreamItem};
use tsproto::resend::ResenderState;
use tsproto_packets::commands::CommandParser;
use tsproto_packets::packets::{C2SInitData, Direction, Flags, OutCommand, OutPacket, PacketType};
use tsproto_types::crypto::EccKeyPubP256;

use crate::commands::{Dispatcher, ServerConfig};
use crate::handshake::Handshake;
use crate::socket::ClientSocket;
use crate::wire::{WriteArg, command as new_command};
use crate::world::World;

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
    /// The server refused the join; the code is the one sent to the client.
    #[error("refused with {0:#06x}")]
    Refused(u32),
}

/// Serves one peer from the first `Init0` until it disconnects.
///
/// `incoming` is the queue the dispatcher fills with this peer's datagrams; the
/// session owns it for the rest of its life. The socket is shared with every
/// other peer, so this function never reads from it directly.
pub async fn serve(
    udp: Arc<UdpSocket>,
    peer: SocketAddr,
    local: SocketAddr,
    incoming: UnboundedReceiver<Vec<u8>>,
    world: Arc<World>,
    config: ServerConfig,
) -> Result<(), SessionError> {
    // The default file root and a table on the stock port; a caller that cares
    // uses `serve_with_files`.
    serve_with_files(
        udp,
        peer,
        local,
        incoming,
        world,
        config,
        std::path::PathBuf::from("files"),
        crate::transfer::Transfers::new(30033, std::path::PathBuf::from("files")),
        None,
        None,
        1,
        None,
        Arc::new(crate::sessions::Sessions::new()),
    )
    .await
}

/// Serves one peer with explicit file-transfer settings.
#[allow(clippy::too_many_arguments)]
pub async fn serve_with_files(
    udp: Arc<UdpSocket>,
    peer: SocketAddr,
    local: SocketAddr,
    incoming: UnboundedReceiver<Vec<u8>>,
    world: Arc<World>,
    config: ServerConfig,
    files_dir: std::path::PathBuf,
    transfers: Arc<crate::transfer::Transfers>,
    shutdown: Option<Arc<std::sync::atomic::AtomicBool>>,
    registry: Option<Arc<crate::registry::Registry>>,
    server_id: u64,
    voice_bind: Option<Arc<dyn Fn(u16) -> std::io::Result<u16> + Send + Sync>>,
    sessions: Arc<crate::sessions::Sessions>,
) -> Result<(), SessionError> {
    serve_resumed(
        udp, peer, local, incoming, world, config, files_dir, transfers, shutdown, registry,
        server_id, voice_bind, None, sessions,
    )
    .await
}

/// Serves one peer, optionally with a session that was handed over.
///
/// A handover gives the new process a session that is already established: the
/// keys are negotiated and the client believes it is connected. Such a session
/// skips the handshake and goes straight to the command loop, because the
/// client would not send a handshake again.
#[allow(clippy::too_many_arguments)]
pub async fn serve_resumed(
    udp: Arc<UdpSocket>,
    peer: SocketAddr,
    local: SocketAddr,
    incoming: UnboundedReceiver<Vec<u8>>,
    world: Arc<World>,
    config: ServerConfig,
    files_dir: std::path::PathBuf,
    transfers: Arc<crate::transfer::Transfers>,
    shutdown: Option<Arc<std::sync::atomic::AtomicBool>>,
    registry: Option<Arc<crate::registry::Registry>>,
    server_id: u64,
    voice_bind: Option<Arc<dyn Fn(u16) -> std::io::Result<u16> + Send + Sync>>,
    resumed: Option<crate::handover::SessionHandover>,
    sessions: Arc<crate::sessions::Sessions>,
) -> Result<(), SessionError> {
    // The socket counts the sends, so the report can tell a server that stopped
    // writing from a peer that stopped answering.
    let sent = Arc::new(std::sync::Mutex::new(crate::diagnostics::Sent::default()));
    let socket = ClientSocket::with_sent(udp, peer, incoming, local, Arc::clone(&sent));
    let mut connection = Connection::new(false, peer, Box::new(socket));
    connection.resender.set_state(ResenderState::Connecting);
    // What this connection last did, so a session that ends can say whether
    // the server stopped sending or the peer stopped answering.
    let mut diagnostics = crate::diagnostics::Diagnostics::new(peer);
    let result = serve_inner(
        &mut connection,
        &mut diagnostics,
        &sent,
        peer,
        world,
        config,
        files_dir,
        transfers,
        shutdown,
        registry,
        server_id,
        voice_bind,
        resumed,
        sessions,
    )
    .await;
    // A session that ended is worth a line: "connection timed out" says the
    // peer stopped answering, but not whether the server had already given up
    // on it.
    let sent = read_sent(&sent);
    diagnostics.last_sent = sent.last.or(diagnostics.last_sent);
    log::info!(
        "session for {peer} ended: {} | {}",
        match &result {
            Ok(()) => "closed".to_string(),
            Err(error) => error.to_string(),
        },
        diagnostics.summary(std::time::Instant::now(), &connection.resender.stats, &sent),
    );
    result
}

/// The session itself, with the diagnostics threaded through.
#[allow(clippy::too_many_arguments)]
async fn serve_inner(
    connection: &mut Connection,
    diagnostics: &mut crate::diagnostics::Diagnostics,
    sent: &Arc<std::sync::Mutex<crate::diagnostics::Sent>>,
    peer: SocketAddr,
    world: Arc<World>,
    config: ServerConfig,
    files_dir: std::path::PathBuf,
    transfers: Arc<crate::transfer::Transfers>,
    shutdown: Option<Arc<std::sync::atomic::AtomicBool>>,
    registry: Option<Arc<crate::registry::Registry>>,
    server_id: u64,
    voice_bind: Option<Arc<dyn Fn(u16) -> std::io::Result<u16> + Send + Sync>>,
    resumed: Option<crate::handover::SessionHandover>,
    sessions: Arc<crate::sessions::Sessions>,
) -> Result<(), SessionError> {
    let mut handshake = Handshake::with_identity(peer, config.identity.clone());
    let mut client_key: Option<EccKeyPubP256> = None;
    let mut negotiated = false;

    // Created before the loop so the session is ready to receive broadcasts the
    // moment it registers, which happens while the handshake's last packet is
    // still in flight.
    let (broadcast_tx, mut broadcasts) = mpsc::unbounded_channel();

    // A session that was handed over is already established: the keys are
    // negotiated and the client thinks it is connected. It skips the
    // handshake, which the client would not answer anyway.
    if let Some(resumed) = resumed {
        return resume_session(
            connection,
            diagnostics,
            sent,
            &mut broadcasts,
            broadcast_tx,
            world,
            config,
            files_dir,
            transfers,
            shutdown,
            registry,
            server_id,
            voice_bind,
            resumed,
            sessions,
        )
        .await;
    }

    // Handshake. The loop ends when `clientinit` arrives, which is also the first
    // point at which the client has an identity and a nickname.
    let (client_id, nickname, dispatcher) = loop {
        let Some(item) = connection.next().await else {
            return Err(SessionError::Ended);
        };
        let item = item?;

        match item {
            StreamItem::C2SInit(init) => match init.data().data().get_step() {
                0 => {
                    let C2SInitData::Init0 { random0, .. } = init.data().data() else {
                        return Err(SessionError::Unexpected("Init0"));
                    };
                    log_outgoing(peer, &handshake.answer_init0(random0));
                    connection.send_packet(handshake.answer_init0(random0))?;
                }
                2 => {
                    log_outgoing(peer, &handshake.answer_init2());
                    connection.send_packet(handshake.answer_init2())?;
                }
                4 => {
                    match handshake.answer_init4(init.data()) {
                        Ok(result) => {
                            client_key = Some(result.client_key);
                            log_outgoing(peer, &result.reply);
                            connection.send_packet(result.reply)?;
                        }
                        // The client retransmitted `Init4` after the session
                        // that issued its puzzle ended. A fresh `Init3` lets it
                        // solve a new one; refusing the packet ended the
                        // connection and the client retried into the same wall.
                        Err(crate::handshake::HandshakeError::PuzzleMissing) => {
                            log::debug!("Init4 without a puzzle: sending a fresh Init3");
                            let init3 = handshake.answer_init2();
                            log_outgoing(peer, &init3);
                            connection.send_packet(init3)?;
                        }
                        Err(error) => return Err(error.into()),
                    }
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
                    b"clientek" => {
                        let params = handshake.answer_clientek(content)?;
                        connection.params = Some(params);
                        negotiated = true;
                    }
                    b"clientinit" => {
                        if !negotiated {
                            return Err(SessionError::Unexpected("clientinit"));
                        }
                        let key = client_key.as_ref().ok_or(SessionError::Ended)?;

                        // `clientinit` carries everything that decides whether
                        // this client may join; `admit` makes that decision, so
                        // the refusal codes live in one testable place instead
                        // of inline here.
                        let mut request = crate::admission::Request::parse(content);
                        request.uid = key.get_uid();
                        // The stock client sends its myTeamSpeak ID as
                        // `myTeamspeakId` together with `userPubKey`/`authSign`
                        // over this connection's challenge. Only a proof that
                        // actually verifies becomes `myteamspeak_id`; the raw
                        // `client_myteamspeak_id` is a claim, not evidence.
                        // An empty/unverified ID makes the client show
                        // "could not validate your myTeamSpeak ID".
                        if let Some(params) = connection.params.as_ref() {
                            request.myteamspeak_id =
                                request.verified_myteamspeak_id(&params.shared_iv);
                            if request.myteamspeak_id.is_none()
                                && request.my_teamspeak_id_raw.is_some()
                                && request.user_pub_key.is_some()
                                && request.auth_sign.is_some()
                            {
                                log::warn!(
                                    "client sent a myTeamSpeak ID with an invalid signature"
                                );
                            }
                        }

                        let uid = request.uid.clone();
                        let is_banned = |state: &crate::world::State| {
                            state.is_banned(&uid, &peer.ip().to_string(), &request.nickname)
                        };
                        let admission = world.with_state(|state| {
                            crate::admission::admit(state, &request, is_banned)
                        });
                        // The first client to ever join becomes the admin, or the
                        // server would have nobody who may configure it.
                        let admission = match admission {
                            Ok(admission) => {
                                // A fast reconnect on a new UDP source port left
                                // the same machine's old session registered. Drop
                                // it and announce the departure before the new
                                // client is added, so the member list sees one
                                // connection under the base name.
                                //
                                // The old connection is told *why* before it is
                                // dropped: a client that is silently cut off
                                // reconnects, replaces the new session in turn,
                                // and the two tabs fight forever. A kick is a
                                // reason the stock client understands, and it
                                // does not reconnect after one.
                                if let Some(stale) = admission.replaced {
                                    let old = world
                                        .with_state(|state| state.clients.get(&stale).cloned());
                                    if let Some(old) = old {
                                        let mut kick = new_command("notifyclientleftview");
                                        kick.arg("reasonid", 5u32);
                                        kick.arg(
                                            "reasonmsg",
                                            "another connection replaced this one",
                                        );
                                        kick.arg("clid", old.id);
                                        kick.arg("cfid", old.channel);
                                        kick.arg("ctid", 0u64);
                                        kick.arg("invokerid", 0u16);
                                        kick.arg("invokername", "");
                                        kick.arg("invokeruid", "");
                                        world.send_to(stale, &kick.into_packet());
                                    }
                                    if let Some(left) = world.remove(stale) {
                                        world.broadcast(None, &left);
                                    }
                                }
                                if admission.became_admin {
                                    log::info!(
                                        "`{}` is the first client and becomes Server Admin",
                                        admission.nickname
                                    );
                                } else if admission.became_operator {
                                    log::info!(
                                        "`{}` is the operator and gets the Admin Server Query overlay",
                                        admission.nickname
                                    );
                                }
                                admission
                            }
                            Err(refused) => {
                                log::warn!(
                                    "refusing `{}` (uid `{}`) from {peer}: error {:#06x}",
                                    request.nickname,
                                    request.uid,
                                    refused.0
                                );
                                // A refusal is answered with the error packet the
                                // client turns into a message; no `initserver`,
                                // because the client must not believe it joined.
                                let mut error = new_command("error");
                                error.arg("id", refused.0);
                                // The identity-level refusal puts the needed
                                // level in `msg`; the client parses it as a
                                // number and raises its own key to that level.
                                if refused.0 == crate::admission::error::IDENTITY_LEVEL {
                                    let needed = world.with_state(|state| {
                                        state.settings.needed_identity_security_level
                                    });
                                    error.arg("msg", needed);
                                } else {
                                    error.arg("msg", refusal_message(refused.0));
                                }
                                let err = error.into_packet();
                                log_outgoing(peer, &err);
                                connection.send_packet(err)?;
                                // `send_packet` only queues the packet; the UDP
                                // write happens when the connection is polled.
                                // Returning here would drop the queue with it,
                                // and the client would see a silent timeout
                                // instead of the refusal — it would never learn
                                // the nickname is taken, so it would never retry
                                // with a different one.
                                flush(connection).await;
                                return Err(SessionError::Refused(refused.0));
                            }
                        };

                        // The client id is allocated now, not when the socket was
                        // accepted: nothing before `clientinit` identifies the
                        // client, and allocating early would burn ids on peers
                        // that never finish the handshake.
                        let client = world.with_state(|state| {
                            let (id, _) = state.add_client(
                                request.uid.clone(),
                                admission.nickname.clone(),
                                request.version.clone(),
                                request.platform.clone(),
                            );
                            let client = state.clients.get_mut(&id).expect("just inserted");
                            client.database_id = admission.database_id;
                            client.channel = admission.channel;
                            client.hwid = request.hwid.clone();
                            client.server_groups = admission.server_groups.clone();
                            client.channel_group = admission.channel_group;
                            client.input_muted = request.input_muted;
                            client.output_muted = request.output_muted;
                            client.input_hardware = request.input_hardware;
                            client.output_hardware = request.output_hardware;
                            client.is_away = request.away;
                            client.away_message = request.away_message.clone();
                            client.description = request.description.clone();
                            client.meta_data = request.meta_data.clone();
                            // myTeamSpeak account data travels only when the
                            // proof verified; `store_myteamspeak_fields` drops
                            // everything for an unverified ID.
                            request.store_myteamspeak_fields(client);
                            client.signed_badges =
                                request.signed_badges.clone().unwrap_or_default();
                            // The address is only known here. `banclient`
                            // records it so an IP ban from the member list is a
                            // real IP ban, not a uid-only one.
                            client.ip = peer.ip().to_string();
                            client.port = peer.port();
                            // Resolve talk power from the groups and channel
                            // this client actually has, before the first move
                            // check can read it.
                            state.refresh_talk_power();
                            let client = state.clients.get(&id).expect("just inserted");
                            client.clone()
                        });
                        let client_id = client.id;
                        diagnostics.client_id = Some(client_id);
                        let experiment = JoinExperiment::from_env();
                        let has_token = |token: &str| {
                            std::env::var("LITESPEAK_EXPERIMENT")
                                .unwrap_or_default()
                                .split(',')
                                .any(|part| part.trim() == token)
                        };

                        // Built here, not only for the command loop: the
                        // `notifyserverupdated` that a stock server sends right
                        // after `initserver` is produced by the same dispatcher.
                        let mut dispatcher = Dispatcher::with_files(
                            world.clone(),
                            config.clone(),
                            files_dir,
                            transfers,
                        );
                        dispatcher.shutdown = shutdown;
                        dispatcher.registry = registry;
                        dispatcher.server_id = server_id;
                        dispatcher.voice_bind = voice_bind;

                        // Register *before* the client is told it joined. A kick
                        // that lands between adding the client and registering
                        // it would drop the peer from a table it is not in yet,
                        // and the session would never learn — a client the world
                        // considers gone but that stays connected. Registering
                        // first means `disconnect` always closes this channel.
                        world.register(client_id, broadcast_tx);

                        let init = initserver(
                            client_id,
                            &client,
                            &admission.nickname,
                            &config,
                            server_id,
                            content,
                        );
                        if experiment.error.as_deref() == Some("clientinit") {
                            let mut ok = new_command("error");
                            ok.arg("id", 0);
                            ok.arg("msg", "ok");
                            let packet = ok.into_packet();
                            log_outgoing(connection.address, &packet);
                            connection.send_packet(packet)?;
                        }
                        log_outgoing(peer, &init);
                        connection.send_packet(init)?;
                        if experiment.error.as_deref() == Some("afterinit") {
                            let mut ok = new_command("error");
                            ok.arg("id", 0);
                            ok.arg("msg", "ok");
                            let packet = ok.into_packet();
                            log_outgoing(connection.address, &packet);
                            connection.send_packet(packet)?;
                        }
                        // `initserver` gives the client its id. Start checking
                        // headers now, before the loop below reads its first
                        // post-init command: a stock client stamps that command
                        // with the assigned id, while its acks for `initserver`
                        // itself may still carry 0 (the unassigned id is
                        // tolerated by the codec).
                        if !experiment.cid_after
                            && let Some(params) = connection.params.as_mut()
                        {
                            params.c_id = client_id;
                        }
                        // The enter view is not sent here. A client refuses a
                        // book notification until `channellist` has moved it
                        // from "connected" to "establishing", and the landing
                        // `channellist` below is the only thing that does that.
                        // A TeamSpeak 6 client answered `not connected` (0x0702)
                        // when the enter view came first, stopped acknowledging
                        // and timed out 30 s later. The official order is
                        // `initserver`, landing `channellist`, enter view, rest
                        // of the tree, `channellistfinished`.
                        //
                        // The handshake is over, so the resender moves to its
                        // connected state. Leaving it in `Connecting` keeps the
                        // 5-second timeout instead of the 30-second one, and
                        // under a burst of connections a healthy session is then
                        // dropped for one unacked packet — the server logs
                        // "Packet was not acked" for a client that is still
                        // there. The client does the same switch when it receives
                        // this packet.
                        connection.resender.set_state(ResenderState::Connected);

                        // The stock client sends a command (`updatemytsdata`,
                        // `clientupdate`) right after `initserver` and only
                        // moves to "establishing connection" once that command
                        // has a reply. A notification that arrives before that
                        // reply is dropped with `not connected`. Wait for the
                        // first post-init command, answer it, then announce.
                        // A client that sends nothing (or a broken one) must
                        // not hang the join, so the wait has a bound.
                        let mut deferred: Vec<Vec<u8>> = Vec::new();
                        if experiment.wait.is_none() {
                            let deadline =
                                std::time::Instant::now() + std::time::Duration::from_millis(100);
                            while std::time::Instant::now() < deadline {
                                let left =
                                    deadline.saturating_duration_since(std::time::Instant::now());
                                let Some(item) = tokio::time::timeout(left, connection.next())
                                    .await
                                    .ok()
                                    .flatten()
                                else {
                                    break;
                                };
                                match item? {
                                    StreamItem::Command(command) => {
                                        let content = command.data().packet().content().to_vec();
                                        let (name, _) = CommandParser::new(&content);
                                        if name == b"clientdisconnect" {
                                            // The client asked to leave before
                                            // the join announcements finished; a
                                            // replay through the dispatcher would
                                            // answer `command not found`.
                                            goodbye(connection, &world, client_id, &content, false)
                                                .await?;
                                            return Ok(());
                                        }
                                        // Only these are safe to answer
                                        // before the tree: their replies
                                        // reference no channel, so the
                                        // client can take them even though
                                        // it has not learned the tree yet.
                                        // Other replies (channel
                                        // notifications) reference a
                                        // channel the client has not
                                        // learned yet; those commands are
                                        // left unanswered for the normal
                                        // loop to handle after the join.
                                        //
                                        // `updatemytsdata` is here because
                                        // a TS6 client sends it right
                                        // after `initserver` and waits for
                                        // its reply before it moves on.
                                        // Deferring it meant the server
                                        // pushed the whole tree first,
                                        // the client saw a notification
                                        // before the reply it was
                                        // waiting for, stopped
                                        // acknowledging, and the
                                        // session timed out 30 seconds
                                        // later.
                                        if matches!(
                                            name,
                                            b"servergetvariables"
                                                | b"servervariables"
                                                | b"updatemytsdata"
                                                | b"clientupdate"
                                                | b"connectioninfoautoupdate"
                                        ) {
                                            // Answer as the joining client, not as
                                            // client 0. Client 0 is the unassigned
                                            // query identity; a stock client sends
                                            // `clientupdate` right after
                                            // `initserver`, and answering it as 0
                                            // returned `client_invalid_id`
                                            // (0x0200), which the desktop client
                                            // shows as "invalid clientID".
                                            for packet in dispatcher.handle(client_id, &content) {
                                                log_outgoing(connection.address, &packet);
                                                connection.send_packet(packet)?;
                                            }
                                            // The client only sends this
                                            // after processing `initserver`;
                                            // no reason to keep sitting in
                                            // the wait window once it is
                                            // answered.
                                            break;
                                        } else if name.starts_with(b"ft")
                                            || name == b"download"
                                            || name == b"upload"
                                        {
                                            // File transfer commands do not
                                            // touch the channel book; run
                                            // them now instead of delaying
                                            // the transfer behind the wait.
                                            // Still as the joining client: the
                                            // handlers may read its identity.
                                            for packet in dispatcher.handle(client_id, &content) {
                                                log_outgoing(connection.address, &packet);
                                                connection.send_packet(packet)?;
                                            }
                                        } else {
                                            log::debug!(
                                                "C2S (wait) {}",
                                                String::from_utf8_lossy(name)
                                            );
                                            deferred.push(content);
                                        }
                                    }
                                    StreamItem::Error(error) => {
                                        return Err(SessionError::Connection(error));
                                    }
                                    _ => {}
                                }
                            }
                        }
                        if experiment.delay_ms > 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(
                                experiment.delay_ms,
                            ))
                            .await;
                        }

                        // The wait window may have carried the client's
                        // myTeamSpeak badge upload. Rebuild the enter view from
                        // the current client so the badges are on its first
                        // row; the copy built before the wait has none.
                        let client = world
                            .with_state(|state| state.clients.get(&client_id).cloned())
                            .unwrap_or(client);
                        // The self row is subscription data, not a live
                        // announcement: a 3.6.2 client asserts on its own row
                        // when it arrives with `reasonid=0`.
                        let avatar_hash = crate::files::AvatarFiles::new(
                            &dispatcher.files_dir,
                            dispatcher.server_id,
                        )
                        .hash(&client.uid);
                        let enter =
                            enter_packet(&client, &avatar_hash, true, ENTER_REASON_SUBSCRIPTION);

                        // A 3.13.9 sends the default channel to the client
                        // before its own enter view (captured from a live
                        // server). Without it the client has no channel to put
                        // the entering client in, rejects the enter view with
                        // `not connected`, and then gives up on the connection.
                        // It does not send `notifyserverupdated` during the join;
                        // the client already has the server fields from
                        // `initserver`.
                        let mode = world.with_state(|state| state.settings.codec_encryption_mode);
                        // The stock client only moves from "connected" to
                        // "establishing" on a `channellist` command, so the tree
                        // is pushed before the join announcements. The
                        // terminating `channellistfinished` comes after the
                        // client's own enter view, because that handler asserts
                        // the client's book row exists.
                        let mut rest_of_tree: Vec<(crate::world::Channel, u32)> = Vec::new();
                        if !has_token("list=0") {
                            // The landing packet carries the channel the
                            // client landed in, alone; the rest of the tree
                            // follows the client's own enter view. A stock
                            // server sends exactly this, and the desktop client
                            // renders the tree in the order the rows arrive
                            // across the packets.
                            //
                            // It must be the client's *own* channel, not the
                            // default one: a client that reconnects lands in the
                            // channel it was last in, and its own enter view
                            // carries that channel (`ctid`). Sending the
                            // default here instead leaves the client without a
                            // position for itself, and the first time it moves
                            // it reports `Unknown Client moving ... from
                            // channelID: 4294967295` and disconnects with
                            // `invalid clientID`.
                            let rows = ordered_channels(&world);
                            let landing = landing_rows(&rows, client.channel);
                            rest_of_tree = rows
                                .iter()
                                .filter(|(channel, _)| {
                                    !landing.iter().any(|(landed, _)| landed.id == channel.id)
                                })
                                .cloned()
                                .collect();
                            let list = channel_list_packet(&landing, mode);
                            let list = if let Some(value) = std::env::var("LITESPEAK_EXPERIMENT")
                                .unwrap_or_default()
                                .split(',')
                                .find_map(|part| {
                                    part.trim()
                                        .strip_prefix("cid=")
                                        .map(|value| value.to_string())
                                }) {
                                let text = String::from_utf8_lossy(list.content())
                                    .replace("cid=1 ", &format!("cid={value} "));
                                let mut packet = OutPacket::new_with_dir(
                                    Direction::S2C,
                                    Flags::empty(),
                                    PacketType::Command,
                                );
                                packet.data_mut().extend_from_slice(text.as_bytes());
                                packet
                            } else {
                                list
                            };
                            let list = if has_token("list=low") {
                                let text = String::from_utf8_lossy(list.content()).into_owned();
                                let mut packet = OutPacket::new_with_dir(
                                    Direction::S2C,
                                    Flags::empty(),
                                    PacketType::CommandLow,
                                );
                                packet.data_mut().extend_from_slice(text.as_bytes());
                                packet
                            } else {
                                list
                            };
                            log_outgoing(peer, &list);
                            log::debug!(
                                "S2C channellist body {}",
                                String::from_utf8_lossy(list.content())
                            );
                            connection.send_packet(list)?;
                        }

                        let invoker = (admission.nickname.clone(), client.uid.clone());
                        let landing =
                            world.with_state(|state| state.channels.get(&client.channel).cloned());
                        let late_landing = std::env::var("LITESPEAK_EXPERIMENT")
                            .unwrap_or_default()
                            .split(',')
                            .any(|part| part.trim() == "landing=late");
                        // No `notifychannelcreated` here. Every channel the
                        // client knows comes from the single `channellist`
                        // above; announcing one again re-adds its cid and the
                        // client answers `invalid channelID` (0x300).

                        let skip_enter = std::env::var("LITESPEAK_EXPERIMENT")
                            .unwrap_or_default()
                            .split(',')
                            .any(|part| part.trim() == "enter=0");

                        // Announce the newcomer: the others need to hear about it,
                        // and it needs its own `notifycliententerview` to fill its
                        // book. Sent directly as well as broadcast: the broadcast
                        // reaches this peer through the session channel, but the
                        // command loop has not started polling it yet, and under
                        // load that queued packet can be missed. Sending it on the
                        // connection that is already being driven here makes the
                        // newcomer's own row unconditional. The client ignores a
                        // duplicate it already has.
                        if !skip_enter {
                            log_outgoing(peer, &enter.clone());
                            connection.send_packet(enter.clone())?;
                            // The others get the enter view without the client's
                            // metadata blob; the TS6 account token stays on the
                            // client's own connection. The live reason (`0`) is
                            // what makes them print "connected to channel".
                            let public_enter =
                                enter_packet(&client, &avatar_hash, false, ENTER_REASON_LIVE);
                            world.broadcast(Some(client_id), &public_enter);
                        }
                        // The rest of the tree, in batches, after the client's
                        // own enter view. A stock 3.13.9 sends the landing
                        // channel alone, then the enter view, then the tree in
                        // batches of four rows. The desktop client renders the
                        // tree in the order the rows arrive across the packets,
                        // and it rejects a channel id it already has, so the
                        // landing channel is not repeated here.
                        for batch in rest_of_tree.chunks(CHANNEL_LIST_BATCH) {
                            let list = channel_list_packet(batch, mode);
                            log_outgoing(peer, &list);
                            log::debug!(
                                "S2C channellist body {}",
                                String::from_utf8_lossy(list.content())
                            );
                            connection.send_packet(list)?;
                        }

                        // A client that joined while another was mid-handshake
                        // missed that one's announcement, because broadcasts only
                        // reach registered sessions. Replaying the current
                        // members closes that window; the client ignores a
                        // duplicate it already has.
                        //
                        // This has to come after the rest of the tree. An enter
                        // view carries the member's channel id (`ctid`); a client
                        // that only has the landing channel in its book rejects
                        // a member in another channel with
                        // `Unknown "to"-channel in Client move` / invalid
                        // channelID and drops the connection. The subscription
                        // reason keeps the replay silent: a client joining a
                        // populated server must not print one notification per
                        // member already there.
                        for other in world.others(client_id) {
                            if skip_enter {
                                continue;
                            }
                            let other_hash = crate::files::AvatarFiles::new(
                                &dispatcher.files_dir,
                                dispatcher.server_id,
                            )
                            .hash(&other.uid);
                            let other_enter =
                                enter_packet(&other, &other_hash, false, ENTER_REASON_SUBSCRIPTION);
                            log_outgoing(peer, &other_enter);
                            connection.send_packet(other_enter)?;
                        }

                        // `channellistfinished` only after the client has its
                        // own book row: the stock handler asserts the row
                        // exists, and the enter view above creates it. By then
                        // `channellist` has already moved the client to
                        // "establishing", so the enter view was accepted.
                        if !std::env::var("LITESPEAK_EXPERIMENT")
                            .unwrap_or_default()
                            .split(',')
                            .any(|part| part.trim() == "finished=0")
                        {
                            // A live server sends this without arguments; in
                            // this join sequence the stock client only
                            // completes when the channel id is present.
                            // A live server sends this bare; any argument is
                            // an extra field the client does not expect.
                            let mut finished = new_command("channellistfinished").into_packet();
                            if std::env::var("LITESPEAK_EXPERIMENT")
                                .unwrap_or_default()
                                .split(',')
                                .any(|part| part.trim() == "fin=low")
                            {
                                let text = String::from_utf8_lossy(finished.content()).into_owned();
                                let mut packet = OutPacket::new_with_dir(
                                    Direction::S2C,
                                    Flags::empty(),
                                    PacketType::CommandLow,
                                );
                                packet.data_mut().extend_from_slice(text.as_bytes());
                                finished = packet;
                            }
                            log_outgoing(peer, &finished);
                            connection.send_packet(finished)?;
                        }
                        // The group tables and the client's own permission
                        // values. A live server pushes them unprompted right
                        // after the channel tree; the stock client never asks,
                        // and without them the group labels stay unresolved and
                        // the channel dialogs stay disabled.
                        if !has_token("book=0") {
                            for packet in dispatcher.join_book(client_id) {
                                log_outgoing(connection.address, &packet);
                                connection.send_packet(packet)?;
                            }
                        }
                        for content in if has_token("defer=0") {
                            Vec::new()
                        } else {
                            deferred
                        } {
                            let (name, _) = CommandParser::new(&content);
                            log::debug!("C2S (deferred) {}", String::from_utf8_lossy(name));
                            // The tree was already pushed during the join; a
                            // replayed `channellist` would apply it twice and
                            // the client rejects the duplicate ids/names.
                            if name == b"channellist" || name == b"channelsubscribeall" {
                                continue;
                            }
                            if name == b"clientdisconnect" {
                                // The leave arrived during the join window.
                                // Answer it with the same goodbye the runner
                                // sends, not `command not found`.
                                goodbye(connection, &world, client_id, &content, true).await?;
                                return Ok(());
                            }
                            // Replay as the joining client, never as client 0:
                            // a guest's early command must still be checked.
                            for packet in dispatcher.handle(client_id, &content) {
                                log_outgoing(connection.address, &packet);
                                connection.send_packet(packet)?;
                            }
                        }
                        if late_landing && let Some(landing) = landing.as_ref() {
                            let packet = crate::commands::channel_created_packet(
                                landing, client_id, &invoker, mode,
                            );
                            log_outgoing(connection.address, &packet);
                            connection.send_packet(packet)?;
                        }

                        // Offline messages are delivered once, on the connect
                        // that follows the one they were sent for. A client
                        // cannot ask for them before it is in, and a server that
                        // only answered `messagelist` would never show them in a
                        // shell that does not poll.
                        let pending = world.with_state(|state| {
                            state
                                .messages
                                .iter()
                                .filter(|m| m.uid == request.uid && !m.read)
                                .cloned()
                                .collect::<Vec<_>>()
                        });
                        for message in pending {
                            let mut cmd = new_command("notifymessage");
                            cmd.arg("msgid", message.id);
                            cmd.arg("cluid", &message.uid);
                            cmd.arg("subject", &message.subject);
                            cmd.arg("message", &message.message);
                            cmd.arg("timestamp", message.timestamp);
                            let packet = cmd.into_packet();
                            log_outgoing(connection.address, &packet);
                            connection.send_packet(packet)?;
                            // Delivered once. The client can still list and read
                            // it; a shell that shows a toast should not repeat
                            // the same message on every reconnect.
                            world.with_state(|state| {
                                if let Some(stored) =
                                    state.messages.iter_mut().find(|m| m.id == message.id)
                                {
                                    stored.read = true;
                                }
                            });
                        }

                        break (client_id, admission.nickname, dispatcher);
                    }
                    _ => {}
                }
            }
            StreamItem::Error(error) => {
                return Err(SessionError::Connection(error));
            }
            _ => {}
        }
    };

    log::info!("client {client_id} (`{nickname}`) joined from {peer}");

    let result = run_command_loop(
        connection,
        &mut broadcasts,
        &dispatcher,
        client_id,
        &world,
        diagnostics,
        sent,
        &sessions,
    )
    .await;

    // Leaving is announced whether the loop ended cleanly or not: the other
    // clients must not keep a member who is gone.
    if let Some(left) = world.remove(client_id) {
        world.broadcast(None, &left);
    }
    log::info!("client {client_id} (`{nickname}`) left");

    result
}

/// Picks up a session that was handed over from another process.
///
/// The client is still connected and believes it is: it has the keys, it has
/// the packet numbering, and it is sending commands. The server that took
/// over picks the session up where the old one left it, so the client never
/// notices that the process under it changed.
///
/// The client is *not* sent the enter view again. It already has the row,
/// and a second one would make it believe the client it is looking at is a
/// different one.
#[allow(clippy::too_many_arguments)]
async fn resume_session(
    connection: &mut Connection,
    diagnostics: &mut crate::diagnostics::Diagnostics,
    sent: &Arc<std::sync::Mutex<crate::diagnostics::Sent>>,
    broadcasts: &mut UnboundedReceiver<OutPacket>,
    broadcast_tx: mpsc::UnboundedSender<OutPacket>,
    world: Arc<World>,
    config: ServerConfig,
    files_dir: std::path::PathBuf,
    transfers: Arc<crate::transfer::Transfers>,
    shutdown: Option<Arc<std::sync::atomic::AtomicBool>>,
    registry: Option<Arc<crate::registry::Registry>>,
    server_id: u64,
    voice_bind: Option<Arc<dyn Fn(u16) -> std::io::Result<u16> + Send + Sync>>,
    resumed: crate::handover::SessionHandover,
    sessions: Arc<crate::sessions::Sessions>,
) -> Result<(), SessionError> {
    let client_id = resumed.client_id;
    // The keys and the packet numbering come back, so the client keeps
    // talking to the same session.
    resumed.session.import(connection);
    // The connection is established; the resender's state says so.
    connection.resender.set_state(ResenderState::Connected);

    // The client row is already in the world: the handover carried it. What
    // is missing is the live session, which is what the world uses to reach
    // the client.
    let nickname = world
        .with_state(|state| {
            state
                .clients
                .get(&client_id)
                .map(|client| client.nickname.clone())
        })
        .unwrap_or_default();

    let mut dispatcher =
        Dispatcher::with_files(world.clone(), config.clone(), files_dir, transfers);
    dispatcher.shutdown = shutdown;
    dispatcher.registry = registry;
    dispatcher.server_id = server_id;
    dispatcher.voice_bind = voice_bind;

    // Register the session so the broadcasts reach it. The client was
    // announced to the others by the old process, so nothing is announced
    // again.
    world.register(client_id, broadcast_tx);
    diagnostics.client_id = Some(client_id);

    log::info!(
        "client {client_id} (`{nickname}`) resumed from a handover at {peer}",
        peer = resumed.peer
    );

    let result = run_command_loop(
        connection,
        broadcasts,
        &dispatcher,
        client_id,
        &world,
        diagnostics,
        sent,
        &sessions,
    )
    .await;

    // Leaving is announced whether the loop ended cleanly or not: the other
    // clients must not keep a member who is gone.
    if let Some(left) = world.remove(client_id) {
        world.broadcast(None, &left);
    }
    log::info!("client {client_id} (`{nickname}`) left");

    result
}

/// The `notifycliententerview` the stock client expects.
///
/// The official builder writes `cfid`, `ctid`, `reasonid` first, and the stock
/// parser is positional; `client_is_sticky` is not a message field at all.
/// Runtime switches for join-packet experiments.
///
/// `LITESPEAK_EXPERIMENT` is a comma-separated list of `name=value` tokens
/// (`error=clientinit`, `error=afterinit`, `wait=none`, `wait=ack`,
/// `delay=300`, `cid=after`, `groups=211`,
/// `groups=empty`, `welcome=1`, `defaults=official`). With no
/// variable set the behaviour is the shipped one. It exists so one binary can
/// try several packet orders without a rebuild; the trial matrix in `tools/`
/// drives it.
#[derive(Clone, Debug, Default)]
struct JoinExperiment {
    error: Option<String>,
    wait: Option<String>,
    delay_ms: u64,
    cid_after: bool,
    groups: Option<String>,
    welcome: bool,
    defaults_official: bool,
}

impl JoinExperiment {
    fn from_env() -> Self {
        let raw = std::env::var("LITESPEAK_EXPERIMENT").unwrap_or_default();
        let mut experiment = Self::default();
        for part in raw.split(',') {
            let token = part.trim();
            if token.is_empty() {
                continue;
            }
            if let Some(value) = token.strip_prefix("error=") {
                experiment.error = Some(value.to_string());
            } else if let Some(value) = token.strip_prefix("wait=") {
                experiment.wait = Some(value.to_string());
            } else if let Some(value) = token.strip_prefix("delay=") {
                experiment.delay_ms = value.parse().unwrap_or(0);
            } else if let Some(value) = token.strip_prefix("groups=") {
                experiment.groups = Some(value.to_string());
            } else if token == "cid=after" {
                experiment.cid_after = true;
            } else if token == "welcome=1" {
                experiment.welcome = true;
            } else if token == "defaults=official" {
                experiment.defaults_official = true;
            }
        }
        experiment
    }
}

/// How many rows one `channellist` packet carries after the landing packet.
///
/// A stock 3.13.9 sends the tree in batches of this size.
const CHANNEL_LIST_BATCH: usize = 4;

/// The channels of a `channellist` packet, in the official linked-list order.
///
/// `channel_order` is the id of the previous sibling, not a sort index, so the
/// tree order is the chain: first the channel with `order=0`, then the one
/// whose `order` names it, and so on.
fn ordered_channels(world: &World) -> Vec<(crate::world::Channel, u32)> {
    world.with_state(|state| {
        crate::world::State::ordered_channel_ids(&state.channels)
            .into_iter()
            .filter_map(|id| state.channels.get(&id))
            .map(|channel| {
                let occupants = state
                    .clients
                    .values()
                    .filter(|c| c.channel == channel.id)
                    .count() as u32;
                (channel.clone(), occupants)
            })
            .collect::<Vec<_>>()
    })
}

/// A `channellist` packet holding the given rows.
///
/// A stock server splits the tree over several packets — the default channel
/// alone first, then the rest in batches — and the desktop client renders the
/// tree in the order the rows arrive across those packets. One packet with
/// every row renders the same tree, but the split is what the official client
/// expects, and the landing packet has to be the default channel alone.
fn channel_list_packet(rows: &[(crate::world::Channel, u32)], mode: u32) -> OutPacket {
    let mut cmd = new_command("channellist");
    for (i, (channel, clients)) in rows.iter().enumerate() {
        if i > 0 {
            cmd.start_new_part();
        }
        crate::commands::write_channel_list_part(&mut cmd, channel, *clients, mode);
    }
    cmd.into_packet()
}

/// The rows of the first `channellist` a joining client receives.
///
/// It is the channel the client landed in, alone — not the default channel.
/// A client that reconnects lands in the channel it was last in, and its own
/// enter view names that channel; a landing packet that names another one
/// leaves the client with no position for itself, and its first move fails with
/// `invalid clientID`. The default is only the fallback for a channel that has
/// gone away between the admission and this point.
fn landing_rows(
    rows: &[(crate::world::Channel, u32)],
    client_channel: u64,
) -> Vec<(crate::world::Channel, u32)> {
    if let Some(index) = rows
        .iter()
        .position(|(channel, _)| channel.id == client_channel)
    {
        return vec![rows[index].clone()];
    }
    let default = rows
        .iter()
        .position(|(channel, _)| channel.is_default)
        .unwrap_or(0);
    rows.get(default).cloned().into_iter().collect()
}

/// `reasonid` for the initial book fill: every client the joining member learns
/// about, itself included. A stock client treats this as subscription data and
/// stays silent; a 3.6.2 client asserts (`clientID != m_clientID`) when its own
/// row arrives with `0`.
const ENTER_REASON_SUBSCRIPTION: u8 = 2;
/// `reasonid` for a client joining while others are connected. The stock client
/// prints its "connected to channel" notification for this one.
const ENTER_REASON_LIVE: u8 = 0;

fn enter_packet(
    client: &crate::world::Client,
    avatar_hash: &str,
    include_meta: bool,
    reason: u8,
) -> OutPacket {
    // `notifycliententerview` in the order a stock 3.13.9 sends it. The 3.6.2
    // client parses these positionally, and the declaration order used by
    // `client_enter_view` is a different one, so rebuild the body against the
    // order the official server writes (captured from a live 3.13.9).
    const ORDER: &[&str] = &[
        "cfid",
        "ctid",
        "reasonid",
        "clid",
        "client_unique_identifier",
        "client_nickname",
        "client_input_muted",
        "client_output_muted",
        "client_outputonly_muted",
        "client_input_hardware",
        "client_output_hardware",
        "client_meta_data",
        "client_is_recording",
        "client_database_id",
        "client_channel_group_id",
        "client_servergroups",
        "client_away",
        "client_away_message",
        "client_type",
        "client_flag_avatar",
        "client_talk_power",
        "client_talk_request",
        "client_talk_request_msg",
        "client_description",
        "client_is_talker",
        "client_is_priority_speaker",
        "client_unread_messages",
        "client_nickname_phonetic",
        "client_needed_serverquery_view_power",
        "client_icon_id",
        "client_is_channel_commander",
        "client_country",
        "client_channel_group_inherited_channel_id",
        "client_badges",
        "client_myteamspeak_id",
        "client_integrations",
        "client_active_integrations_info",
        "client_myteamspeak_avatar",
        "client_signed_badges",
    ];
    // The metadata blob travels only on the client's own enter view: a TS6
    // token must not be pushed to every other member.
    let packet = if include_meta {
        crate::commands::client_enter_view_with_avatar(client, avatar_hash)
    } else {
        let mut public = client.clone();
        public.meta_data.clear();
        crate::commands::client_enter_view_with_avatar(&public, avatar_hash)
    };
    let text = String::from_utf8_lossy(packet.content()).into_owned();
    let mut tokens: Vec<&str> = text.split(' ').filter(|t| !t.is_empty()).collect();
    let command = tokens.remove(0);
    let mut body = String::from(command);
    let experiment = JoinExperiment::from_env();
    for name in ORDER {
        if *name == "client_servergroups" {
            match experiment.groups.as_deref() {
                Some("empty") => {
                    body.push_str(" client_servergroups=");
                    continue;
                }
                Some(value) => {
                    body.push_str(&format!(" client_servergroups={value}"));
                    continue;
                }
                None => {}
            }
        }
        if *name == "reasonid" {
            body.push(' ');
            body.push_str(&format!("reasonid={reason}"));
            continue;
        }
        if *name == "client_channel_group_inherited_channel_id" {
            // A stock server sends the channel the group is inherited from,
            // which is the current channel for the default group.
            body.push(' ');
            body.push_str(&format!(
                "client_channel_group_inherited_channel_id={}",
                client.channel
            ));
            continue;
        }
        // An empty value is written as the bare name (`client_flag_avatar`),
        // not `client_flag_avatar=`: matching only the `=` form dropped every
        // empty-but-required field, and the client dropped the whole packet.
        let prefix = format!("{name}=");
        if let Some(pos) = tokens
            .iter()
            .position(|t| *t == *name || t.starts_with(&prefix))
        {
            body.push(' ');
            body.push_str(tokens.remove(pos));
        }
    }
    // `client_enter_view_with_avatar` already writes the myTeamSpeak tail in
    // the order above; every field is selected from that body, so an absent
    // value stays the bare argument name a stock server sends.
    if std::env::var("LITESPEAK_EXPERIMENT")
        .unwrap_or_default()
        .split(',')
        .any(|part| part.trim() == "wire=198")
    {
        body = body.replace("ctid=1 ", "ctid=198 ").replace(
            "client_channel_group_inherited_channel_id=1 ",
            "client_channel_group_inherited_channel_id=198 ",
        );
    }
    let mut out = OutPacket::new_with_dir(Direction::S2C, Flags::empty(), PacketType::Command);
    out.data_mut().extend_from_slice(body.as_bytes());
    out
}

/// Reads one argument from a command body.
fn command_arg(content: &[u8], wanted: &[u8]) -> String {
    let (_, items) = CommandParser::new(content);
    for item in items {
        let tsproto_packets::commands::CommandItem::Argument(arg) = item else {
            continue;
        };
        if arg.name() == wanted {
            return arg.value().get_str().unwrap_or_default().to_string();
        }
    }
    String::new()
}

/// Reads the socket's send counters.
///
/// The socket counts the sends under its own lock, so the read is a copy:
/// the report is made after the session is over, and nothing writes to the
/// counter by then.
fn read_sent(sent: &Arc<std::sync::Mutex<crate::diagnostics::Sent>>) -> crate::diagnostics::Sent {
    let sent = sent.lock().unwrap_or_else(|error| error.into_inner());
    *sent
}

/// Copies the transport's own packet/byte counters into the world.
///
/// A stock server reports what it measured on the connection, not what the
/// client claims; the resender already tracks both directions per packet class
/// (control, keepalive, speech). The dispatcher only sees the world, so the
/// counters are synced before every command it handles.
fn inbound_packet_count(connection: &Connection) -> u64 {
    use tsproto::resend::PacketStat;
    let stats = &connection.resender.stats;
    stats.total_packets[PacketStat::InControl as usize]
        + stats.total_packets[PacketStat::InKeepalive as usize]
        + stats.total_packets[PacketStat::InSpeech as usize]
}

fn sync_connection_stats(world: &Arc<World>, client_id: u16, connection: &Connection) {
    use tsproto::resend::PacketStat;
    let stats = &connection.resender.stats;
    let in_control = PacketStat::InControl as usize;
    let in_keepalive = PacketStat::InKeepalive as usize;
    let in_speech = PacketStat::InSpeech as usize;
    let out_control = PacketStat::OutControl as usize;
    let out_keepalive = PacketStat::OutKeepalive as usize;
    let out_speech = PacketStat::OutSpeech as usize;
    let second = stats.get_last_second_bytes();
    let minute = stats.get_last_minute_bytes();
    let counters = crate::world::ConnectionStats {
        ping: stats.ping_rtt.as_secs_f32() * 1000.0,
        ping_deviation: stats.ping_rtt_dev.as_secs_f32() * 1000.0,
        packets_sent_speech: stats.total_packets[out_speech],
        packets_sent_keepalive: stats.total_packets[out_keepalive],
        packets_sent_control: stats.total_packets[out_control],
        bytes_sent_speech: stats.total_bytes[out_speech],
        bytes_sent_keepalive: stats.total_bytes[out_keepalive],
        bytes_sent_control: stats.total_bytes[out_control],
        packets_received_speech: stats.total_packets[in_speech],
        packets_received_keepalive: stats.total_packets[in_keepalive],
        packets_received_control: stats.total_packets[in_control],
        bytes_received_speech: stats.total_bytes[in_speech],
        bytes_received_keepalive: stats.total_bytes[in_keepalive],
        bytes_received_control: stats.total_bytes[in_control],
        // The resender's `s2c` getters count packets that arrived on this
        // endpoint. On a server those are the client's packets, so the same
        // numbers are the client→server loss; the server→client direction is
        // whatever the client reported in `setconnectioninfo` and is preserved
        // below.
        packetloss_c2s_speech: stats.get_packetloss_s2c_speech(),
        packetloss_c2s_keepalive: stats.get_packetloss_s2c_keepalive(),
        packetloss_c2s_control: stats.get_packetloss_s2c_control(),
        packetloss_c2s_total: stats.get_packetloss_s2c_total(),
        bandwidth_sent_second_speech: u64::from(second[out_speech]),
        bandwidth_sent_second_keepalive: u64::from(second[out_keepalive]),
        bandwidth_sent_second_control: u64::from(second[out_control]),
        bandwidth_sent_minute_speech: minute[out_speech],
        bandwidth_sent_minute_keepalive: minute[out_keepalive],
        bandwidth_sent_minute_control: minute[out_control],
        bandwidth_received_second_speech: u64::from(second[in_speech]),
        bandwidth_received_second_keepalive: u64::from(second[in_keepalive]),
        bandwidth_received_second_control: u64::from(second[in_control]),
        bandwidth_received_minute_speech: minute[in_speech],
        bandwidth_received_minute_keepalive: minute[in_keepalive],
        bandwidth_received_minute_control: minute[in_control],
        ..Default::default()
    };
    world.with_state(|state| {
        if let Some(client) = state.clients.get_mut(&client_id) {
            // Replacing the whole struct would drop the server→client loss the
            // client reported; only this direction is measured here.
            let reported = &client.connection;
            let counters = crate::world::ConnectionStats {
                packetloss_s2c_speech: reported.packetloss_s2c_speech,
                packetloss_s2c_keepalive: reported.packetloss_s2c_keepalive,
                packetloss_s2c_control: reported.packetloss_s2c_control,
                packetloss_s2c_total: reported.packetloss_s2c_total,
                ..counters
            };
            client.connection = counters;
        }
    });
}

/// Reads commands until the connection ends./// Reads commands until the connection ends.
/// Answers a `clientdisconnect` and ends the session cleanly.
///
/// A stock client does not close on the `error` reply alone: it clears its
/// resender only when its own `clid` shows up in a `notifyclientleftview`.
/// Without that packet a manual disconnect waits out the client's five-second
/// teardown timeout and surfaces as "connection lost".
///
/// `send_packet` only queues, so the transport is polled until the left view is
/// acknowledged or a short grace expires. That keeps the packet around for a
/// retransmission if the first UDP datagram is lost.
async fn goodbye(
    connection: &mut Connection,
    world: &Arc<World>,
    client_id: u16,
    content: &[u8],
    announce: bool,
) -> Result<(), SessionError> {
    let return_code = command_arg(content, b"return_code");
    let reply = crate::commands::error_packet(0, &return_code);
    connection.send_packet(reply)?;

    // The departing session first: it needs its own left view before the
    // transport ends. Everyone else gets the same packet.
    let left_ack = match world.leave_view(client_id) {
        Some(packet) => {
            log_outgoing(connection.address, &packet);
            Some(connection.send_packet(packet)?)
        }
        None => None,
    };
    if let Some(packet) = world.remove(client_id)
        && announce
    {
        world.broadcast(None, &packet);
    }

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        let mut next = connection.next();
        match futures::poll!(&mut next) {
            std::task::Poll::Ready(Some(Ok(StreamItem::AckPacket(ack))))
                if left_ack.is_some_and(|id| id <= ack) =>
            {
                break;
            }
            std::task::Poll::Ready(None) => break,
            _ => {}
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Ok(())
}

/// Removes a session from the table when it ends, however it ends.
struct Registration<'a> {
    sessions: &'a crate::sessions::Sessions,
    peer: SocketAddr,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        // Both: the peer is no longer running, and the state it published is
        // no longer a session a handover may carry. A stale entry would travel
        // as a session with no member behind it.
        self.sessions.leave(self.peer);
        self.sessions.forget(self.peer);
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_command_loop(
    connection: &mut Connection,
    broadcasts: &mut UnboundedReceiver<OutPacket>,
    dispatcher: &Dispatcher,
    client_id: u16,
    world: &Arc<World>,
    diagnostics: &mut crate::diagnostics::Diagnostics,
    sent: &Arc<std::sync::Mutex<crate::diagnostics::Sent>>,
    sessions: &crate::sessions::Sessions,
) -> Result<(), SessionError> {
    // The stock client drops an otherwise healthy connection after ~30 s
    // without server traffic; a real server sends a Ping keepalive. Send one
    // every 20 s (the first tick is skipped so a burst of joins does not start
    // with an extra packet).
    // Register before the first packet is handled, so a handover that arrives
    // before the session's first tick knows this session exists.
    sessions.join(connection.address);
    let _registration = Registration {
        sessions,
        peer: connection.address,
    };
    let mut keepalive = tokio::time::interval(std::time::Duration::from_secs(20));
    keepalive.tick().await;
    // The resender updates its counters asynchronously; a one-second tick
    // keeps `clientinfo`/`serverinfo` current even while the client is silent.
    let mut stats_tick = tokio::time::interval(std::time::Duration::from_secs(1));
    stats_tick.tick().await;
    // Transport idle timeout. A client that stops sending anything — not even
    // the Pong it owes for a server Ping — is gone, but UDP sending does not
    // fail, so without this the session and its nickname stay registered
    // forever and the client cannot reconnect under the same name. Every
    // received packet, including a Pong, resets the deadline.
    const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
    // Inbound packet counters live in the resender. Command/Audio items
    // reach `connection.next()`, but Pong/Ping/Ack packets are consumed by the
    // resender and only change these counters. Without this check a healthy
    // client that is merely idle would be dropped every 60 seconds — which is
    // exactly what 0.2.2 did.
    let mut last_inbound_packets = inbound_packet_count(connection);
    // How often to report a still-running session, in seconds. Off by default:
    // a healthy server has nothing to say every few seconds.
    let snapshot_interval = crate::diagnostics::interval();
    let mut snapshot_counter: u64 = 0;
    let idle = tokio::time::sleep(IDLE_TIMEOUT);
    tokio::pin!(idle);
    loop {
        let item = tokio::select! {
            // A handover wants this session's state at the moment it starts.
            // The state is published and the session parks: it must not send
            // anything more, or the numbering it published would be stale by
            // the time the new process reads it.
            _ = sessions.handover_started() => {
                if let Some(state) = tsproto::handover::SessionState::export(connection) {
                    sessions
                        .park(crate::handover::SessionHandover {
                            peer: state.peer,
                            client_id,
                            session: state,
                        })
                        .await;
                }
                // No state (the session is not established yet): stay alive
                // but stop serving until the process is replaced.
                std::future::pending::<()>().await;
                unreachable!()
            }
            _ = keepalive.tick() => {
                // Tracked, so the client's Pong can update the ping that
                // `notifyconnectioninfo` reports. A plain `send_packet` sends
                // the Ping but leaves no record to match the Pong against.
                tsproto::resend::Resender::send_ping(connection)?;
                continue;
            }
            _ = stats_tick.tick() => {
                let inbound_packets = inbound_packet_count(connection);
                if inbound_packets > last_inbound_packets {
                    last_inbound_packets = inbound_packets;
                    idle.as_mut()
                        .reset(tokio::time::Instant::now() + IDLE_TIMEOUT);
                    diagnostics.received();
                }
                // A session whose member is gone has nothing left to serve.
                // That happens on a fast reconnect: the new connection
                // replaces the old member, and the old session would otherwise
                // keep its socket, its nickname in the session table and its
                // place in the next handover until the idle timeout. Ending it
                // here is what keeps one client to one session.
                if !world.with_state(|state| state.clients.contains_key(&client_id)) {
                    log::info!("client {client_id}: replaced or removed, ending the session");
                    return Ok(());
                }
                sync_connection_stats(world, client_id, connection);
                // The state a handover needs — the negotiated keys and the
                // packet numbering — lives here, so the session publishes it.
                // It changes with every packet, and the handover wants it as
                // fresh as it can be.
                if let Some(state) = tsproto::handover::SessionState::export(connection) {
                    sessions.publish(crate::handover::SessionHandover {
                        peer: state.peer,
                        client_id,
                        session: state,
                    });
                }
                // A session that ends reports itself; a session that hangs
                // never does. The snapshot is how a stuck server is told
                // apart from a stuck network.
                //
                // The report waits for the send queue to drain, so "the server
                // stopped sending" means the server really did stop, rather
                // than that the packets were still waiting to be written.
                if let Some(interval) = snapshot_interval {
                    snapshot_counter += 1;
                    if snapshot_counter.is_multiple_of(interval) {
                        let mut next = connection.next();
                        let _ = futures::poll!(&mut next);
                        let sent = read_sent(sent);
                        diagnostics.last_sent = sent.last.or(diagnostics.last_sent);
                        log::info!(
                            "client {client_id} snapshot: {}",
                            diagnostics.summary(
                                std::time::Instant::now(),
                                &connection.resender.stats,
                                &sent
                            )
                        );
                    }
                }
                continue;
            }
            _ = &mut idle => {
                log::info!(
                    "client {client_id}: no packet for {} s, ending the session",
                    IDLE_TIMEOUT.as_secs()
                );
                return Ok(());
            }
            item = connection.next() => item,
            // A packet another session produced for this one. Sending it here is
            // the only way it reaches this connection.
            packet = broadcasts.recv() => {
                match packet {
                    Some(packet) => {
                        log_outgoing(connection.address, &packet);
                    connection.send_packet(packet)?;
                    }
                    // The world dropped this peer, which is what a kick and a
                    // ban do. The channel closing is the signal: returning is
                    // the session ending. Treating `None` as "nothing to send"
                    // would spin this loop forever on a closed channel, and the
                    // kicked client would keep its connection.
                    None => {
                        // `send_packet` only queues into the resender; the bytes
                        // go out on the next poll. The kick packet is still in
                        // that queue, so ending here would drop the one packet
                        // that tells the client why. Poll once to flush it —
                        // `poll!` returns immediately after the resender has
                        // written what it had.
                        let mut next = connection.next();
                        let _ = futures::poll!(&mut next);
                        return Ok(());
                    }
                }
                continue;
            }
        };

        let Some(item) = item else {
            return Ok(());
        };
        // Only traffic that came from the peer proves the peer is still there.
        // `NetworkStatsUpdated` is generated locally by the resender's one-second
        // tick; resetting the deadline for it made a silent, disconnected peer
        // immortal. `AckPacket` counts because only a live peer can acknowledge
        // a server packet.
        let peer_traffic = matches!(
            &item,
            Ok(StreamItem::Command(_))
                | Ok(StreamItem::Audio(_))
                | Ok(StreamItem::AckPacket(_))
                | Ok(StreamItem::C2SInit(_))
                | Ok(StreamItem::S2CInit(_))
        );
        if peer_traffic {
            idle.as_mut()
                .reset(tokio::time::Instant::now() + IDLE_TIMEOUT);
            diagnostics.received();
        }

        match item? {
            StreamItem::Command(command) => {
                crate::capture::record(
                    "C2S",
                    connection.address,
                    command.data().packet().content(),
                );
                let content = command.data().packet().content().to_vec();
                let (name, _) = CommandParser::new(&content);
                log::debug!("C2S {}", String::from_utf8_lossy(name));
                let exp = std::env::var("LITESPEAK_EXPERIMENT").unwrap_or_default();
                let quiet = exp.split(',').any(|part| part.trim() == "quiet=1");
                let allowed: Vec<String> = exp
                    .split(',')
                    .find_map(|part| {
                        part.trim()
                            .strip_prefix("allow=")
                            .map(|value| value.split('|').map(|name| name.to_string()).collect())
                    })
                    .unwrap_or_default();
                if quiet
                    && allowed.iter().all(|allowed| allowed.as_bytes() != name)
                    && name != b"quit"
                    && name != b"clientdisconnect"
                {
                    continue;
                }

                if name == b"clientdisconnect" {
                    return goodbye(connection, world, client_id, &content, true).await;
                }
                if name == b"quit" {
                    return Ok(());
                }

                // The dispatcher stores the badges an `updatemytsdata` upload
                // carries; announce the new set once it has been applied.
                let is_myts_update = name == b"updatemytsdata";

                // Any command counts as activity for the idle check.
                // A session whose member is gone has nothing left to serve.
                // That happens on a fast reconnect: the new connection
                // replaces the old member, and the old session would otherwise
                // keep its socket, its nickname in the session table and its
                // place in the next handover until the idle timeout. Ending it
                // here is what keeps one client to one session.
                if !world.with_state(|state| state.clients.contains_key(&client_id)) {
                    log::info!("client {client_id}: replaced or removed, ending the session");
                    return Ok(());
                }
                sync_connection_stats(world, client_id, connection);
                world.touch(client_id);
                let packets = dispatcher.handle(client_id, &content);
                for packet in packets {
                    log_outgoing(connection.address, &packet);
                    connection.send_packet(packet)?;
                }
                if is_myts_update {
                    let mut updates = Vec::new();
                    dispatcher.announce_badges(client_id, &mut updates);
                    for packet in updates {
                        log_outgoing(connection.address, &packet);
                        connection.send_packet(packet)?;
                    }
                }
            }
            StreamItem::Error(error) => {
                // A fresh `Init0` on an established peer means the client is
                // re-handshaking from the same UDP port — it does that after it
                // decided the old session is dead. The old session has to end
                // here: the socket routes the next datagram of this peer to a
                // new session only once this one has finished, and dropping the
                // init would leave the client retrying into a session that will
                // never answer.
                if matches!(error, tsproto::Error::UnexpectedInitPacket) {
                    log::info!("client {client_id}: reconnect requested, ending the session");
                    return Ok(());
                }
                // A MAC failure is worth reporting; a stray packet from an old
                // generation is not. The resender already knows about losses, so
                // only a hard error ends the session.
                log::debug!("client {client_id}: {error}");
            }
            StreamItem::Audio(audio) => {
                // Voice is relayed to the speaker's channel, rewritten as a
                // server-to-client packet. The server does not decode it: the
                // codec bytes pass through, so Opus and its parameters are the
                // same for every listener as they were for the speaker.
                //
                // The packet flag decides whether the uplink was encrypted. The
                // policy is enforced per channel in `relay_audio_with_flags`: an
                // unencrypted packet is refused where encryption is required,
                // rather than silently re-encrypted for the listeners.
                let unencrypted = audio
                    .data()
                    .packet()
                    .header()
                    .flags()
                    .contains(Flags::UNENCRYPTED);
                relay_audio_with_flags(dispatcher, client_id, audio.data().data(), unencrypted);
            }
            _ => {}
        }
    }
}

/// Rewrites one voice packet for the listeners and sends it.
///
/// Plain channel talk goes to the speaker's channel. A whisper is addressed to
/// specific clients, channels or groups by the speaker, so each target is
/// resolved against the world here — passing the packet through unchanged would
/// let a client reach anyone it named, including people the server never agreed
/// it could talk to.
///
/// # Why the server resolves the targets
///
/// A classic whisper packet carries raw client and channel ids. A *group* whisper
/// carries only the group and a scope, because the group's members change: the
/// speaker cannot know who is in it when the packet is sent, and a member who
/// joins a second later should still hear it. Expanding the group here is what
/// makes that work, and it is also the only place the server can check the
/// speaker's `i_client_whisper_power` against the listeners it is about to reach.
pub fn relay_audio(
    dispatcher: &Dispatcher,
    speaker: u16,
    audio: &tsproto_packets::packets::AudioData,
) {
    // An encrypted uplink is the normal case; the wrapper keeps the existing
    // call sites working and is what the in-crate relay tests use.
    relay_audio_with_flags(dispatcher, speaker, audio, false)
}

/// `relay_audio`, carrying whether the uplink packet arrived unencrypted.
///
/// The session reads the packet's `UNENCRYPTED` flag and passes it here. The
/// policy is computed from live world state, not from a cached copy: a
/// `serveredit` or `channeledit` takes effect on the next voice packet.
pub fn relay_audio_with_flags(
    dispatcher: &Dispatcher,
    speaker: u16,
    audio: &tsproto_packets::packets::AudioData,
    uplink_unencrypted: bool,
) {
    use tsproto_packets::packets::{AudioData, OutAudio};

    match audio {
        AudioData::C2S { id, codec, data } => {
            let Some((listeners, unencrypted)) = dispatcher.world.with_state(|state| {
                let channel = state.clients.get(&speaker)?.channel;
                // A channel over `min_clients_in_channel_before_forced_silence`
                // drops normal speech: the setting is the population a channel
                // may reach *before* silence, which is why operators raise it
                // to remove forced silence rather than lower it.
                //
                // A priority speaker and a granted talker are the exceptions the
                // setting exists to carve out: the whole point of both is to be
                // heard in a crowded channel. Silencing them would make the flag
                // decorative.
                let occupant_ids: Vec<u16> = state
                    .clients
                    .values()
                    .filter(|c| c.channel == channel)
                    .map(|c| c.id)
                    .collect();
                let exempt = state
                    .clients
                    .get(&speaker)
                    .is_some_and(|c| c.is_priority_speaker || c.is_talker);
                if !exempt
                    && crate::world::forced_silence(
                        state.settings.min_clients_in_channel_before_forced_silence,
                        occupant_ids.len() as u32,
                    )
                {
                    return Some((Vec::new(), voice_is_unencrypted(state, channel)));
                }
                Some((
                    occupant_ids
                        .into_iter()
                        .filter(|id| *id != speaker)
                        .collect::<Vec<_>>(),
                    voice_is_unencrypted(state, channel),
                ))
            }) else {
                return;
            };
            // Encryption is required but the speaker sent plaintext. Dropping
            // it is the honest outcome: relaying it would silently upgrade the
            // packet with the server's key and make mode 2 look enforced when
            // it is not.
            if !unencrypted && uplink_unencrypted {
                return;
            }
            let mut packet = OutAudio::new(&AudioData::S2C {
                id: *id,
                from: speaker,
                codec: *codec,
                data,
            });
            if unencrypted {
                // The flag survives into every listener's encoder, which
                // writes the listener's own shared MAC for a plaintext packet.
                packet.flags(packet.header().flags() | Flags::UNENCRYPTED);
            }
            for listener in listeners {
                dispatcher.world.send_to(listener, &packet);
            }
        }
        AudioData::C2SWhisper {
            id,
            codec,
            channels,
            clients,
            data,
        } => {
            let (listeners, unencrypted) = dispatcher.world.with_state(|state| {
                let unencrypted = state
                    .clients
                    .get(&speaker)
                    .map(|client| voice_is_unencrypted(state, client.channel))
                    .unwrap_or(true);
                (
                    whisper_listeners(state, speaker, channels, clients),
                    unencrypted,
                )
            });
            if !unencrypted && uplink_unencrypted {
                return;
            }
            send_whisper(
                dispatcher,
                speaker,
                *id,
                *codec,
                data,
                listeners,
                unencrypted,
            );
        }
        AudioData::C2SWhisperNew {
            id,
            codec,
            whisper_type,
            target,
            target_id,
            data,
        } => {
            let (listeners, unencrypted) = dispatcher.world.with_state(|state| {
                let unencrypted = state
                    .clients
                    .get(&speaker)
                    .map(|client| voice_is_unencrypted(state, client.channel))
                    .unwrap_or(true);
                (
                    group_whisper_listeners(state, speaker, *whisper_type, *target, *target_id),
                    unencrypted,
                )
            });
            if !unencrypted && uplink_unencrypted {
                return;
            }
            send_whisper(
                dispatcher,
                speaker,
                *id,
                *codec,
                data,
                listeners,
                unencrypted,
            );
        }
        // Server-to-client audio is not something a client should be sending.
        _ => {}
    }
}

/// Whether this channel's voice goes out without encryption.
///
/// `virtualserver_codec_encryption_mode` 0 lets the channel decide, 1 forces
/// encryption off, 2 forces it on. Read from live state so an edit applies to
/// the next packet rather than the next connection.
fn voice_is_unencrypted(state: &crate::world::State, channel: u64) -> bool {
    state
        .channels
        .get(&channel)
        .map(|channel| {
            crate::world::channel_is_unencrypted(channel, state.settings.codec_encryption_mode)
        })
        .unwrap_or_else(|| state.settings.codec_encryption_mode != 2)
}

/// Sends one whisper frame to the resolved listeners.
fn send_whisper(
    dispatcher: &Dispatcher,
    speaker: u16,
    id: u16,
    codec: tsproto_packets::packets::CodecType,
    data: &[u8],
    listeners: Vec<u16>,
    unencrypted: bool,
) {
    use tsproto_packets::packets::{AudioData, OutAudio};

    let mut packet = OutAudio::new(&AudioData::S2CWhisper {
        id,
        from: speaker,
        codec,
        data,
    });
    if unencrypted {
        packet.flags(packet.header().flags() | Flags::UNENCRYPTED);
    }
    for listener in listeners {
        dispatcher.world.send_to(listener, &packet);
    }
}

/// The clients a classic whisper reaches: the named clients, everyone in the
/// named channels, minus the speaker.
///
/// A client only hears a whisper if it passes `i_client_whisper_power` against
/// the listener's needed whisper power. The speaker is never echoed.
fn whisper_listeners(
    state: &crate::world::State,
    speaker: u16,
    channels: &[u64],
    clients: &[u16],
) -> Vec<u16> {
    if !may_whisper(state, speaker) {
        return Vec::new();
    }
    state
        .clients
        .values()
        .filter(|c| c.id != speaker)
        .filter(|c| clients.contains(&c.id) || channels.contains(&c.channel))
        .filter(|c| may_hear_whisper(state, speaker, c))
        .map(|c| c.id)
        .collect()
}

/// The clients a group whisper reaches.
///
/// `whisper_type` is 0 server group, 1 channel group, 2 channel commander, 3 all
/// clients. `target` narrows by scope: 0 all channels, 1 the current channel, 2
/// the parent channel, 3 every parent channel, 4 the channel family, 5 the
/// complete family, 6 the subchannels. An unknown pair reaches nobody rather than
/// everyone, so a client cannot invent a scope that fans out to the whole server.
fn group_whisper_listeners(
    state: &crate::world::State,
    speaker: u16,
    whisper_type: u8,
    target: u8,
    target_id: u64,
) -> Vec<u16> {
    if !may_whisper(state, speaker) {
        return Vec::new();
    }
    let Some(speaker_client) = state.clients.get(&speaker) else {
        return Vec::new();
    };
    let scoped = channel_scope(state, speaker_client.channel, target);
    state
        .clients
        .values()
        .filter(|c| c.id != speaker)
        .filter(|c| scoped.contains(&c.channel))
        .filter(|c| match whisper_type {
            0 => c.server_groups.contains(&target_id),
            1 => c.channel_group == target_id,
            2 => c.is_channel_commander,
            3 => true,
            _ => false,
        })
        .filter(|c| may_hear_whisper(state, speaker, c))
        .map(|c| c.id)
        .collect()
}

/// The channels a whisper scope covers, given the speaker's channel.
fn channel_scope(state: &crate::world::State, channel: u64, target: u8) -> Vec<u64> {
    match target {
        0 => state.channels.keys().copied().collect(),
        1 => vec![channel],
        2 => state
            .channels
            .get(&channel)
            .map(|c| c.parent)
            .filter(|p| *p != 0)
            .into_iter()
            .collect(),
        3 => state
            .channels
            .get(&channel)
            .map(|c| c.parent)
            .filter(|p| *p != 0)
            .map(|p| {
                // The parent and every channel under it.
                let mut out = vec![p];
                out.extend(
                    state
                        .channels
                        .values()
                        .filter(|c| c.parent == p)
                        .map(|c| c.id),
                );
                out
            })
            .unwrap_or_default(),
        4 => family(state, channel, false),
        5 => family(state, channel, true),
        6 => state
            .channels
            .values()
            .filter(|c| c.parent == channel)
            .map(|c| c.id)
            .collect(),
        _ => Vec::new(),
    }
}

/// A channel and its descendants. `complete` includes the channel itself.
fn family(state: &crate::world::State, channel: u64, complete: bool) -> Vec<u64> {
    let mut out = if complete { vec![channel] } else { Vec::new() };
    let mut frontier = vec![channel];
    while let Some(parent) = frontier.pop() {
        for child in state.channels.values().filter(|c| c.parent == parent) {
            out.push(child.id);
            frontier.push(child.id);
        }
    }
    out
}

/// Whether the speaker may whisper at all.
fn may_whisper(state: &crate::world::State, speaker: u16) -> bool {
    state.client_allows(speaker, crate::perm::known::i_client_whisper_power())
}

/// Whether `listener` lets `speaker` whisper to it.
///
/// A listener with a higher needed whisper power than the speaker's whisper power
/// does not hear it. This is the listener's control over being whispered at, and
/// it is checked per listener because it is a property of the target.
fn may_hear_whisper(
    state: &crate::world::State,
    speaker: u16,
    listener: &crate::world::Client,
) -> bool {
    let needed = state.permission(
        listener.database_id,
        listener.channel,
        crate::perm::known::i_client_needed_whisper_power(),
    );
    if needed <= 0 {
        return true;
    }
    let power = state
        .effective_permission(speaker, crate::perm::known::i_client_whisper_power())
        .unwrap_or(0);
    power >= needed
}

/// Polls a connection until its send queue is empty, or a short deadline passes.
///
/// The resender owns the outbound queue and only writes while the connection is
/// polled, so a session that queues a last packet and returns immediately loses
/// it. The bound matters: the peer may be gone, and a refusal must not hang the
/// task waiting for an ack that will never come.
async fn flush(connection: &mut Connection) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
    while !connection.is_send_queue_empty() {
        let next = tokio::time::timeout_at(deadline, connection.next()).await;
        if next.is_err() {
            // The deadline is the point: the packet was written at least once,
            // and waiting longer would delay the session's end for no benefit.
            return;
        }
    }
}

/// The `msg` a client shows for a refusal code.
fn refusal_message(code: u32) -> &'static str {
    use crate::admission::error;
    match code {
        error::NICKNAME_IN_USE => "nickname is already in use",
        error::SERVER_FULL => "server is full",
        error::INVALID_SERVER_PASSWORD => "invalid server password",
        error::INVALID_PRIVILEGE_KEY => "invalid privilege key",
        error::CHANNEL_INVALID => "invalid channelID",
        error::INVALID_CHANNEL_PASSWORD => "invalid channel password",
        error::CHANNEL_FULL => "channel maxclient reached",
        error::BANNED => "you are banned",
        error::PARAMETER_MISSING => "missing required parameter",
        _ => "rejected",
    }
}

/// The `initserver` the client needs before it will consider itself connected.
///
/// The body is the minimum a real client accepts: every attribute the client's
/// parser declares required, and nothing optional. `aclid` is the client's own
/// id — the client uses it to recognise itself in later book events, and
/// without it the connection is refused with `NoClientId`.
///
/// The field set is pinned by `crates/client/tests/handshake_contract.rs`, which
/// parses bodies captured from 3.11 and 3.13 servers.
fn log_outgoing(peer: std::net::SocketAddr, packet: &tsproto_packets::packets::OutPacket) {
    crate::capture::record("S2C", peer, packet.content());
    let content = String::from_utf8_lossy(packet.content());
    let name = content.split(' ').next().unwrap_or("");
    // The error body carries the code the client turns into a message or a
    // disconnect; logging only the name hides the one detail worth seeing.
    if name == "error" || name == "notifyclientneededpermissions" {
        log::debug!("S2C {content}");
    } else {
        log::debug!("S2C {name}");
    }
}

fn initserver(
    client_id: u16,
    client: &crate::world::Client,
    nickname: &str,
    config: &ServerConfig,
    server_id: u64,
    init_echo: &[u8],
) -> OutPacket {
    let created = time::OffsetDateTime::now_utc().unix_timestamp();

    // Echo the fields a stock server returns from `clientinit`. The 3.6.2
    // client uses `client_version_sign` and `client_key_offset` to recognise
    // its own row in the book; sending empty/0 makes the following
    // `notifycliententerview` fail with `not connected`.
    let mut version_sign = String::new();
    let mut security_hash = String::new();
    let mut key_offset = 0u64;
    for item in CommandParser::new(init_echo).1 {
        let tsproto_packets::commands::CommandItem::Argument(arg) = item else {
            continue;
        };
        let raw = arg.value().get_raw();
        match arg.name() {
            b"client_version_sign" => version_sign = String::from_utf8_lossy(raw).into_owned(),
            b"client_security_hash" => security_hash = String::from_utf8_lossy(raw).into_owned(),
            b"client_key_offset" => key_offset = String::from_utf8_lossy(raw).parse().unwrap_or(0),
            _ => {}
        }
    }
    let experiment = JoinExperiment::from_env();
    let welcome = if config.welcome_message.is_empty() && experiment.welcome {
        "Welcome to TeamSpeak".to_string()
    } else {
        config.welcome_message.clone()
    };
    let default_server_group = if experiment.defaults_official {
        211
    } else {
        config.settings.default_server_group
    };
    let default_channel_group = if experiment.defaults_official {
        202
    } else {
        config.settings.default_channel_group
    };
    // The myTeamSpeak fields come from the stored client, which only holds an
    // ID that verified and the avatar/integrations that arrived with it.
    let mut cmd = OutCommand::new(
        Direction::S2C,
        Flags::empty(),
        PacketType::Command,
        "initserver",
    );
    // The field order is the one the official 3.x client's server-handler
    // expects; it parses positionally (`parameter not found` is the error for a
    // missing name at a position), so do not reorder these.
    cmd.arg("virtualserver_name", &config.name);
    cmd.arg("virtualserver_welcomemessage", &welcome);
    cmd.arg("virtualserver_platform", crate::commands::platform_name());
    cmd.arg("virtualserver_version", crate::server_version());
    cmd.arg("virtualserver_maxclients", config.max_clients);
    cmd.arg("virtualserver_created", created);
    let settings = &config.settings;
    cmd.arg(
        "virtualserver_codec_encryption_mode",
        settings.codec_encryption_mode,
    );
    cmd.arg("virtualserver_hostmessage", &settings.hostmessage);
    cmd.arg("virtualserver_hostmessage_mode", settings.hostmessage_mode);
    cmd.arg("virtualserver_default_server_group", default_server_group);
    cmd.arg("virtualserver_default_channel_group", default_channel_group);
    cmd.arg("virtualserver_hostbanner_url", &settings.hostbanner_url);
    cmd.arg(
        "virtualserver_hostbanner_gfx_url",
        &settings.hostbanner_gfx_url,
    );
    cmd.arg(
        "virtualserver_hostbanner_gfx_interval",
        settings.hostbanner_gfx_interval,
    );
    cmd.arg(
        "virtualserver_priority_speaker_dimm_modificator",
        format!("{:.4}", settings.priority_speaker_dimm_modificator),
    );
    cmd.arg("virtualserver_id", server_id);
    cmd.arg(
        "virtualserver_hostbutton_tooltip",
        &settings.hostbutton_tooltip,
    );
    cmd.arg("virtualserver_hostbutton_url", &settings.hostbutton_url);
    cmd.arg(
        "virtualserver_hostbutton_gfx_url",
        &settings.hostbutton_gfx_url,
    );
    cmd.arg("virtualserver_name_phonetic", &settings.name_phonetic);
    cmd.arg("virtualserver_icon_id", settings.icon_id);
    cmd.arg("virtualserver_ip", "0.0.0.0, ::");
    cmd.arg("virtualserver_ask_for_privilegekey", 0);
    cmd.arg("virtualserver_hostbanner_mode", settings.hostbanner_mode);
    cmd.arg(
        "virtualserver_channel_temp_delete_delay_default",
        settings.channel_temp_delete_delay_default,
    );
    cmd.arg("virtualserver_nickname", &settings.nickname);
    cmd.arg("virtualserver_capability_extensions", "");
    cmd.arg("client_nickname", nickname);
    cmd.arg("client_version", &client.version);
    cmd.arg("client_platform", &client.platform);
    cmd.arg("client_input_muted", u8::from(client.input_muted));
    cmd.arg("client_output_muted", u8::from(client.output_muted));
    cmd.arg(
        "client_outputonly_muted",
        u8::from(client.output_only_muted),
    );
    cmd.arg("client_input_hardware", u8::from(client.input_hardware));
    cmd.arg("client_output_hardware", u8::from(client.output_hardware));
    cmd.arg("client_default_channel", "");
    cmd.arg("client_default_channel_password", "");
    cmd.arg("client_server_password", "");
    cmd.arg("client_meta_data", &client.meta_data);
    cmd.arg("client_version_sign", &version_sign);
    cmd.arg("client_security_hash", &security_hash);
    cmd.arg("client_key_offset", key_offset);
    cmd.arg("client_away", u8::from(client.is_away));
    cmd.arg("client_away_message", &client.away_message);
    cmd.arg("client_nickname_phonetic", &client.name_phonetic);
    cmd.arg("client_default_token", "");
    cmd.arg("client_badges", &client.badges);
    cmd.arg("client_myteamspeak_id", &client.myteamspeak_id);
    cmd.arg("client_integrations", &client.integrations);
    cmd.arg(
        "client_active_integrations_info",
        &client.active_integrations_info,
    );
    cmd.arg("client_myteamspeak_avatar", &client.myteamspeak_avatar);
    cmd.arg("client_signed_badges", &client.signed_badges);
    cmd.arg("acn", nickname);
    cmd.arg("aclid", client_id);
    cmd.arg("pv", 7);
    cmd.arg("client_talk_power", client.talk_power);
    cmd.arg(
        "client_needed_serverquery_view_power",
        client.needed_view_power,
    );
    cmd.into_packet()
}

#[cfg(test)]
mod tests {
    use super::{ENTER_REASON_LIVE, ENTER_REASON_SUBSCRIPTION, enter_packet, landing_rows};

    /// `initserver` echoes the verified account fields to the joining client.
    #[test]
    fn initserver_carries_the_verified_account_fields() {
        let world = crate::world::World::new();
        let config = crate::commands::ServerConfig::default();
        let packet = world.with_state(|state| {
            let (id, _) = state.add_client(
                "AAAA".into(),
                "probe".into(),
                "3.6.3".into(),
                "Windows".into(),
            );
            let client = state.clients.get_mut(&id).expect("client");
            client.myteamspeak_id = "account-id=".into();
            client.myteamspeak_avatar = "avatar-value".into();
            client.integrations = "twitch".into();
            client.active_integrations_info = "subscription".into();
            client.signed_badges = "1,2,3".into();
            super::initserver(
                id,
                &state.clients[&id],
                "probe",
                &config,
                1,
                b"clientinit client_nickname=probe",
            )
        });
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        for field in [
            "client_myteamspeak_id=account-id=",
            "client_myteamspeak_avatar=avatar-value",
            "client_integrations=twitch",
            "client_active_integrations_info=subscription",
            "client_signed_badges=1,2,3",
        ] {
            assert!(body.contains(field), "{field} missing from {body}");
        }
    }

    /// The myTeamSpeak tail matches a stock server: an absent id or badge is a
    /// bare attribute name (`client_myteamspeak_id`), not `client_myteamspeak_id=`.
    /// A 3.13.9 sends the bare form, and the client parses it as empty.
    #[test]
    fn empty_myteamspeak_fields_are_bare() {
        let world = crate::world::World::new();
        let packet = world.with_state(|state| {
            let (id, _) = state.add_client(
                "AAAA".into(),
                "probe".into(),
                "3.6.3".into(),
                "Windows".into(),
            );
            enter_packet(&state.clients[&id], "", false, ENTER_REASON_SUBSCRIPTION)
        });
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        assert!(
            body.contains("client_myteamspeak_id "),
            "an empty id is not the bare name: {body}"
        );
        for field in [
            "client_integrations",
            "client_active_integrations_info",
            "client_myteamspeak_avatar",
            "client_signed_badges",
        ] {
            assert!(
                body.contains(&format!(" {field} ")) || body.ends_with(&format!(" {field}")),
                "an empty {field} is not the bare name: {body}"
            );
            assert!(
                !body.contains(&format!("{field}=")),
                "an empty {field} was written with `=`: {body}"
            );
        }
    }

    /// A present id or badge keeps its value: the bare form is only for empty.
    #[test]
    fn present_myteamspeak_fields_keep_their_value() {
        let world = crate::world::World::new();
        let packet = world.with_state(|state| {
            let (id, _) = state.add_client(
                "AAAA".into(),
                "probe".into(),
                "3.6.3".into(),
                "Windows".into(),
            );
            let client = state.clients.get_mut(&id).expect("client");
            client.myteamspeak_id = "abc=".into();
            client.myteamspeak_avatar = "avatar-value".into();
            client.integrations = "twitch".into();
            client.active_integrations_info = "subscription".into();
            client.signed_badges = "1,2,3".into();
            enter_packet(&state.clients[&id], "", false, ENTER_REASON_SUBSCRIPTION)
        });
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        assert!(
            body.contains("client_myteamspeak_id=abc= "),
            "the id was not kept: {body}"
        );
        assert!(
            body.contains("client_myteamspeak_avatar=avatar-value "),
            "the account avatar was not kept: {body}"
        );
        assert!(
            body.contains("client_integrations=twitch "),
            "the integrations were not kept: {body}"
        );
        assert!(
            body.contains("client_active_integrations_info=subscription "),
            "the active integrations info was not kept: {body}"
        );
        assert!(
            body.contains("client_signed_badges=1,2,3"),
            "the badges were not kept: {body}"
        );
    }

    /// An avatar hash travels on the enter row, so a client can fetch the
    /// picture without asking `clientinfo` first.
    #[test]
    fn an_enter_view_carries_the_avatar_hash() {
        let world = crate::world::World::new();
        let packet = world.with_state(|state| {
            let (id, _) = state.add_client(
                "AAAA".into(),
                "probe".into(),
                "3.6.3".into(),
                "Windows".into(),
            );
            enter_packet(
                &state.clients[&id],
                "2652d15a18eede4aaa4b6ef6c5f6aa0b",
                false,
                ENTER_REASON_SUBSCRIPTION,
            )
        });
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        assert!(
            body.contains("client_flag_avatar=2652d15a18eede4aaa4b6ef6c5f6aa0b"),
            "the enter row dropped the avatar hash: {body}"
        );
    }

    /// Initial rows carry the subscription reason. A 3.6.2 client asserts on
    /// its own row when it arrives with `0`, and prints a notification for every
    /// already-present member if the replay used `0`.
    #[test]
    fn a_subscription_enter_view_is_silent() {
        let world = crate::world::World::new();
        let packet = world.with_state(|state| {
            let (id, _) = state.add_client(
                "AAAA".into(),
                "probe".into(),
                "3.6.3".into(),
                "Windows".into(),
            );
            enter_packet(&state.clients[&id], "", false, ENTER_REASON_SUBSCRIPTION)
        });
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        assert!(
            body.contains("reasonid=2"),
            "a subscription row must not look like a live join: {body}"
        );
    }

    /// The first `channellist` a client receives must be the channel it landed
    /// in, not the default one.
    ///
    /// A client that reconnects lands in the channel it was last in, and its
    /// own enter view carries that channel. A landing packet naming another
    /// channel leaves the client without a position for itself; its first move
    /// then reports `Unknown Client moving ... from channelID: 4294967295`
    /// and disconnects with `invalid clientID`.
    #[test]
    fn the_landing_row_is_the_channel_the_client_landed_in() {
        let mut first = crate::world::Channel::default_channel();
        first.id = 1;
        let mut second = crate::world::Channel::default_channel();
        second.id = 2;
        second.name = "other".into();
        second.is_default = false;
        let rows = vec![(first.clone(), 0), (second.clone(), 0)];

        let landing = landing_rows(&rows, 2);
        assert_eq!(
            landing.len(),
            1,
            "the landing packet must carry one row: {landing:?}"
        );
        assert_eq!(
            landing[0].0.id, 2,
            "the landing row is not the channel the client landed in"
        );

        // A channel that is gone by the time the packet is built falls back to
        // the default, never to whatever row happens to be first.
        let mut reordered = vec![(second, 0), (first, 0)];
        reordered.reverse();
        let landing = landing_rows(&reordered, 99);
        assert_eq!(
            landing[0].0.id, 1,
            "a missing channel did not fall back to the default"
        );
    }

    /// A client joining while others are connected is a live event, and that is
    /// what the stock client turns into its "connected" notification.
    #[test]
    fn a_live_enter_view_is_announced() {
        let world = crate::world::World::new();
        let packet = world.with_state(|state| {
            let (id, _) = state.add_client(
                "AAAA".into(),
                "probe".into(),
                "3.6.3".into(),
                "Windows".into(),
            );
            enter_packet(&state.clients[&id], "", false, ENTER_REASON_LIVE)
        });
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        assert!(
            body.contains("reasonid=0"),
            "a live join must carry the announcement reason: {body}"
        );
    }
}
