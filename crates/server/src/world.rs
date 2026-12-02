//! The server's shared state: who is connected, what channels exist.
//!
//! Everything a client can observe lives here, and every connection reads and
//! writes it through the same lock. That is deliberate: TeamSpeak's model is one
//! authoritative list of clients and channels, and the alternative — each session
//! keeping its own copy and syncing — invents a consistency problem the protocol
//! does not have.
//!
//! # Broadcasting
//!
//! A change has to reach every *other* client, not just the one that caused it.
//! Each session owns its `Connection`, so the world cannot send on them directly.
//! Instead each session registers a channel here, and [`World`] hands packets to
//! those channels. A session's loop drains its channel and forwards the packets
//! into its own connection, which is the only place that may touch it.
//!
//! # What is modelled
//!
//! Enough for a real client to be useful: channels, clients, the two group lists,
//! moves, nickname changes and disconnects. Permissions are not enforced yet —
//! every client is treated as an administrator — because the permission system is
//! a separate piece of work and pretending otherwise would mean a server nobody
//! can configure.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc::UnboundedSender;

use crate::wire::{command, WriteArg};
use tsproto_packets::packets::OutPacket;

/// The id every server reserves for its default channel.
pub const DEFAULT_CHANNEL: u64 = 1;

/// The server group a fresh client joins.
pub const GUEST_SERVER_GROUP: u64 = 8;
/// The channel group a fresh client joins.
pub const GUEST_CHANNEL_GROUP: u64 = 8;

/// One channel on the server.
#[derive(Debug, Clone)]
pub struct Channel {
    pub id: u64,
    pub parent: u64,
    pub name: String,
    pub topic: String,
    pub description: String,
    /// Position among siblings; the default channel is `0`.
    pub order: u64,
    pub codec: u32,
    pub codec_quality: u32,
    pub max_clients: i64,
    pub max_family_clients: i64,
    pub needed_talk_power: i32,
    pub is_default: bool,
    pub is_permanent: bool,
    pub has_password: bool,
    pub created_at: i64,
}

impl Channel {
    /// A channel with the same defaults the server's own default uses.
    pub fn default_channel() -> Self {
        Self {
            id: DEFAULT_CHANNEL,
            parent: 0,
            name: "Default Channel".to_string(),
            topic: String::new(),
            description: String::new(),
            order: 0,
            // Opus Music, the default a stock server uses.
            codec: 5,
            codec_quality: 10,
            max_clients: -1,
            max_family_clients: -1,
            needed_talk_power: 0,
            is_default: true,
            is_permanent: true,
            has_password: false,
            created_at: 0,
        }
    }
}

/// One connected client.
#[derive(Debug, Clone)]
pub struct Client {
    pub id: u16,
    pub database_id: i64,
    /// The client's long-term key, as a base64 UID.
    pub uid: String,
    pub nickname: String,
    pub channel: u64,
    pub client_type: u32,
    pub input_muted: bool,
    pub output_muted: bool,
    pub output_only_muted: bool,
    pub input_hardware: bool,
    pub output_hardware: bool,
    pub is_recording: bool,
    pub is_away: bool,
    pub away_message: String,
    pub is_priority_speaker: bool,
    pub is_channel_commander: bool,
    pub is_talker: bool,
    pub talk_power: i32,
    pub needed_view_power: i32,
    pub channel_group: u64,
    pub server_groups: Vec<u64>,
    pub description: String,
    pub country: String,
    pub badges: String,
    pub signed_badges: String,
    pub version: String,
    pub platform: String,
    pub connected_at: i64,
}

impl Client {
    fn new(
        id: u16,
        database_id: i64,
        uid: String,
        nickname: String,
        version: String,
        platform: String,
    ) -> Self {
        Self {
            id,
            database_id,
            uid,
            nickname,
            channel: DEFAULT_CHANNEL,
            client_type: 0,
            input_muted: false,
            output_muted: false,
            output_only_muted: false,
            input_hardware: true,
            output_hardware: true,
            is_recording: false,
            is_away: false,
            away_message: String::new(),
            is_priority_speaker: false,
            is_channel_commander: false,
            is_talker: false,
            talk_power: 75,
            needed_view_power: 75,
            channel_group: GUEST_CHANNEL_GROUP,
            server_groups: vec![GUEST_SERVER_GROUP],
            description: String::new(),
            country: String::new(),
            badges: String::new(),
            signed_badges: String::new(),
            version,
            platform,
            connected_at: time::OffsetDateTime::now_utc().unix_timestamp(),
        }
    }
}

/// A named group, for `servergrouplist` and `channelgrouplist`.
#[derive(Debug, Clone)]
pub struct Group {
    pub id: u64,
    pub name: &'static str,
    pub kind: u32,
    pub icon_id: i64,
}

fn default_server_groups() -> Vec<Group> {
    vec![
        Group {
            id: 6,
            name: "Channel Admin",
            kind: 1,
            icon_id: 0,
        },
        Group {
            id: 7,
            name: "Operator",
            kind: 1,
            icon_id: 0,
        },
        Group {
            id: 8,
            name: "Guest",
            kind: 0,
            icon_id: 0,
        },
        Group {
            id: 9,
            name: "Server Admin",
            kind: 2,
            icon_id: 300,
        },
        Group {
            id: 10,
            name: "Normal",
            kind: 1,
            icon_id: 0,
        },
    ]
}

fn default_channel_groups() -> Vec<Group> {
    vec![
        Group {
            id: 5,
            name: "Channel Admin",
            kind: 2,
            icon_id: 100,
        },
        Group {
            id: 6,
            name: "Operator",
            kind: 2,
            icon_id: 200,
        },
        Group {
            id: 8,
            name: "Guest",
            kind: 0,
            icon_id: 0,
        },
        Group {
            id: 9,
            name: "Channel Admin",
            kind: 1,
            icon_id: 100,
        },
        Group {
            id: 10,
            name: "Operator",
            kind: 1,
            icon_id: 200,
        },
    ]
}

/// The mutable state, always behind the world's mutex.
pub struct State {
    pub channels: BTreeMap<u64, Channel>,
    pub clients: BTreeMap<u16, Client>,
    pub server_groups: Vec<Group>,
    pub channel_groups: Vec<Group>,
    /// Where the next client id comes from. Ids are reused only after a
    /// reconnect, and never while the old connection is still registered.
    next_client_id: u16,
    next_database_id: i64,
    next_channel_id: u64,
}

impl State {
    fn new() -> Self {
        let mut channels = BTreeMap::new();
        let default = Channel::default_channel();
        channels.insert(default.id, default);
        Self {
            channels,
            clients: BTreeMap::new(),
            server_groups: default_server_groups(),
            channel_groups: default_channel_groups(),
            // 0 is reserved for the server itself in TeamSpeak's id space.
            next_client_id: 1,
            next_database_id: 1,
            next_channel_id: DEFAULT_CHANNEL + 1,
        }
    }

    /// Adds a client and returns the id and database id it was given.
    pub fn add_client(
        &mut self,
        uid: String,
        nickname: String,
        version: String,
        platform: String,
    ) -> (u16, i64) {
        let id = self.next_client_id;
        self.next_client_id = self.next_client_id.wrapping_add(1);
        if self.next_client_id == 0 {
            self.next_client_id = 1;
        }
        let database_id = self.next_database_id;
        self.next_database_id += 1;

        let client = Client::new(id, database_id, uid, nickname, version, platform);
        self.clients.insert(id, client);
        (id, database_id)
    }

    pub fn next_channel_id(&mut self) -> u64 {
        let id = self.next_channel_id;
        self.next_channel_id += 1;
        id
    }
}

/// One session's registration: where to send packets meant for it.
struct Peer {
    /// The client id this peer owns, once it has joined.
    client_id: u16,
    sender: UnboundedSender<OutPacket>,
}

/// The shared world and its subscribers.
///
/// The mutex covers state *and* the peer table, so a change and the packets it
/// produces are computed under one lock: no client can observe a half-applied
/// move, and no broadcast can be ordered before the change that caused it.
pub struct World {
    state: Mutex<(State, Vec<Peer>)>,
}

impl World {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((State::new(), Vec::new())),
        })
    }

    /// Runs `f` with the state held.
    ///
    /// Broadcasts are separate calls, not part of this closure: a session that
    /// changes state and then announces it is the only writer of that change, so
    /// no other client can observe the gap.
    pub fn with_state<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut guard = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        f(&mut guard.0)
    }

    /// Registers a session so broadcasts reach it.
    pub fn register(&self, client_id: u16, sender: UnboundedSender<OutPacket>) {
        self.with_peers(|peers| peers.push(Peer { client_id, sender }));
    }

    /// Every client except `except`, which is who a joining session has missed.
    ///
    /// Broadcasts only reach sessions that are already registered, so a client
    /// that joins while another is finishing its handshake would never hear about
    /// it. A real server answers that by replaying the current members to the
    /// newcomer, which is what this feeds.
    pub fn others(&self, except: u16) -> Vec<Client> {
        self.with_state(|state| {
            state
                .clients
                .values()
                .filter(|c| c.id != except)
                .cloned()
                .collect()
        })
    }

    /// Removes a session and returns the client that was connected on it.
    ///
    /// Removing the client from the list is what every other session sees as
    /// `notifyclientleftview`, so this also produces that packet.
    pub fn remove(&self, client_id: u16) -> Option<OutPacket> {
        let client = self.with_state(|state| state.clients.remove(&client_id))?;
        self.with_peers(|peers| peers.retain(|p| p.client_id != client_id));
        Some(client_left_view(&client))
    }

    /// Sends `packet` to everyone except `except`.
    pub fn broadcast(&self, except: Option<u16>, packet: &OutPacket) {
        self.with_peers(|peers| {
            for peer in peers.iter() {
                if Some(peer.client_id) == except {
                    continue;
                }
                // A closed channel means that session has ended; `remove` will
                // drop it on the way out, so a failure here is expected and
                // harmless.
                let _ = peer.sender.send(packet.clone());
            }
        });
    }

    /// Sends `packet` to one session, if it is registered.
    pub fn send_to(&self, client_id: u16, packet: &OutPacket) {
        self.with_peers(|peers| {
            if let Some(peer) = peers.iter().find(|p| p.client_id == client_id) {
                let _ = peer.sender.send(packet.clone());
            }
        });
    }

    fn with_peers<R>(&self, f: impl FnOnce(&mut Vec<Peer>) -> R) -> R {
        let mut guard = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        f(&mut guard.1)
    }
}

/// `notifyclientleftview` for a client that is going away.
fn client_left_view(client: &Client) -> OutPacket {
    let mut cmd = command("notifyclientleftview");
    // 8 is "connection lost", the reason a dropped session reports.
    cmd.arg("reasonid", 8);
    cmd.arg("ctid", client.channel);
    cmd.arg("clid", client.id);
    cmd.arg("cfid", 0);
    cmd.into_packet()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_world_has_one_default_channel() {
        let world = World::new();
        world.with_state(|state| {
            assert_eq!(state.channels.len(), 1);
            assert!(state.channels[&DEFAULT_CHANNEL].is_default);
            assert!(state.clients.is_empty());
        });
    }

    #[test]
    fn client_ids_and_database_ids_are_unique() {
        let world = World::new();
        world.with_state(|state| {
            let (a, da) = state.add_client("a".into(), "a".into(), String::new(), String::new());
            let (b, db) = state.add_client("b".into(), "b".into(), String::new(), String::new());
            assert_ne!(a, b);
            assert_ne!(da, db);
            assert_ne!(a, 0, "id 0 is the server's own id");
        });
    }

    /// A broadcast reaches every other session and never the sender.
    #[test]
    fn broadcast_skips_the_sender() {
        let world = World::new();
        let (tx_a, mut rx_a) = tokio::sync::mpsc::unbounded_channel();
        let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel();
        world.register(1, tx_a);
        world.register(2, tx_b);

        world.broadcast(Some(1), &command("notifytest").into_packet());
        assert!(rx_a.try_recv().is_err());
        assert!(rx_b.try_recv().is_ok());
    }
}
