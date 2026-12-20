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
//! # Subscribers
//!
//! Voice clients receive member events only for visible channels. ServerQuery
//! connections are subscribers with separate lists of
//! [`EventCategory`]s, registered with `servernotifyregister`, and gets only
//! those. The two share the peer table so a change and the packets it produces
//! are computed under one lock.
//!
//! # What is modelled
//!
//! Channels, clients, the two group lists, moves, nickname changes, disconnects,
//! permissions, bans, tokens and the persisted database. Everything a real client
//! observes goes through here; there is no second copy.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc::UnboundedSender;

use crate::store::{Stored, StoredBan, StoredChannel, StoredClient, StoredGroup, StoredToken};
use crate::wire::{WriteArg, command};
use tsproto_packets::commands::{CommandItem, CommandParser};
use tsproto_packets::packets::OutPacket;

/// The id every server reserves for its default channel.
pub const DEFAULT_CHANNEL: u64 = 1;

/// The server group a fresh client joins.
pub const GUEST_SERVER_GROUP: u64 = 213;
/// The channel group a fresh client joins.
pub const GUEST_CHANNEL_GROUP: u64 = 202;
/// The server group with every permission.
pub const SERVER_ADMIN_GROUP: u64 = 211;

/// Whether a channel holding `clients` clients is force-silenced.
///
/// `virtualserver_min_clients_in_channel_before_forced_silence` is the number of
/// clients a channel may hold *before* speech is muted, so silence starts when
/// the population is **greater** than it. The direction matters: a stock server
/// reports 100 and still carries voice in a two-person channel, and operators
/// raise the value to *remove* forced silence (the documented trick is 99999 for
/// never). A threshold of `0` disables the check rather than silencing every
/// channel.
pub fn forced_silence(threshold: u32, clients: u32) -> bool {
    threshold > 0 && clients > threshold
}

/// Whether a channel's voice goes out unencrypted under the server's
/// `virtualserver_codec_encryption_mode`: 0 lets the channel decide, 1 forces
/// plaintext, 2 forces encryption.
pub fn channel_is_unencrypted(channel: &Channel, codec_encryption_mode: u32) -> bool {
    match codec_encryption_mode {
        1 => true,
        2 => false,
        _ => channel.is_unencrypted,
    }
}

/// One channel on the server.
#[derive(Debug, Clone)]
pub struct Channel {
    pub id: u64,
    /// Channel-specific grants, `permid -> Grant`.
    pub permissions: BTreeMap<u32, crate::perm::Grant>,
    pub parent: u64,
    pub name: String,
    pub topic: String,
    pub description: String,
    /// Position among siblings; the default channel is `0`.
    pub order: u64,
    pub codec: u32,
    pub codec_quality: u32,
    /// `channel_codec_is_unencrypted`: whether voice in this channel is sent
    /// without encryption when `virtualserver_codec_encryption_mode` is 0
    /// (per channel). Modes 1 and 2 override it.
    pub is_unencrypted: bool,
    pub max_clients: i64,
    pub max_family_clients: i64,
    pub needed_talk_power: i32,
    pub is_default: bool,
    pub is_permanent: bool,
    /// Whether the channel is semi-permanent (`channel_flag_semi_permanent`):
    /// it survives clients leaving but is not written as a permanent channel.
    /// A channel is permanent, semi-permanent, or temporary; the two flags are
    /// distinct on the wire and the client draws them differently.
    pub is_semi: bool,
    /// Whether the channel is hidden from clients outside it
    /// (`channel_flag_private`). A private channel is not listed to a client
    /// that has not joined it.
    pub is_private: bool,
    pub has_password: bool,
    /// The password a client must send to join, when `has_password`.
    pub password: String,
    pub created_at: i64,
    /// How long a temporary channel survives after its last client leaves; 0
    /// means it is not auto-deleted.
    pub delete_delay: u32,
    /// The phonetic spelling of the name, for screen readers.
    pub name_phonetic: String,
    /// The official `channel_unique_identifier`, when the channel came from an
    /// official database.
    ///
    /// The desktop client keys its channel tree by this id. A made-up one makes
    /// the client order the tree by its own rules instead of the server's.
    pub unique_identifier: String,
    /// Whether speech is muted because the channel holds more clients than
    /// `virtualserver_min_clients_in_channel_before_forced_silence` allows.
    ///
    /// Computed at the point a reply is written, not stored: it is a function of
    /// the channel's population and the server setting, and storing it would be
    /// a second copy to keep in sync on every move.
    pub forced_silence: bool,
}

impl Channel {
    /// A channel with the same defaults the server's own default uses.
    pub fn default_channel() -> Self {
        Self {
            id: DEFAULT_CHANNEL,
            // A stock 3.13.9's default channel carries
            // `i_channel_needed_permission_modify_power=50`.
            permissions: [(
                crate::perm::known::i_channel_needed_permission_modify_power(),
                crate::perm::Grant::allow(50),
            )]
            .into_iter()
            .collect(),
            parent: 0,
            name: "Default Channel".to_string(),
            topic: String::new(),
            description: String::new(),
            order: 0,
            // Opus Music, the default a stock server uses.
            codec: 5,
            codec_quality: 10,
            is_unencrypted: true,
            max_clients: -1,
            max_family_clients: -1,
            needed_talk_power: 0,
            is_default: true,
            is_private: false,
            is_permanent: true,
            is_semi: false,
            has_password: false,
            password: String::new(),
            created_at: time::OffsetDateTime::now_utc().unix_timestamp(),
            delete_delay: 0,
            name_phonetic: String::new(),
            unique_identifier: String::new(),
            forced_silence: false,
        }
    }
}

/// The connection statistics the server knows about one client.
///
/// The protocol's `setconnectioninfo` carries what the client measured, and
/// `getconnectioninfo` answers with it. Packet loss is split by direction: the
/// server measures what it receives (client→server), while server→client loss
/// can only be measured by the client, so its report is stored as-is.
#[derive(Debug, Clone, Default)]
pub struct ConnectionStats {
    pub ping: f32,
    pub ping_deviation: f32,
    pub packets_sent_speech: u64,
    pub packets_sent_keepalive: u64,
    pub packets_sent_control: u64,
    pub bytes_sent_speech: u64,
    pub bytes_sent_keepalive: u64,
    pub bytes_sent_control: u64,
    pub packets_received_speech: u64,
    pub packets_received_keepalive: u64,
    pub packets_received_control: u64,
    pub bytes_received_speech: u64,
    pub bytes_received_keepalive: u64,
    pub bytes_received_control: u64,
    pub packetloss_s2c_speech: f32,
    pub packetloss_s2c_keepalive: f32,
    pub packetloss_s2c_control: f32,
    pub packetloss_s2c_total: f32,
    pub packetloss_c2s_speech: f32,
    pub packetloss_c2s_keepalive: f32,
    pub packetloss_c2s_control: f32,
    pub packetloss_c2s_total: f32,
    pub bandwidth_sent_second_speech: u64,
    pub bandwidth_sent_second_keepalive: u64,
    pub bandwidth_sent_second_control: u64,
    pub bandwidth_sent_minute_speech: u64,
    pub bandwidth_sent_minute_keepalive: u64,
    pub bandwidth_sent_minute_control: u64,
    pub bandwidth_received_second_speech: u64,
    pub bandwidth_received_second_keepalive: u64,
    pub bandwidth_received_second_control: u64,
    pub bandwidth_received_minute_speech: u64,
    pub bandwidth_received_minute_keepalive: u64,
    pub bandwidth_received_minute_control: u64,
}

/// One connected client.
#[derive(Debug, Clone)]
pub struct Client {
    pub id: u16,
    pub database_id: i64,
    /// The client's long-term key, as a base64 UID.
    pub uid: String,
    pub nickname: String,
    /// The hardware id (`hwid`) the client sent in `clientinit`.
    ///
    /// Memory only: it is used to replace a stale same-machine session on a fast
    /// reconnect, not to identify or persist the account.
    pub hwid: String,
    pub channel: u64,
    /// Explicit subscriptions, in addition to the current (implicit) channel.
    /// `None` keeps the full initial join view until a subscription command
    /// selects a concrete set. This belongs to a session, not to the database.
    pub subscribed_channels: Option<BTreeSet<u64>>,
    /// Former current rooms still in the client's book until it sends an
    /// unsubscribe. Moving alone does not tell TS3 to discard these occupants.
    pub retained_implicit_channels: BTreeSet<u64>,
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
    /// Unix seconds of the last command this client sent. `i_client_max_idletime`
    /// is measured from here; 0 disables the check.
    pub last_activity: i64,
    /// Antiflood points accumulated by recent commands. Decays with
    /// `settings.antiflood_points_tick_reduce` per second.
    pub flood_points: f64,
    /// Unix milliseconds of the last antiflood tick, for the decay.
    pub flood_last_ms: i64,
    /// Pinned to its current channel (`b_client_is_sticky`): it cannot move
    /// itself until the flag is cleared.
    pub is_sticky: bool,
    pub is_talker: bool,
    /// Whether the client is asking for talk power (`client_talk_request`).
    ///
    /// A request is a *statement* the client makes, not a permission the server
    /// grants: it appears in the member list so an operator can see who wants to
    /// speak. Stored and reported rather than acted on, because the decision
    /// belongs to whoever holds `i_client_talk_power`.
    pub talk_request: bool,
    /// The message that goes with the request.
    pub talk_request_message: String,
    pub talk_power: i32,
    pub needed_view_power: i32,
    pub channel_group: u64,
    pub server_groups: Vec<u64>,
    pub description: String,
    /// The client's opaque metadata blob (`client_meta_data`).
    ///
    /// A TeamSpeak 6 client puts its account token here; it is *not* a
    /// description and must travel back under the same name. Echoing it as
    /// `client_description` fails that field's size check (`invalid parameter
    /// size`, 0x0605) and the client drops the connection.
    pub meta_data: String,
    pub country: String,
    pub badges: String,
    pub signed_badges: String,
    /// The verified myTeamSpeak account ID (`client_myteamspeak_id`).
    ///
    /// Only set when `clientinit` carried a `authSign` that verified against
    /// this connection's shared IV. The raw field a client may send on its own
    /// is not trusted for display.
    pub myteamspeak_id: String,
    /// The account avatar (`client_myteamspeak_avatar`), opaque to the server.
    ///
    /// A TeamSpeak 6 client sends it with `clientinit` or `updatemytsdata`; the
    /// value is relayed so another client can show it. No network fetch is done
    /// here, and an empty value means the client named none (or had no verified
    /// account ID).
    pub myteamspeak_avatar: String,
    /// `client_integrations` from the client's myTeamSpeak account.
    pub integrations: String,
    /// `client_active_integrations_info` from the client's myTeamSpeak account.
    pub active_integrations_info: String,
    pub version: String,
    pub platform: String,
    pub connected_at: i64,
    /// The client's own icon id, or 0 for none.
    pub icon_id: i64,
    /// The phonetic spelling of the nickname, for screen readers.
    pub name_phonetic: String,
    /// How many offline messages this client has not read yet.
    ///
    /// Kept on the connection because both `clientinfo` and the join view report
    /// it, and they only have the `Client` in hand.
    pub unread_messages: usize,
    /// The connection statistics the client reported with `setconnectioninfo`.
    ///
    /// The client measures its own round trip and packet counts and pushes them
    /// here; `getconnectioninfo` answers with them instead of zeros, which is
    /// what a shell's connection panel reads. Empty until the client has sent a
    /// sample.
    pub connection: crate::world::ConnectionStats,
    /// The peer address this connection came from.
    ///
    /// Kept on the connection because `banclient` has to record an IP to ban,
    /// and the address is only known while the session is open. Empty for a
    /// client created in a test without a socket.
    pub ip: String,
    /// The peer's UDP source port, as `connection_client_port` reports it.
    pub port: u16,
}

impl Client {
    pub fn sees_channel(&self, channel: u64) -> bool {
        self.channel == channel
            || self.retained_implicit_channels.contains(&channel)
            || self
                .subscribed_channels
                .as_ref()
                .is_none_or(|channels| channels.contains(&channel))
    }

    /// Move while remembering the old room until the client's unsubscribe.
    /// Private rooms are not retained after leaving them.
    pub fn move_to_channel(&mut self, target: u64, may_retain_previous: bool) {
        if target != self.channel
            && may_retain_previous
            && self
                .subscribed_channels
                .as_ref()
                .is_some_and(|set| !set.contains(&self.channel))
        {
            self.retained_implicit_channels.insert(self.channel);
        }
        self.channel = target;
    }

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
            hwid: String::new(),
            channel: DEFAULT_CHANNEL,
            subscribed_channels: None,
            retained_implicit_channels: BTreeSet::new(),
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
            last_activity: 0,
            flood_points: 0.0,
            flood_last_ms: 0,
            is_sticky: false,
            is_talker: false,
            talk_request: false,
            talk_request_message: String::new(),
            talk_power: 75,
            needed_view_power: 75,
            channel_group: GUEST_CHANNEL_GROUP,
            server_groups: vec![GUEST_SERVER_GROUP],
            description: String::new(),
            meta_data: String::new(),
            country: String::new(),
            badges: String::new(),
            signed_badges: String::new(),
            myteamspeak_id: String::new(),
            myteamspeak_avatar: String::new(),
            integrations: String::new(),
            active_integrations_info: String::new(),
            version,
            platform,
            connected_at: time::OffsetDateTime::now_utc().unix_timestamp(),
            icon_id: 0,
            name_phonetic: String::new(),
            unread_messages: 0,
            connection: ConnectionStats::default(),
            ip: String::new(),
            port: 0,
        }
    }
}

/// A named group, for `servergrouplist` and `channelgrouplist`.
#[derive(Debug, Clone)]
pub struct Group {
    pub id: u64,
    pub name: String,
    pub kind: u32,
    pub icon_id: i64,
    /// Grants attached to this group, `permid -> Grant`.
    pub permissions: BTreeMap<u32, crate::perm::Grant>,
}

pub fn default_server_groups() -> Vec<Group> {
    let normal_permissions = || crate::perm::from_rows(crate::stock_groups::normal());
    vec![
        // Instance-level query groups and templates, exactly as the stock
        // database has them (`server_id = 0`).
        Group {
            id: 1,
            name: "Guest Server Query".to_string(),
            kind: 2,
            icon_id: 0,
            permissions: crate::perm::guest_query_grants(),
        },
        Group {
            id: 2,
            name: "Admin Server Query".to_string(),
            kind: 2,
            icon_id: 500,
            permissions: crate::perm::admin_query_grants(),
        },
        Group {
            id: 3,
            name: "Server Admin".to_string(),
            kind: 0,
            icon_id: 300,
            permissions: crate::perm::admin_template_grants(),
        },
        Group {
            id: 4,
            name: "Normal".to_string(),
            kind: 0,
            icon_id: 0,
            permissions: normal_permissions(),
        },
        Group {
            id: 5,
            name: "Guest".to_string(),
            kind: 0,
            icon_id: 0,
            permissions: crate::perm::guest_grants(),
        },
        Group {
            id: SERVER_ADMIN_GROUP,
            name: "Server Admin".to_string(),
            kind: 1,
            icon_id: 300,
            // The live group's own table, row for row: the server id is the
            // one scripts and clients expect, and the grants are the stock 211
            // set (not the template's, which is saved to the database).
            permissions: crate::perm::admin_grants(),
        },
        Group {
            id: 212,
            name: "Normal".to_string(),
            kind: 1,
            icon_id: 0,
            // A stock 3.13.9 gives Server Admin and Normal
            // `b_group_is_permanent=1`, so their `savedb` is 1; Guest is
            // temporary.
            permissions: normal_permissions(),
        },
        Group {
            id: GUEST_SERVER_GROUP,
            name: "Guest".to_string(),
            kind: 1,
            icon_id: 0,
            // The baseline a stock server grants every client: talk, whisper and
            // enough power to enter the default channels. Without these a fresh
            // client can do nothing, because an unset permission resolves to 0 —
            // the right default for an *admin* power and the wrong one for the
            // powers everyone has.
            permissions: crate::perm::guest_grants(),
        },
    ]
}

/// The stock channel group grants, taken verbatim from a live 3.13.9
/// snapshot. A stock server gives these groups real powers, so a snapshot we
/// create has to carry them too.
fn channel_group_grants(rows: &[(&str, i32)]) -> BTreeMap<u32, crate::perm::Grant> {
    rows.iter()
        .map(|&(name, value)| {
            let permid =
                crate::permissions::id(name).unwrap_or_else(|| panic!("unknown permission {name}"));
            (permid, crate::perm::Grant::allow(value))
        })
        .collect()
}

pub fn default_channel_groups() -> Vec<Group> {
    let channel_admin = channel_group_grants(&[
        ("i_channel_create_modify_with_codec_latency_factor_min", 1),
        ("b_channel_modify_make_temporary", 1),
        ("b_channel_modify_name", 1),
        ("b_channel_modify_topic", 1),
        ("b_channel_modify_description", 1),
        ("b_channel_modify_password", 1),
        ("b_channel_modify_codec", 1),
        ("b_channel_modify_codec_quality", 1),
        ("b_channel_modify_codec_latency_factor", 1),
        ("b_channel_modify_maxclients", 1),
        ("b_channel_modify_maxfamilyclients", 1),
        ("b_channel_modify_needed_talk_power", 1),
        ("b_channel_modify_make_codec_encrypted", 1),
        ("b_channel_delete_semi_permanent", 1),
        ("b_channel_delete_temporary", 1),
        ("b_channel_delete_flag_force", 1),
        ("i_channel_delete_power", 50),
        ("i_channel_description_view_power", 50),
        ("i_icon_id", 100),
        ("b_group_is_permanent", 1),
        ("i_group_auto_update_type", 40),
        ("i_group_needed_modify_power", 75),
        ("i_group_member_add_power", 50),
        ("i_group_needed_member_add_power", 50),
        ("i_group_member_remove_power", 50),
        ("i_group_needed_member_remove_power", 50),
        ("b_client_use_channel_commander", 1),
        ("i_client_kick_from_channel_power", 50),
        ("i_client_needed_kick_from_channel_power", 50),
        ("i_client_move_power", 50),
        ("i_client_needed_complain_power", 25),
        ("i_client_talk_power", 60),
        ("b_client_set_flag_talker", 1),
    ]);
    let operator = channel_group_grants(&[
        ("i_icon_id", 200),
        ("b_group_is_permanent", 1),
        ("i_group_auto_update_type", 35),
        ("i_group_needed_modify_power", 75),
        ("i_group_member_add_power", 30),
        ("i_group_needed_member_add_power", 30),
        ("i_group_member_remove_power", 30),
        ("i_group_needed_member_remove_power", 30),
        ("i_client_needed_complain_power", 25),
        ("i_client_talk_power", 50),
        ("b_client_set_flag_talker", 1),
    ]);
    let voice = channel_group_grants(&[
        ("i_icon_id", 600),
        ("b_group_is_permanent", 1),
        ("i_group_auto_update_type", 25),
        ("i_group_needed_modify_power", 75),
        ("i_group_needed_member_add_power", 25),
        ("i_group_needed_member_remove_power", 25),
        ("i_client_talk_power", 25),
    ]);
    let guest = channel_group_grants(&[
        ("i_group_auto_update_type", 10),
        ("i_group_needed_modify_power", 75),
    ]);
    vec![
        // The four stock templates (1–4) and the four regular groups (199–202),
        // with the official ids and icons. Templates exist so `channelgroupcopy`
        // has a source; the regular set is what clients join. A template carries
        // the same grants as its regular counterpart, as a stock database does.
        Group {
            id: 1,
            name: "Channel Admin".to_string(),
            kind: 0,
            icon_id: 100,
            permissions: channel_admin.clone(),
        },
        Group {
            id: 2,
            name: "Operator".to_string(),
            kind: 0,
            icon_id: 200,
            permissions: operator.clone(),
        },
        Group {
            id: 3,
            name: "Voice".to_string(),
            kind: 0,
            icon_id: 600,
            permissions: voice.clone(),
        },
        Group {
            id: 4,
            name: "Guest".to_string(),
            kind: 0,
            icon_id: 0,
            permissions: guest.clone(),
        },
        Group {
            id: 199,
            name: "Channel Admin".to_string(),
            kind: 1,
            icon_id: 100,
            permissions: channel_admin,
        },
        Group {
            id: 200,
            name: "Operator".to_string(),
            kind: 1,
            icon_id: 200,
            permissions: operator,
        },
        Group {
            id: 201,
            name: "Voice".to_string(),
            kind: 1,
            icon_id: 600,
            permissions: voice,
        },
        Group {
            id: 202,
            name: "Guest".to_string(),
            kind: 1,
            icon_id: 0,
            permissions: guest,
        },
    ]
}

impl From<&StoredGroup> for Group {
    fn from(stored: &StoredGroup) -> Self {
        Self {
            id: stored.id,
            name: stored.name.clone(),
            kind: stored.kind,
            icon_id: stored.icon_id,
            permissions: stored
                .permissions
                .iter()
                .map(|&(id, value, negated, skip)| {
                    (
                        id,
                        crate::perm::Grant {
                            value,
                            negated,
                            skip,
                        },
                    )
                })
                .collect(),
        }
    }
}

/// A complaint one client filed against another.
#[derive(Debug, Clone)]
pub struct Complaint {
    pub target: i64,
    pub target_name: String,
    pub from: i64,
    pub from_name: String,
    pub message: String,
    pub timestamp: i64,
}

impl From<&crate::store::StoredComplaint> for Complaint {
    fn from(stored: &crate::store::StoredComplaint) -> Self {
        Self {
            target: stored.target,
            target_name: stored.target_name.clone(),
            from: stored.from,
            from_name: stored.from_name.clone(),
            message: stored.message.clone(),
            timestamp: stored.timestamp,
        }
    }
}

impl From<&Complaint> for crate::store::StoredComplaint {
    fn from(complaint: &Complaint) -> Self {
        Self {
            target: complaint.target,
            target_name: complaint.target_name.clone(),
            from: complaint.from,
            from_name: complaint.from_name.clone(),
            message: complaint.message.clone(),
            timestamp: complaint.timestamp,
        }
    }
}

/// A temporary password with a validity window.
#[derive(Debug, Clone)]
pub struct TempPassword {
    pub password: String,
    pub description: String,
    pub channel: u64,
    pub start: i64,
    pub end: i64,
    /// The database id of whoever added it, for the own-vs-any split.
    pub creator: i64,
}

impl From<&crate::store::StoredTempPassword> for TempPassword {
    fn from(stored: &crate::store::StoredTempPassword) -> Self {
        Self {
            password: stored.password.clone(),
            description: stored.description.clone(),
            channel: stored.channel,
            start: stored.start,
            end: stored.end,
            creator: stored.creator,
        }
    }
}

impl From<&TempPassword> for crate::store::StoredTempPassword {
    fn from(entry: &TempPassword) -> Self {
        Self {
            password: entry.password.clone(),
            description: entry.description.clone(),
            channel: entry.channel,
            start: entry.start,
            end: entry.end,
            creator: entry.creator,
        }
    }
}

/// One row of `permoverview`: a grant and where it came from.
#[derive(Debug, Clone)]
pub struct OverviewEntry {
    pub permid: u32,
    pub value: i32,
    pub negated: bool,
    pub skip: bool,
    /// 0 client, 1 server group, 2 channel group, 3 channel.
    pub perm_type: u32,
    pub id1: u64,
    pub id2: u64,
}

/// A stored permission list as the live map.
fn stored_grants(rows: &[(u32, i32, bool, bool)]) -> crate::perm::Grants {
    rows.iter()
        .map(|&(id, value, negated, skip)| {
            (
                id,
                crate::perm::Grant {
                    value,
                    negated,
                    skip,
                },
            )
        })
        .collect()
}

/// The mutable state, always behind the world's mutex.
pub struct State {
    pub channels: BTreeMap<u64, Channel>,
    pub clients: BTreeMap<u16, Client>,
    pub server_groups: Vec<Group>,
    pub channel_groups: Vec<Group>,
    /// The persistent client database, keyed by uid.
    ///
    /// A reconnecting client keeps its database id, nickname and groups from
    /// here; the connection id in `clients` is new every time.
    pub database: BTreeMap<String, StoredClient>,
    /// Unredeemed privilege keys.
    pub tokens: Vec<StoredToken>,
    pub bans: Vec<StoredBan>,
    /// The server's name, as `serveredit` changes it.
    pub name: String,
    /// The welcome message shown on connect.
    pub welcome_message: String,
    /// The server password; empty means open.
    ///
    /// Stored as the official salted hash
    /// `base64(SHA-1(base64(SHA-1(plaintext)) + keypair))`, so the value can be
    /// written back to an official database unchanged. A legacy JSON state
    /// holds the plaintext until [`State::from_stored`] converts it.
    pub password: String,
    /// Whether `password` is already the official salted hash rather than
    /// plaintext from an older JSON state.
    pub password_hashed: bool,
    /// The server's `virtualserver_keypair`, which salts the password hash.
    ///
    /// Kept here so a join can verify a password without reaching into the
    /// store; the identity is fixed for the life of the world.
    pub keypair: String,
    /// The client limit; 0 means unlimited.
    pub max_clients: u32,
    /// Everything else `serveredit` can change and `serverinfo` reports.
    pub settings: crate::settings::ServerSettings,
    /// Bytes uploaded and downloaded over the file-transfer port.
    ///
    /// Counted here rather than on the transfer table so the totals survive a
    /// transfer's end and can be compared against `virtualserver_upload_quota`.
    /// Not persisted: a restart is a new accounting month as far as this server
    /// is concerned, which is the honest thing for a counter it cannot verify.
    pub bytes_uploaded: u64,
    pub bytes_downloaded: u64,
    /// Where the next client id comes from. Ids are reused only after a
    /// reconnect, and never while the old connection is still registered.
    pub next_client_id: u16,
    pub next_database_id: i64,
    pub next_channel_id: u64,
    pub next_ban_id: u64,
    /// Channel-and-client specific grants, keyed by `(channel, database id)`.
    pub channel_client_permissions: BTreeMap<(u64, i64), crate::perm::Grants>,
    /// Complaints one client filed against another.
    pub complaints: Vec<Complaint>,
    /// Offline messages waiting for their recipient.
    pub messages: Vec<crate::store::StoredMessage>,
    pub next_message_id: u64,
    /// Temporary passwords and the window they work in.
    pub temp_passwords: Vec<TempPassword>,
    /// ServerQuery logins clients created for themselves.
    pub query_logins: Vec<crate::store::StoredQueryLogin>,
    /// API keys created with `apikeyadd`.
    pub api_keys: Vec<crate::store::StoredApiKey>,
    /// Arbitrary client custom fields: `cldbid -> ident -> value`.
    pub custom_fields: BTreeMap<i64, BTreeMap<String, String>>,
    /// Per-client traffic totals, keyed by client database id.
    pub client_traffic: BTreeMap<i64, crate::store::StoredTraffic>,
    pub next_api_key_id: u64,
    /// When a channel was first seen without clients, as Unix seconds.
    ///
    /// `channellist -secondsempty` reports the age of this, and the sweep uses
    /// the same clock to apply `channel_delete_delay`. Runtime only: a restart
    /// deletes every non-permanent channel anyway.
    pub empty_since: BTreeMap<u64, i64>,
    /// Whether this process has already given its Admin Server Query overlay
    /// to an administrator. Runtime only: a restart gives the first Server
    /// Admin to join the overlay again, which is what an imported official
    /// database needs after an upgrade.
    pub operator_claimed: bool,
}

impl State {
    /// The regular group named `Server Admin`, whatever id the database gave it.
    ///
    /// A fresh server uses 9; an imported official database uses 211. Code that
    /// promotes an administrator has to follow the stored id, or a migration
    /// would hand out a group that does not exist.
    pub fn admin_group(&self) -> u64 {
        self.server_groups
            .iter()
            .find(|group| group.kind == 1 && group.name == "Server Admin")
            .map(|group| group.id)
            .unwrap_or(SERVER_ADMIN_GROUP)
    }

    /// The regular group named `Guest`, whatever id the database gave it.
    pub fn guest_group(&self) -> u64 {
        self.server_groups
            .iter()
            .find(|group| group.kind == 1 && group.name == "Guest")
            .map(|group| group.id)
            .unwrap_or(GUEST_SERVER_GROUP)
    }

    /// The channel group a client is actually in when its stored group is 0.
    ///
    /// An official database leaves the default channel's group implicit; the
    /// client still shows the server's default channel group. Reporting 0 made
    /// the Windows client draw its `%%CLIENT_CHANNEL_GROUP_*%%` placeholders.
    pub fn effective_channel_group(&self, group: u64) -> u64 {
        if group == 0 {
            self.settings.default_channel_group
        } else {
            group
        }
    }

    /// The regular channel group named `Guest`, or the configured default.
    pub fn guest_channel_group(&self) -> u64 {
        self.channel_groups
            .iter()
            .find(|group| group.kind == 1 && group.name == "Guest")
            .map(|group| group.id)
            .unwrap_or(self.settings.default_channel_group)
    }

    /// The children of `parent` in the official linked-list order.
    ///
    /// `channel_order` is the id of the previous sibling, not a sort index:
    /// 0 starts the list and every other child points at the one before it.
    /// A chain created by this server may contain a stale id, so unvisited
    /// channels are appended in id order instead of disappearing.
    pub fn ordered_sibling_ids(channels: &BTreeMap<u64, Channel>, parent: u64) -> Vec<u64> {
        let siblings: std::collections::BTreeSet<u64> = channels
            .values()
            .filter(|channel| channel.parent == parent)
            .map(|channel| channel.id)
            .collect();
        if siblings.is_empty() {
            return Vec::new();
        }
        let mut successor = BTreeMap::new();
        for channel in channels.values().filter(|channel| channel.parent == parent) {
            if channel.order != 0 && siblings.contains(&channel.order) {
                successor.insert(channel.order, channel.id);
            }
        }
        let start = channels
            .values()
            .filter(|channel| channel.parent == parent)
            .find(|channel| channel.order == 0)
            .map(|channel| channel.id)
            .or_else(|| {
                channels
                    .values()
                    .filter(|channel| channel.parent == parent)
                    .find(|channel| channel.order != 0 && !siblings.contains(&channel.order))
                    .map(|channel| channel.id)
            })
            .or_else(|| siblings.iter().next().copied());
        let mut out = Vec::with_capacity(siblings.len());
        let mut visited = std::collections::BTreeSet::new();
        let mut current = start;
        while let Some(id) = current {
            if !visited.insert(id) {
                break;
            }
            out.push(id);
            current = successor.get(&id).copied();
        }
        for id in siblings {
            if visited.insert(id) {
                out.push(id);
            }
        }
        out
    }

    /// Every channel in tree order: a parent, then its children in linked-list
    /// order, recursively. This is the order a stock `channellist` presents.
    pub fn ordered_channel_ids(channels: &BTreeMap<u64, Channel>) -> Vec<u64> {
        fn walk(
            parent: u64,
            channels: &BTreeMap<u64, Channel>,
            out: &mut Vec<u64>,
            visited: &mut std::collections::BTreeSet<u64>,
        ) {
            for id in State::ordered_sibling_ids(channels, parent) {
                if !visited.insert(id) {
                    continue;
                }
                out.push(id);
                walk(id, channels, out, visited);
            }
        }

        let mut out = Vec::with_capacity(channels.len());
        let mut visited = std::collections::BTreeSet::new();
        walk(0, channels, &mut out, &mut visited);
        // A channel whose parent is missing still has to be listed.
        for id in channels.keys().copied() {
            if visited.insert(id) {
                out.push(id);
                walk(id, channels, &mut out, &mut visited);
            }
        }
        out
    }

    /// The channel flagged as default, or the stock id 1 for a fresh server.
    pub fn default_channel(&self) -> u64 {
        self.channels
            .values()
            .find(|channel| channel.is_default)
            .map(|channel| channel.id)
            .unwrap_or_else(|| self.default_channel())
    }
    /// Builds the live state from what was on disk.
    pub fn from_stored(stored: &Stored) -> Self {
        let channels: BTreeMap<u64, Channel> = stored
            .channels
            .iter()
            .cloned()
            .map(|c| {
                let channel = Channel::from(c);
                (channel.id, channel)
            })
            .collect();
        // A file without a default channel would leave the server with nowhere
        // to put a client; repair rather than refuse.
        let mut channels = channels;
        if !channels.values().any(|c| c.is_default) {
            let default = Channel::default_channel();
            channels.entry(default.id).or_insert(default);
        }
        // Older states stored the default channel with timestamp 0; give it
        // the load time so `virtualserver_created` is a real instant.
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        for channel in channels.values_mut() {
            if channel.created_at == 0 {
                channel.created_at = now;
            }
        }

        let server_groups = if stored.server_groups.is_empty() {
            default_server_groups()
        } else {
            stored.server_groups.iter().map(Group::from).collect()
        };
        let channel_groups = if stored.channel_groups.is_empty() {
            default_channel_groups()
        } else {
            stored.channel_groups.iter().map(Group::from).collect()
        };

        // The official schema stores the password as
        // `base64(SHA-1(base64(SHA-1(plaintext)) + keypair))`. A JSON state
        // written by an older build stored the plaintext instead, so convert it
        // here once; after that the field is always the salted hash and the
        // value can be written straight back to an official database.
        let (password, password_hashed) = if stored.password.is_empty() {
            (String::new(), true)
        } else if stored.password_hashed {
            (stored.password.clone(), true)
        } else {
            let inner = crate::store::password_hash(&stored.password);
            (
                crate::store::salted_password_hash(&inner, &stored.identity),
                true,
            )
        };

        Self {
            channels,
            clients: BTreeMap::new(),
            server_groups,
            channel_groups,
            database: stored
                .clients
                .iter()
                .cloned()
                .map(|c| (c.uid.clone(), c))
                .collect(),
            tokens: stored.tokens.clone(),
            bans: stored.bans.clone(),
            name: stored.name.clone(),
            welcome_message: stored.welcome_message.clone(),
            password,
            password_hashed,
            keypair: stored.identity.clone(),
            max_clients: u32::from(stored.max_clients),
            settings: stored.settings.clone(),
            bytes_uploaded: 0,
            bytes_downloaded: 0,
            // 0 is reserved for the server itself in TeamSpeak's id space.
            next_client_id: stored.next_client_id.max(1),
            next_database_id: stored.next_database_id.max(1),
            next_channel_id: stored.next_channel_id.max(2),
            next_ban_id: stored.bans.iter().map(|b| b.id + 1).max().unwrap_or(1),
            channel_client_permissions: BTreeMap::new(),
            complaints: stored.complaints.iter().map(Complaint::from).collect(),
            messages: stored.messages.clone(),
            next_message_id: stored.next_message_id.max(1),
            temp_passwords: stored
                .temp_passwords
                .iter()
                .map(TempPassword::from)
                .collect(),
            query_logins: stored.query_logins.clone(),
            api_keys: stored.api_keys.clone(),
            custom_fields: stored.custom_fields.clone(),
            client_traffic: stored.client_traffic.clone(),
            next_api_key_id: stored.next_api_key_id.max(1),
            empty_since: BTreeMap::new(),
            operator_claimed: false,
        }
    }

    /// The grants that apply to one database client in one channel, highest
    /// precedence first.
    ///
    /// The order is the documented one: the client's own grants, its server
    /// groups, its channel group, then the channel's own. The channel-client
    /// grants are folded in with the client's, because they are the same
    /// "specifically about this client" level.
    pub fn permission_sources(&self, database_id: i64, channel: u64) -> Vec<crate::perm::Grants> {
        let mut sources = Vec::new();

        // 1. Grants attached to this client.
        if let Some(row) = self
            .database
            .values()
            .find(|c| c.database_id == database_id)
        {
            let own = stored_grants(&row.permissions);
            if !own.is_empty() {
                sources.push(own);
            }
            // 1b. Grants attached to this client *in this channel*.
            if let Some(in_channel) = self.channel_client_permissions.get(&(channel, database_id))
                && !in_channel.is_empty()
            {
                sources.push(in_channel.clone());
            }
            // 2. The client's server groups, combined as one tier: the best
            // value wins rather than the groups being summed.
            let groups: Vec<&crate::perm::Grants> = row
                .server_groups
                .iter()
                .filter_map(|id| self.server_groups.iter().find(|g| g.id == *id))
                .map(|group| &group.permissions)
                .collect();
            let combined = crate::perm::combine_groups(groups);
            if !combined.is_empty() {
                sources.push(combined);
            }
            // 3. The client's channel group — unless the client holds
            // `b_client_skip_channelgroup_permissions`. That right is resolved
            // from the sources added so far (its own grants and server groups),
            // not from the channel group it is meant to bypass, or it would
            // always look absent.
            let skips_channel_group = {
                let refs: Vec<&crate::perm::Grants> = sources.iter().collect();
                crate::perm::resolve(
                    &refs,
                    crate::perm::known::b_client_skip_channelgroup_permissions(),
                ) >= 1
            };
            if !skips_channel_group
                && let Some(group) = self
                    .channel_groups
                    .iter()
                    .find(|g| g.id == row.channel_group)
                && !group.permissions.is_empty()
            {
                sources.push(group.permissions.clone());
            }
        } else if let Some(client) = self.clients.values().find(|c| c.database_id == database_id) {
            // A live client whose database row is missing still has its groups
            // on the connection. Resolving from those is better than granting
            // nothing: a client that lost its row would otherwise be unable to
            // talk, move or whisper, which looks like a broken server rather
            // than a missing row.
            let groups: Vec<&crate::perm::Grants> = client
                .server_groups
                .iter()
                .filter_map(|id| self.server_groups.iter().find(|g| g.id == *id))
                .map(|group| &group.permissions)
                .collect();
            let combined = crate::perm::combine_groups(groups);
            if !combined.is_empty() {
                sources.push(combined);
            }
            let skips_channel_group = {
                let refs: Vec<&crate::perm::Grants> = sources.iter().collect();
                crate::perm::resolve(
                    &refs,
                    crate::perm::known::b_client_skip_channelgroup_permissions(),
                ) >= 1
            };
            if !skips_channel_group
                && let Some(group) = self
                    .channel_groups
                    .iter()
                    .find(|g| g.id == client.channel_group)
                && !group.permissions.is_empty()
            {
                sources.push(group.permissions.clone());
            }
        }

        // 4. The channel's own grants.
        if let Some(channel) = self.channels.get(&channel)
            && !channel.permissions.is_empty()
        {
            sources.push(channel.permissions.clone());
        }

        sources
    }

    /// The resolved value of one permission for a client in a channel.
    pub fn permission(&self, database_id: i64, channel: u64, permid: u32) -> i32 {
        let sources = self.permission_sources(database_id, channel);
        let refs: Vec<&crate::perm::Grants> = sources.iter().collect();
        crate::perm::resolve(&refs, permid)
    }

    /// The resolved value of one permission for a live client.
    pub fn effective_permission(&self, client_id: u16, permid: u32) -> Option<i32> {
        let client = self.clients.get(&client_id)?;
        Some(self.permission(client.database_id, client.channel, permid))
    }

    /// The highest value of a permission across the client's sources.
    ///
    /// Some permissions are *caps* or *floors* rather than additive grants: a
    /// quality ceiling of 7 from one group and 10 from another means the client
    /// may use 10, not 17. `permission` sums the sources, which is right for the
    /// powers that are meant to add up and wrong for these. This takes the
    /// maximum instead, and ignores negations because a cap cannot be negative.
    pub fn highest_permission(&self, client_id: u16, permid: u32) -> Option<i32> {
        let client = self.clients.get(&client_id)?;
        self.permission_sources(client.database_id, client.channel)
            .iter()
            .filter_map(|grants| grants.get(&permid))
            .filter(|grant| !grant.negated)
            .map(|grant| grant.value)
            .max()
    }

    /// A client's Grant-Power for a named permission.
    ///
    /// The `i_needed_modify_power_<name>` family is not in the vendored
    /// `Permissions.csv`, so it has no `permid` and cannot be resolved the normal
    /// way. It is stored in the same grant maps under a synthetic id:
    /// `GRANT_POWER_BASE + permid`, so it persists, resolves through the normal
    /// precedence, and never collides with a real permission (the table has 249
    /// rows). A Grant-Power of 0 — the default, because a stock guest holds none
    /// — means the client may not grant that permission at all, which is what
    /// makes the escalation rules hold.
    pub fn grant_power(&self, client_id: u16, permission: &str) -> i32 {
        let Some(key) = grant_power_key(permission) else {
            return 0;
        };
        let Some(client) = self.clients.get(&client_id) else {
            return 0;
        };
        // A Grant-Power is a *ceiling* on what may be handed out, so the highest
        // source wins rather than the sum. Summing would let a client that is in
        // two groups with a Grant-Power of 75 each claim 150 and hand out more
        // than either group allows.
        self.permission_sources(client.database_id, client.channel)
            .iter()
            .filter_map(|grants| grants.get(&key))
            .map(|grant| {
                if grant.negated {
                    -grant.value
                } else {
                    grant.value
                }
            })
            .max()
            .unwrap_or(0)
    }

    /// How deep a channel sits in the tree: 0 for a top-level channel.
    pub fn channel_depth(&self, channel_id: u64) -> i64 {
        let mut depth = 0;
        let mut current = channel_id;
        // A cycle in the parent links would loop forever; the create path never
        // makes one, but a corrupt state file could, so bound the walk.
        while let Some(channel) = self.channels.get(&current) {
            if channel.parent == 0 || depth > 1000 {
                break;
            }
            depth += 1;
            current = channel.parent;
        }
        depth
    }

    /// A group's value for one `i_group_needed_*` permission, 0 when unset.
    pub fn group_needed_power(&self, group_id: u64, permid: u32) -> i32 {
        self.server_groups
            .iter()
            .find(|g| g.id == group_id)
            .and_then(|g| g.permissions.get(&permid))
            .map(|g| g.value)
            .unwrap_or(0)
    }

    /// A *channel* group's `i_group_needed_modify_power`.
    ///
    /// Channel group ids overlap the server group templates (1-4 are both), so
    /// this cannot reuse the server-group lookup.
    pub fn channel_group_needed_modify_power(&self, group_id: u64) -> i32 {
        self.channel_groups
            .iter()
            .find(|g| g.id == group_id)
            .and_then(|g| {
                g.permissions
                    .get(&crate::perm::known::i_group_needed_modify_power())
            })
            .map(|g| g.value)
            .unwrap_or(0)
    }

    /// A group's `i_group_needed_modify_power`, 0 when it has none.
    pub fn group_needed_modify_power(&self, group_id: u64) -> i32 {
        self.group_needed_power(group_id, crate::perm::known::i_group_needed_modify_power())
    }

    /// Whether `invoker` may act on `target`: its power must meet the target's
    /// `needed` power.
    ///
    /// This is the `i_client_needed_*` rule. `needed_permid` is the target's
    /// threshold (`i_client_needed_kick_from_server_power`, say) and `power_permid`
    /// is the invoker's own (`i_client_kick_from_server_power`). Without it a
    /// guest with power 1 could kick an admin whose needed power is 100 — the
    /// permission check alone only asks "may you kick at all", not "may you kick
    /// *this* client".
    pub fn can_act_on(
        &self,
        invoker: u16,
        target: u16,
        power_permid: u32,
        needed_permid: u32,
    ) -> bool {
        // Acting on yourself is not a power question — kicking or banning
        // yourself is allowed, and moving yourself never reaches this check. The
        // callers that must refuse self-action (moving another) test for it
        // themselves.
        //
        // The comparison is `>=`, which is what the server's own
        // `doc/permissiondoc.txt` says: "You can only successfully issue the
        // action the permission controls if your power is equal or greater than
        // the associated needed power", and the kick example repeats "if you
        // have equal or greater power, you will be able to kick this client".
        // A live 3.13.9 confirms it: an admin (kick power 75) kicks another
        // admin (needed power 75).
        //
        // A guest is still kept out by the *needed* side, not by making the
        // comparison strict: a stock Guest holds `i_client_needed_kick_*` = 25,
        // so a guest's kick power of 0 is below a peer's floor of 25.
        let (Some(invoker_power), Some(target_needed)) = (
            self.effective_permission(invoker, power_permid),
            self.effective_permission(target, needed_permid),
        ) else {
            return false;
        };
        invoker_power >= target_needed
    }

    /// Whether a live client passes a boolean permission.
    pub fn client_allows(&self, client_id: u16, permid: u32) -> bool {
        self.effective_permission(client_id, permid)
            .map(|value| value >= 1)
            .unwrap_or(false)
    }

    /// Whether the database client with this uid passes a permission.
    ///
    /// Used during admission, before there is a connection to ask about: a
    /// returning client is already in the database with its groups, and that is
    /// enough to decide whether it may use a reserved slot.
    pub fn uid_allows(&self, uid: &str, permid: u32) -> bool {
        let Some(row) = self.database.get(uid) else {
            return false;
        };
        self.permission(row.database_id, self.default_channel(), permid) >= 1
    }

    /// Every permission with a non-zero value for a client in a channel, with the
    /// source it came from. This is what `permoverview` lists.
    pub fn permission_overview(
        &self,
        database_id: i64,
        channel: u64,
        _requester: u16,
    ) -> Vec<OverviewEntry> {
        let mut entries = Vec::new();
        let mut seen = std::collections::BTreeSet::new();

        let client_channel = if channel == 0 {
            self.clients
                .values()
                .find(|c| c.database_id == database_id)
                .map(|c| c.channel)
                .unwrap_or_else(|| self.default_channel())
        } else {
            channel
        };

        // Walk the same sources the resolver uses, recording where each value
        // came from so the client can show it.
        let push = |entries: &mut Vec<OverviewEntry>,
                    seen: &mut std::collections::BTreeSet<u32>,
                    grants: &crate::perm::Grants,
                    perm_type: u32,
                    id1: u64,
                    id2: u64| {
            for (&permid, &grant) in grants {
                seen.insert(permid);
                entries.push(OverviewEntry {
                    permid,
                    value: grant.value,
                    negated: grant.negated,
                    skip: grant.skip,
                    perm_type,
                    id1,
                    id2,
                });
            }
        };

        if let Some(row) = self
            .database
            .values()
            .find(|c| c.database_id == database_id)
        {
            push(
                &mut entries,
                &mut seen,
                &stored_grants(&row.permissions),
                0,
                database_id as u64,
                0,
            );
            if let Some(in_channel) = self
                .channel_client_permissions
                .get(&(client_channel, database_id))
            {
                push(
                    &mut entries,
                    &mut seen,
                    in_channel,
                    0,
                    database_id as u64,
                    client_channel,
                );
            }
            for group in &row.server_groups {
                if let Some(group) = self.server_groups.iter().find(|g| g.id == *group) {
                    push(&mut entries, &mut seen, &group.permissions, 1, group.id, 0);
                }
            }
            if let Some(group) = self
                .channel_groups
                .iter()
                .find(|g| g.id == row.channel_group)
            {
                push(
                    &mut entries,
                    &mut seen,
                    &group.permissions,
                    2,
                    group.id,
                    client_channel,
                );
            }
        }
        if let Some(channel) = self.channels.get(&client_channel) {
            push(
                &mut entries,
                &mut seen,
                &channel.permissions,
                3,
                client_channel,
                0,
            );
        }

        entries
    }

    /// Recomputes every live client's talk power from its permission sources.
    ///
    /// Talk power is not a stored field a client carries; it is the resolved
    /// value of `i_client_talk_power`, which comes from the client's server
    /// groups, channel group and channel. It therefore has to be recomputed
    /// whenever any of those changes — a promotion, a token redeem, a channel
    /// move, a group edit — or the gate compares against a stale number. Before
    /// this existed the field was a hard-coded 75, so a channel that asked for
    /// more than 75 turned away everyone including an admin.
    pub fn refresh_talk_power(&mut self) {
        let permid = crate::perm::known::i_client_talk_power();
        let ids: Vec<(u16, i64, u64)> = self
            .clients
            .values()
            .map(|c| (c.id, c.database_id, c.channel))
            .collect();
        for (id, database_id, channel) in ids {
            let power = self.permission(database_id, channel, permid);
            if let Some(client) = self.clients.get_mut(&id) {
                client.talk_power = power;
            }
        }
    }

    /// The instance and start/stop verbs a stock 3.13.9 keeps in Admin Server
    /// Query, as stored permission rows.
    fn operator_permissions() -> Vec<(u32, i32, bool, bool)> {
        [
            "b_channel_create_modify_with_codec_celtmono48",
            "b_channel_create_modify_with_codec_speex16",
            "b_channel_create_modify_with_codec_speex32",
            "b_channel_create_modify_with_codec_speex8",
            "b_channel_create_private",
            "b_channel_group_inheritance_end",
            "b_client_is_sticky",
            "b_group_is_permanent",
            "b_serverinstance_modify_settings",
            "b_serverinstance_permission_find",
            "b_serverinstance_permission_list",
            "b_serverinstance_stop",
            "b_serverquery_login_create",
            "b_serverquery_login_delete",
            "b_serverquery_login_list",
            "b_virtualserver_create",
            "b_virtualserver_delete",
            "b_virtualserver_permission_reset",
            "b_virtualserver_select",
            "b_virtualserver_start_any",
            "b_virtualserver_stop_any",
            "i_client_max_clones_uid",
        ]
        .iter()
        .map(|name| {
            (
                crate::permissions::id(name).unwrap_or_else(|| panic!("unknown permission {name}")),
                1,
                false,
                false,
            )
        })
        .collect()
    }

    /// Makes `database_id` a Server Admin.
    ///
    /// A fresh server has no one who may administer it, so the first client to
    /// join is promoted. This is the decision a stock server makes; the
    /// alternative — a server nobody can configure — is worse than the security
    /// question, which the operator answers by setting a password.
    pub fn promote_to_admin(&mut self, database_id: i64) {
        // The stored row and any live connection are separate: a client that has
        // not been written to the database yet has no row, but still needs the
        // group on its connection. Either one alone is enough to make the
        // promotion stick.
        let admin = self.admin_group();
        let mut promoted = false;
        if let Some(row) = self
            .database
            .values_mut()
            .find(|c| c.database_id == database_id)
        {
            if !row.server_groups.contains(&admin) {
                row.server_groups.push(admin);
            }
            promoted = true;
        }
        for client in self.clients.values_mut() {
            if client.database_id == database_id && !client.server_groups.contains(&admin) {
                client.server_groups.push(admin);
                promoted = true;
            }
        }
        // A stock server reserves the instance and start/stop verbs for
        // Admin Server Query. This server has no privilege-key flow that
        // would hand the operator a separate query login, so the operator
        // gets those verbs on its own row. The Server Admin *group* keeps
        // the stock table; this is a per-client overlay.
        self.grant_operator_overlay(database_id);
        if promoted {
            self.refresh_talk_power();
        }
    }

    /// Adds the Admin Server Query verbs to one client's own row.
    ///
    /// Returns whether a grant was added. The claim flag is set even when the
    /// row already had everything, because the run has still chosen its
    /// operator.
    pub fn grant_operator_overlay(&mut self, database_id: i64) -> bool {
        self.operator_claimed = true;
        let Some(row) = self
            .database
            .values_mut()
            .find(|c| c.database_id == database_id)
        else {
            return false;
        };
        let mut added = false;
        for (permid, value, negated, skip) in Self::operator_permissions() {
            if !row.permissions.iter().any(|(id, _, _, _)| *id == permid) {
                row.permissions.push((permid, value, negated, skip));
                added = true;
            }
        }
        if added {
            self.refresh_talk_power();
        }
        added
    }

    /// Whether this process has already chosen its operator.
    pub fn operator_claimed(&self) -> bool {
        self.operator_claimed
    }

    /// Whether a ban currently matches `uid` or `ip`.
    ///
    /// An expired ban is not a ban. The list keeps it so `banlist` can show it
    /// (and the operator can see what happened), but the check has to compare
    /// against the clock — otherwise a one-hour ban is permanent, which is the
    /// opposite of what the operator asked for.
    pub fn is_banned(&self, uid: &str, ip: &str, nickname: &str) -> bool {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        self.bans.iter().any(|ban| {
            let live = ban.expires_at == 0 || ban.expires_at > now;
            live && ((!ban.uid.is_empty() && ban.uid == uid)
                || (!ban.ip.is_empty() && ban.ip == ip)
                // A ban by nickname matches the name the client is asking for,
                // which is the only identity it has at join time.
                || (!ban.nickname.is_empty() && ban.nickname.eq_ignore_ascii_case(nickname)))
        })
    }

    /// How many unread offline messages this uid has.
    pub fn unread_for(&self, uid: &str) -> usize {
        self.messages
            .iter()
            .filter(|m| m.uid == uid && !m.read)
            .count()
    }

    /// Drops bans whose time has run out.
    pub fn purge_expired_bans(&mut self) -> usize {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let before = self.bans.len();
        self.bans
            .retain(|ban| ban.expires_at == 0 || ban.expires_at > now);
        before - self.bans.len()
    }

    /// Whether `inner` — a client's `base64(SHA-1(plaintext))` — is a
    /// temporary password whose window is open.
    ///
    /// The window is checked here rather than when the entry is written: a
    /// password that was valid when created must stop working on its own, with
    /// no timer and no cleanup job that could fail. Entries keep the plaintext
    /// (an operator reads them back with `servertemppasswordlist`), so each one
    /// is hashed for the comparison rather than the client's value.
    pub fn temp_password_matches(&self, inner: &str) -> bool {
        if inner.is_empty() {
            return false;
        }
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        self.temp_passwords.iter().any(|entry| {
            crate::store::password_hash(&entry.password) == inner
                && entry.start <= now
                && now < entry.end
        })
    }

    /// Adds a privilege key that grants a server group, and returns it.
    ///
    /// The bootstrap path: a fresh or recovered server has no way in without
    /// one, and printing it is what a real server does on first start.
    pub fn issue_token(&mut self, group: u64, description: &str) -> String {
        let token = crate::random_token();
        self.tokens.push(crate::store::StoredToken {
            token: token.clone(),
            description: description.to_string(),
            group,
            channel_group: 0,
            channel: 0,
            token_type: 0,
            created_at: time::OffsetDateTime::now_utc().unix_timestamp(),
            // A recovery key is not a guest invite: it exists so the operator
            // can get back in, possibly more than once while setting the server
            // up. `0` is "unlimited" in this store, which is what a key that
            // lives until it is deleted should say.
            uses_left: 0,
        });
        token
    }

    /// Whether anyone is a Server Admin yet.
    pub fn has_admin(&self) -> bool {
        self.database
            .values()
            .any(|row| row.server_groups.contains(&self.admin_group()))
    }

    /// The configured client limit, `0` meaning unlimited.
    pub fn max_clients(&self) -> u32 {
        self.max_clients
    }

    /// The state as it should be written to disk.
    ///
    /// Live connections are not included: a restart means everyone reconnects.
    /// The database rows are, which is what keeps a client's groups.
    pub fn to_stored(&self, template: &Stored) -> Stored {
        let mut stored = template.clone();
        // Semi-permanent channels exist until the server restarts and temporary
        // ones are deleted when empty, so only permanent channels belong in a
        // saved database.
        stored.channels = self
            .channels
            .values()
            .filter(|c| c.is_permanent)
            .map(StoredChannel::from)
            .collect();
        stored.server_groups = self.server_groups.iter().map(StoredGroup::from).collect();
        stored.channel_groups = self.channel_groups.iter().map(StoredGroup::from).collect();
        stored.clients = self.database.values().cloned().collect();
        stored.tokens = self.tokens.clone();
        stored.bans = self.bans.clone();
        stored.name = self.name.clone();
        stored.welcome_message = self.welcome_message.clone();
        stored.password = self.password.clone();
        stored.password_hashed = self.password_hashed;
        stored.max_clients = self.max_clients.min(u32::from(u16::MAX)) as u16;
        stored.settings = self.settings.clone();
        stored.next_client_id = self.next_client_id;
        stored.next_database_id = self.next_database_id;
        stored.next_channel_id = self.next_channel_id;
        stored.messages = self.messages.clone();
        stored.complaints = self
            .complaints
            .iter()
            .map(crate::store::StoredComplaint::from)
            .collect();
        stored.temp_passwords = self
            .temp_passwords
            .iter()
            .map(crate::store::StoredTempPassword::from)
            .collect();
        stored.next_message_id = self.next_message_id;
        stored.query_logins = self.query_logins.clone();
        stored.api_keys = self.api_keys.clone();
        stored.custom_fields = self.custom_fields.clone();
        stored.client_traffic = self.client_traffic.clone();
        stored.next_api_key_id = self.next_api_key_id;
        stored
    }

    /// A hot handover is not a cold restart. Carry every live channel into
    /// the replacement process without writing transient channels to disk.
    pub fn to_handover(&self, template: &Stored) -> Stored {
        let mut snapshot = self.to_stored(template);
        snapshot.channels = self.channels.values().map(StoredChannel::from).collect();
        snapshot
    }

    /// Whether a ServerQuery login matches, by name and password.
    pub fn query_login_matches(&self, name: &str, password: &str) -> bool {
        self.query_logins.iter().any(|login| {
            login.name == name
                && if login.hashed {
                    login.password == crate::store::password_hash(password)
                } else {
                    login.password == password
                }
        })
    }

    /// The server serialised in the snapshot line format.
    ///
    /// A snapshot is the same `name=value name=value|…` syntax a client sees,
    /// with one row per object. Only the fields a deploy could restore are
    /// included; a full snapshot also carries every permission, which this
    /// server can regenerate.
    pub fn snapshot_text(&self, config: &crate::ServerConfig) -> String {
        let escape = |value: &str| {
            value
                .replace('\\', "\\\\")
                .replace(' ', "\\s")
                .replace('|', "\\p")
                .replace('/', "\\/")
                .replace('\n', "\\n")
        };
        let mut out = String::new();
        out.push_str(&format!(
            "virtualserver_name={} virtualserver_maxclients={} virtualserver_port={}",
            escape(&self.name),
            self.max_clients,
            config.port
        ));
        for channel in self.channels.values().filter(|c| c.is_permanent) {
            out.push_str(&format!(
                "|channel_name={} channel_order={} cid={} cpid={} channel_codec={} channel_codec_quality={} channel_flag_permanent={}",
                escape(&channel.name),
                channel.order,
                channel.id,
                channel.parent,
                channel.codec,
                channel.codec_quality,
                u32::from(channel.is_permanent)
            ));
        }
        out
    }

    /// Replaces this server's name, settings and channels with a snapshot.
    ///
    /// `snapshot_text` writes the same line format this reads, so a create
    /// followed by a deploy is the round trip the protocol promises. The input
    /// is the `data` argument of `serversnapshotdeploy`, which the query parser
    /// has already unescaped.
    ///
    /// Returns the `(old, new)` channel-id pairs, which is what `-mapping`
    /// reports: a deploy may renumber channels, and a caller that held the old
    /// ids needs to know what they became.
    ///
    /// Clients, bans, tokens and the database are untouched. A snapshot is the
    /// *server layout* — what an operator built — and deploying one must not
    /// disconnect the people standing in it or restore keys that were already
    /// redeemed.
    pub fn deploy_snapshot(&mut self, data: &str, config: &crate::ServerConfig) -> Vec<(u64, u64)> {
        // Split on `|`, then on spaces, then on the first `=`. Values were
        // escaped on the way out; this reads them back the way `CommandParser`
        // would.
        let rows: Vec<Vec<(&str, &str)>> = data
            .split('|')
            .map(|row| {
                row.split_whitespace()
                    .filter_map(|pair| pair.split_once('='))
                    .collect()
            })
            .filter(|row: &Vec<(&str, &str)>| !row.is_empty())
            .collect();
        let Some(header) = rows.first() else {
            return Vec::new();
        };
        let get = |row: &[(&str, &str)], key: &str| -> Option<String> {
            row.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| unescape_snapshot(value))
        };

        if let Some(name) = get(header, "virtualserver_name")
            && !name.is_empty()
        {
            self.name = name;
        }
        if let Some(limit) = get(header, "virtualserver_maxclients").and_then(|v| v.parse().ok()) {
            self.max_clients = limit;
        }
        // The port is informational here: the process owns the socket, and a
        // snapshot cannot move it. Keep the live one so the reply and
        // `serverinfo` stay truthful.
        let _ = config;

        // Build the new channel set from the snapshot rows. The first row is
        // the server header, so a channel row is any later row with a name.
        let mut channels = BTreeMap::new();
        let mut mapping = Vec::new();
        let mut next_id = 2u64;
        for row in rows.iter().skip(1) {
            let Some(name) = get(row, "channel_name") else {
                continue;
            };
            let old_id = get(row, "cid").and_then(|v| v.parse().ok()).unwrap_or(0);
            // Keep the snapshot's own id when it is free. Deploying a snapshot
            // back onto the server it came from must not renumber anything: a
            // client holding `cid=1` would otherwise be pointing at nothing.
            // A new id is allocated only for a missing or already-taken one,
            // which is what `-mapping` exists to report.
            let new_id = if old_id != 0 && !channels.contains_key(&old_id) && old_id != 0 {
                old_id
            } else {
                while channels.contains_key(&next_id) {
                    next_id += 1;
                }
                let id = next_id;
                next_id += 1;
                id
            };
            next_id = next_id.max(new_id + 1);
            if old_id != 0 && old_id != new_id {
                mapping.push((old_id, new_id));
            }
            let parent_old = get(row, "cpid").and_then(|v| v.parse().ok()).unwrap_or(0);
            // A parent that has not been seen yet keeps its old id for now and
            // is remapped in a second pass; ids in a snapshot are written in
            // creation order, so this is rare but not impossible.
            let channel = Channel {
                id: new_id,
                permissions: BTreeMap::new(),
                parent: parent_old,
                name,
                topic: String::new(),
                description: String::new(),
                order: get(row, "channel_order")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
                codec: get(row, "channel_codec")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(5),
                codec_quality: get(row, "channel_codec_quality")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(10),
                is_unencrypted: get(row, "channel_codec_is_unencrypted")
                    .map(|v| v != "0")
                    .unwrap_or(true),
                max_clients: -1,
                max_family_clients: -1,
                needed_talk_power: 0,
                is_default: false,
                is_private: get(row, "channel_flag_private")
                    .map(|v| v == "1")
                    .unwrap_or(false),
                is_permanent: get(row, "channel_flag_permanent")
                    .map(|v| v != "0")
                    .unwrap_or(true),
                is_semi: get(row, "channel_flag_semi_permanent")
                    .map(|v| v != "0")
                    .unwrap_or(false),
                has_password: false,
                password: String::new(),
                created_at: time::OffsetDateTime::now_utc().unix_timestamp(),
                delete_delay: 0,
                name_phonetic: String::new(),
                unique_identifier: String::new(),
                forced_silence: false,
            };
            channels.insert(new_id, channel);
        }

        // Second pass: rewrite parents through the mapping, and give the
        // default channel its flag. A snapshot always has at least one channel;
        // if it does not, keep the live default rather than leaving the server
        // with none.
        if !channels.is_empty() {
            let remap = |old: u64| -> u64 {
                if old == 0 {
                    return 0;
                }
                mapping
                    .iter()
                    .find(|(from, _)| *from == old)
                    .map(|(_, to)| *to)
                    .unwrap_or(old)
            };
            for channel in channels.values_mut() {
                channel.parent = remap(channel.parent);
            }
            if let Some(first) = channels.values_mut().next() {
                first.is_default = true;
            }
            self.channels = channels;
            self.next_channel_id = next_id;
            // Channel-scoped grants point at ids that no longer exist.
            self.channel_client_permissions.clear();
        }
        mapping
    }

    /// Puts a member that was handed over back into the live table.
    ///
    /// The live table is what the permission check looks the client up in, and
    /// what the member list is built from. A handover has to bring it across,
    /// or the new process knows the accounts but not the sessions.
    pub fn restore_member(&mut self, member: &crate::live::LiveClient) -> bool {
        // An older sender may omit the transient room. Do not advertise a
        // dangling member or silently bridge its audio into a different room.
        if !self.channels.contains_key(&member.channel) {
            return false;
        }
        let mut client = Client::new(
            member.id,
            member.database_id,
            member.uid.clone(),
            member.nickname.clone(),
            member.version.clone(),
            member.platform.clone(),
        );
        member.apply(&mut client);
        self.clients.insert(member.id, client);
        true
    }

    /// Adds a client and returns the id and database id it was given.
    pub fn add_client(
        &mut self,
        uid: String,
        nickname: String,
        version: String,
        platform: String,
    ) -> (u16, i64) {
        // The session id and the database row id are two different numbers, and
        // they come from two counters that run independently: the row ids
        // come from the database and the session ids from this server's own
        // connection counter. A stock server counts them the same way, and the
        // two sequences overlap there too — an id that is both is not an
        // error, because a client pairs the two from the enter-view
        // notification.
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

/// The synthetic `permid` a Grant-Power is stored under.
///
/// The `i_needed_modify_power_*` family exists in the real server but not in the
/// vendored `Permissions.csv`, so it has no row index and no `permid`. Storing it
/// above the table keeps the same map, the same persistence and the same
/// precedence; the only difference is that nothing in the table can name it.
pub const GRANT_POWER_BASE: u32 = 100_000;

/// The synthetic id for a permission's Grant-Power, or `None` when the name is
/// not a permission this table knows.
///
/// Accepts both a plain permission name and an `i_needed_modify_power_<name>`
/// one, so editing a Grant-Power resolves to that Grant-Power's own id (rule 5).
pub fn grant_power_key(permission: &str) -> Option<u32> {
    let base = permission.strip_prefix("i_needed_modify_power_");
    let name = base.unwrap_or(permission);
    // The official table names a Grant-Power after the permission without its
    // type prefix: `i_needed_modify_power_channel_create_child` for
    // `b_channel_create_child`, `..._client_kick_from_server_power` for
    // `i_client_kick_from_server_power`. Try the full name first, then the
    // prefixed forms.
    let prefixed = |name: &str| {
        ["b_", "i_", "s_", "c_", "i_ft_"]
            .iter()
            .find_map(|prefix| crate::permissions::id(&format!("{prefix}{name}")))
    };
    let permid = crate::permissions::id(name).or_else(|| prefixed(name))?;
    // A client-only name the stock table dropped has no official id, so it has
    // no Grant-Power either; accepting one would ship a colliding number.
    if !crate::permissions::is_wire_known(permid) {
        return None;
    }
    // A Grant-Power of a Grant-Power is not itself a grantable permission; it is
    // the same Grant-Power, which is what rule 5 compares against.
    Some(GRANT_POWER_BASE + permid)
}

/// The official short name for a Grant-Power stored under `permid`.
///
/// The inverse of [`grant_power_key`]: the stock table drops the permission's
/// type prefix, so `b_virtualserver_info_view` becomes
/// `i_needed_modify_power_virtualserver_info_view`, not
/// `..._b_virtualserver_info_view`. Snapshots, exports and permission replies
/// use this form.
pub fn grant_power_name(permid: u32) -> Option<String> {
    let base = permid.checked_sub(GRANT_POWER_BASE)?;
    let name = crate::permissions::name(base);
    if name == "unknown" {
        return None;
    }
    let short = name
        .strip_prefix("b_")
        .or_else(|| name.strip_prefix("i_"))?;
    Some(format!("i_needed_modify_power_{short}"))
}

/// Reverses the escaping `snapshot_text` applies.
fn unescape_snapshot(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('p') => out.push('|'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('/') => out.push('/'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Who a peer is in the broadcast table.
///
/// A connected client has a connection id and is also a row in `State.clients`.
/// A ServerQuery connection has neither: it is only a subscriber, so it gets an
/// id from a separate counter that can never collide with a client id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerId {
    Client(u16),
    Query(u64),
}

/// What a notification is about, for a subscriber that asked for a subset.
///
/// A connected client is not filtered — it gets every broadcast, because the
/// client's own book needs them all. A ServerQuery connection registers for
/// categories with `servernotifyregister`, and only matching packets reach it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventCategory {
    /// A change on the server as a whole, including anything that happens in a
    /// channel: `event=server` is the superset of `event=channel`.
    Server,
    /// A change concerning one channel: created, edited, deleted, moved, or a
    /// client moving into it.
    Channel(u64),
    /// A change in any channel. `event=channel` without an `id` asks for this.
    Channels,
    /// A message sent to the whole server.
    TextServer,
    /// A message sent to one channel.
    TextChannel(u64),
    /// A direct message between two clients.
    TextPrivate,
}

/// One session's registration: where to send packets meant for it.
struct Peer {
    id: PeerId,
    sender: UnboundedSender<OutPacket>,
    /// `None` for a connected client (unfiltered); `Some` for a query
    /// connection, listing the categories it asked for. Empty means it asked
    /// for nothing yet, which is not the same as asking for everything.
    subscriptions: Option<Vec<EventCategory>>,
}

impl Peer {
    /// Whether this peer wants a notification about `category`.
    fn wants(&self, category: EventCategory) -> bool {
        let Some(subscriptions) = &self.subscriptions else {
            return true;
        };
        subscriptions.iter().any(|wanted| match (wanted, category) {
            // `event=server` covers every non-text change, including the ones
            // that name a channel.
            (EventCategory::Server, EventCategory::Server | EventCategory::Channel(_)) => true,
            // `event=channel id=N` is that channel only; without an id it is
            // every channel.
            (EventCategory::Channel(wanted), EventCategory::Channel(actual)) => *wanted == actual,
            (EventCategory::Channels, EventCategory::Channel(_)) => true,
            (EventCategory::TextServer, EventCategory::TextServer) => true,
            (EventCategory::TextChannel(wanted), EventCategory::TextChannel(actual)) => {
                *wanted == actual
            }
            (EventCategory::TextPrivate, EventCategory::TextPrivate) => true,
            _ => false,
        })
    }
}

/// The shared world and its subscribers.
///
/// The mutex covers state *and* the peer table, so a change and the packets it
/// produces are computed under one lock: no client can observe a half-applied
/// move, and no broadcast can be ordered before the change that caused it.
pub struct World {
    state: Mutex<(State, Vec<Peer>)>,
    /// Where the next query peer id comes from. Separate from client ids so a
    /// query can never be mistaken for a connection.
    next_query_peer: std::sync::atomic::AtomicU64,
}

impl World {
    /// A world with a fresh state, for tests and a first start.
    pub fn new() -> Arc<Self> {
        Self::from_stored(&Stored::fresh(9987))
    }

    /// A world built from persisted state.
    pub fn from_stored(stored: &Stored) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((State::from_stored(stored), Vec::new())),
            next_query_peer: std::sync::atomic::AtomicU64::new(1),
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
        self.with_peers(|peers| {
            peers.push(Peer {
                id: PeerId::Client(client_id),
                sender,
                subscriptions: None,
            })
        });
    }

    /// Registers a ServerQuery connection, which has no client id, and returns
    /// the handle used to drop it again.
    pub fn register_query(&self, sender: UnboundedSender<OutPacket>) -> PeerId {
        let id = self
            .next_query_peer
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.with_peers(|peers| {
            peers.push(Peer {
                id: PeerId::Query(id),
                sender,
                // A query connection hears nothing until it registers.
                subscriptions: Some(Vec::new()),
            })
        });
        PeerId::Query(id)
    }

    /// Replaces what a query peer is subscribed to.
    ///
    /// Returns `false` when the peer is gone, which is what a registration on a
    /// closed connection looks like.
    pub fn set_subscriptions(&self, peer: PeerId, events: Vec<EventCategory>) -> bool {
        self.with_peers(|peers| {
            let Some(found) = peers.iter_mut().find(|p| p.id == peer) else {
                return false;
            };
            found.subscriptions = Some(events);
            true
        })
    }

    /// Drops a peer without touching the client list.
    ///
    /// A query connection has no client to remove, and removing a client is
    /// `remove`'s job — this only stops broadcasts.
    pub fn unregister(&self, peer: PeerId) {
        self.with_peers(|peers| peers.retain(|p| p.id != peer));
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
                // A ServerQuery client is not a member of the voice session:
                // a stock server never announces one with
                // `notifycliententerview`, and a client's member list does not
                // show it until it asks for `clientlist`.
                .filter(|c| c.id != except && c.client_type != 1)
                .cloned()
                .collect()
        })
    }

    /// Registers a live ServerQuery session as a client of type 1.
    ///
    /// A stock server lists its query connection in `clientlist` and counts it
    /// in `virtualserver_clientsonline`; it occupies the default channel, so
    /// `channellist`'s `total_clients` includes it too. The row is temporary:
    /// it exists for the connection and is removed with it.
    pub fn add_query_client(&self, nickname: &str) -> (u16, i64) {
        self.with_state(|state| {
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            // The query account is a database client of a stock server, not a
            // fresh identity per connection: `serveradmin` keeps one row and
            // its database id across every query login.
            let database_id = if let Some(row) = state.database.get_mut("serveradmin") {
                row.nickname = nickname.into();
                row.base_nickname = row.nickname.clone();
                row.last_connected = now;
                row.total_connections = row.total_connections.saturating_add(1);
                row.database_id
            } else {
                let database_id = state.next_database_id;
                state.next_database_id += 1;
                state.database.insert(
                    "serveradmin".into(),
                    crate::store::StoredClient {
                        database_id,
                        uid: "serveradmin".into(),
                        nickname: nickname.into(),
                        base_nickname: nickname.into(),
                        description: String::new(),
                        icon_id: 0,
                        name_phonetic: String::new(),
                        server_groups: vec![2],
                        channel_group: crate::world::GUEST_CHANNEL_GROUP,
                        first_connected: now,
                        last_connected: now,
                        total_connections: 1,
                        permissions: Vec::new(),
                    },
                );
                database_id
            };
            // `add_client` always allocates a fresh id and row number; the row
            // number is replaced with the persistent query account's.
            let (id, _) = state.add_client(
                "serveradmin".into(),
                nickname.into(),
                "3.13.9 [Build: 1794240694]".into(),
                "Server".into(),
            );
            let channel = state.default_channel();
            if let Some(client) = state.clients.get_mut(&id) {
                client.database_id = database_id;
                client.client_type = 1;
                client.channel = channel;
                client.channel_group = crate::world::GUEST_CHANNEL_GROUP;
                client.server_groups = vec![2];
                client.connected_at = now;
                client.last_activity = now;
                client.needed_view_power = 100;
                client.talk_power = 0;
            }
            (id, database_id)
        })
    }

    /// Removes the live query client. The `serveradmin` database row stays,
    /// like a stock server's query account.
    pub fn remove_query_client(&self, client_id: u16) {
        self.with_state(|state| {
            if let Some(client) = state.clients.remove(&client_id) {
                accumulate_traffic(state, &client);
            }
        });
        self.with_peers(|peers| peers.retain(|p| p.id != PeerId::Client(client_id)));
    }

    /// The `notifyclientleftview` a clean leave sends, without removing the
    /// client.
    ///
    /// A stock client only clears its connection when it sees its own
    /// `clid` in a left view, so the departing session has to be told
    /// before its transport ends. The byte shape is the same one
    /// [`World::remove`] builds for the remaining clients.
    pub fn leave_view(&self, client_id: u16) -> Option<OutPacket> {
        self.with_state(|state| state.clients.get(&client_id).map(client_left_view))
    }

    /// Removes a session and returns the client that was connected on it.
    ///
    /// Removing the client from the list is what every other session sees as
    /// `notifyclientleftview`, so this also produces that packet.
    pub fn remove(&self, client_id: u16) -> Option<OutPacket> {
        let client = self.with_state(|state| {
            let client = state.clients.remove(&client_id)?;
            accumulate_traffic(state, &client);
            Some(client)
        })?;
        self.with_peers(|peers| peers.retain(|p| p.id != PeerId::Client(client_id)));
        Some(client_left_view(&client))
    }

    /// Sends `packet` to everyone except `except`.
    ///
    /// The packet is a server-wide change, which is what most broadcasts are;
    /// anything that concerns one channel or a text target uses
    /// [`World::broadcast_event`] so a query that registered for a narrower
    /// category does not receive it.
    pub fn broadcast(&self, except: Option<u16>, packet: &OutPacket) {
        self.broadcast_event(except, packet, EventCategory::Server);
    }

    /// Sends `packet` to everyone who asked for `category`.
    pub fn broadcast_event(
        &self,
        except: Option<u16>,
        packet: &OutPacket,
        category: EventCategory,
    ) {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (state, peers) = &*guard;
        let (name, args) = CommandParser::new(packet.content());
        let channel_field: &[u8] = match name {
            b"notifycliententerview" => b"ctid",
            b"notifyclientleftview" => b"cfid",
            b"notifyclientupdated" | b"notifyclientchannelgroupchanged" => b"clid",
            _ => b"",
        };
        let subject = args
            .filter_map(|item| match item {
                CommandItem::Argument(arg) if arg.name() == channel_field => {
                    arg.value().get_str().ok()?.parse::<u64>().ok()
                }
                _ => None,
            })
            .next();
        let member_channel = match name {
            b"notifyclientupdated" | b"notifyclientchannelgroupchanged" => subject
                .and_then(|id| u16::try_from(id).ok())
                .and_then(|id| state.clients.get(&id))
                .map(|member| member.channel),
            _ => subject,
        };
        for peer in peers {
            if let PeerId::Client(id) = peer.id {
                if Some(id) == except
                    || member_channel.is_some_and(|cid| {
                        state
                            .clients
                            .get(&id)
                            .is_some_and(|viewer| !viewer.sees_channel(cid))
                    })
                {
                    continue;
                }
            }
            if peer.wants(category) {
                let _ = peer.sender.send(packet.clone());
            }
        }
    }

    /// Other clients see a move, an arrival, a departure, or nothing,
    /// depending on which sides of the move their books contain.
    pub fn broadcast_member_move(
        &self,
        invoker: u16,
        member: u16,
        from: u64,
        to: u64,
        [moved, group_changed, entered, left]: [&OutPacket; 4],
    ) {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (state, peers) = &*guard;
        for peer in peers {
            let packet = match peer.id {
                PeerId::Client(id) if id == invoker || id == member => continue,
                PeerId::Client(id) => {
                    let viewer = state.clients.get(&id);
                    match (
                        viewer.is_none_or(|v| v.sees_channel(from)),
                        viewer.is_none_or(|v| v.sees_channel(to)),
                    ) {
                        (true, true) => {
                            let _ = peer.sender.send(moved.clone());
                            group_changed
                        }
                        (false, true) => entered,
                        (true, false) => left,
                        (false, false) => continue,
                    }
                }
                PeerId::Query(_) if peer.wants(EventCategory::Channel(to)) => moved,
                PeerId::Query(_) => continue,
            };
            let _ = peer.sender.send(packet.clone());
        }
    }

    /// Sends `packet` only to query subscribers that asked for `category`.
    ///
    /// A connected client is not a subscriber: it receives every change through
    /// [`World::broadcast`]. Sending a channel-scoped message through
    /// [`World::broadcast_event`] would reach clients in *other* channels too,
    /// because a client is unfiltered — so the chat paths use this instead.
    pub fn notify_queries(&self, packet: &OutPacket, category: EventCategory) {
        self.with_peers(|peers| {
            for peer in peers.iter() {
                if peer.subscriptions.is_none() || !peer.wants(category) {
                    continue;
                }
                let _ = peer.sender.send(packet.clone());
            }
        });
    }

    /// Tells a session to end.
    ///
    /// The session loop owns its `Connection`, so this cannot close it; it drops
    /// the peer from the broadcast table, and the session notices on its next
    /// send or when the socket reports the peer gone. The kick/ban packet has
    /// already been sent by then, which is what the client acts on.
    /// Records that a client was active now, for the idle check.
    pub fn touch(&self, client_id: u16) {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        self.with_state(|state| {
            if let Some(client) = state.clients.get_mut(&client_id) {
                client.last_activity = now;
            }
        });
    }

    /// Charges one antiflood point to a client and reports whether it is now
    /// over the command-block threshold.
    ///
    /// Points decay by `antiflood_points_tick_reduce` per elapsed second, so a
    /// burst trips the limit and a steady client does not. A threshold of 0
    /// (the disabled setting) always allows.
    pub fn antiflood_blocks(&self, client_id: u16) -> bool {
        self.with_state(|state| {
            let tick = i64::from(state.settings.antiflood_points_tick_reduce);
            let threshold = state.settings.antiflood_points_to_command_block;
            if threshold == 0 {
                return false;
            }
            let now_ms = time::OffsetDateTime::now_utc().unix_timestamp_nanos() as i64 / 1_000_000;
            let Some(client) = state.clients.get_mut(&client_id) else {
                return false;
            };
            if client.flood_last_ms != 0 && tick > 0 {
                let elapsed = ((now_ms - client.flood_last_ms).max(0) as f64) / 1000.0;
                client.flood_points -= elapsed * tick as f64;
                if client.flood_points < 0.0 {
                    client.flood_points = 0.0;
                }
            }
            client.flood_last_ms = now_ms;
            client.flood_points += 1.0;
            client.flood_points >= f64::from(threshold)
        })
    }

    /// The clients that have been idle longer than their own
    /// `i_client_max_idletime`, as `(id, nickname)`.
    ///
    /// `i_client_max_idletime` is per client (a group may grant a longer window,
    /// `-1` or `0` disables it), so the comparison is per client rather than
    /// against one server value.
    pub fn idle_clients(&self) -> Vec<(u16, String)> {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        self.with_state(|state| {
            state
                .clients
                .values()
                .filter(|c| c.client_type == 0)
                .filter_map(|c| {
                    let max = state.permission(
                        c.database_id,
                        c.channel,
                        crate::perm::known::i_client_max_idletime(),
                    );
                    if max > 0 && c.last_activity > 0 && now - c.last_activity >= i64::from(max) {
                        Some((c.id, c.nickname.clone()))
                    } else {
                        None
                    }
                })
                .collect()
        })
    }

    pub fn disconnect(&self, client_id: u16) {
        self.with_peers(|peers| peers.retain(|p| p.id != PeerId::Client(client_id)));
        self.with_state(|state| {
            state.clients.remove(&client_id);
        });
    }

    /// Sends `packet` to one session, if it is registered.
    pub fn send_to(&self, client_id: u16, packet: &OutPacket) {
        self.with_peers(|peers| {
            if let Some(peer) = peers.iter().find(|p| p.id == PeerId::Client(client_id)) {
                // A closed channel means the session ended between the lookup
                // and this send; `remove` will clean it up.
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

/// Adds this session's measured traffic to the client's database totals.
fn accumulate_traffic(state: &mut State, client: &Client) {
    let uploaded = client.connection.bytes_received_speech
        + client.connection.bytes_received_keepalive
        + client.connection.bytes_received_control;
    let downloaded = client.connection.bytes_sent_speech
        + client.connection.bytes_sent_keepalive
        + client.connection.bytes_sent_control;
    if uploaded == 0 && downloaded == 0 {
        return;
    }
    let traffic = state.client_traffic.entry(client.database_id).or_default();
    traffic.month_upload = traffic.month_upload.saturating_add(uploaded as i64);
    traffic.month_download = traffic.month_download.saturating_add(downloaded as i64);
    traffic.total_upload = traffic.total_upload.saturating_add(uploaded as i64);
    traffic.total_download = traffic.total_download.saturating_add(downloaded as i64);
}

/// `notifyclientleftview` for a client whose session ended./// `notifyclientleftview` for a client whose session ended.
///
/// The shape is the one a stock 3.13.9 sends for a clean disconnect:
/// `cfid` is the channel the client was in, `ctid` is 0, and there is no
/// `reasonid` (a kick or an idle timeout carries its own packet with one).
fn client_left_view(client: &Client) -> OutPacket {
    let mut cmd = command("notifyclientleftview");
    cmd.arg("cfid", client.channel);
    cmd.arg("ctid", 0);
    cmd.arg("clid", client.id);
    cmd.into_packet()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `channel_order` is the id of the previous sibling, not a sort key.
    /// The client renders the linked list, so a migrated database has to keep
    /// that chain even when the ids are not in numeric order.
    #[test]
    fn channels_follow_the_official_previous_sibling_chain() {
        fn channel(id: u64, parent: u64, order: u64) -> Channel {
            let mut channel = Channel::default_channel();
            channel.id = id;
            channel.name = format!("channel {id}");
            channel.parent = parent;
            channel.order = order;
            channel.is_default = false;
            channel
        }
        let channels: BTreeMap<u64, Channel> = [
            channel(1, 0, 53),
            channel(29, 0, 1),
            channel(30, 0, 29),
            channel(53, 0, 65),
            channel(55, 0, 60),
            channel(57, 0, 30),
            channel(58, 0, 59),
            channel(59, 0, 61),
            channel(60, 0, 57),
            channel(61, 0, 55),
            channel(65, 0, 0),
            channel(67, 0, 58),
        ]
        .into_iter()
        .map(|channel| (channel.id, channel))
        .collect();
        assert_eq!(
            State::ordered_channel_ids(&channels),
            vec![65, 53, 1, 29, 30, 57, 60, 55, 61, 59, 58, 67]
        );
    }

    #[test]
    fn a_new_world_has_one_default_channel() {
        let world = World::new();
        world.with_state(|state| {
            assert_eq!(state.channels.len(), 1);
            assert!(state.channels[&DEFAULT_CHANNEL].is_default);
            assert!(state.clients.is_empty());
        });
    }

    /// A clean leave matches a stock 3.13.9: `cfid` is the old channel, `ctid`
    /// is 0, and there is no `reasonid`. A kick or timeout sends its own packet
    /// with a reason instead.
    #[test]
    fn a_left_view_has_the_stock_shape() {
        let world = World::new();
        let (channel, id, packet) = world.with_state(|state| {
            let (id, _) = state.add_client(
                "AAAA".into(),
                "probe".into(),
                "3.6.3".into(),
                "Windows".into(),
            );
            let client = &state.clients[&id];
            (client.channel, client.id, client_left_view(client))
        });
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        assert_eq!(
            body,
            format!("notifyclientleftview cfid={channel} ctid=0 clid={id}")
        );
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

    /// Forced silence starts *above* the threshold, and a threshold of zero
    /// never silences.
    #[test]
    fn forced_silence_starts_above_the_threshold() {
        assert!(!forced_silence(100, 2), "a two-person channel was silenced");
        assert!(
            !forced_silence(100, 100),
            "a channel at the limit was silenced"
        );
        assert!(
            forced_silence(100, 101),
            "a channel over the limit was not silenced"
        );
        assert!(
            !forced_silence(0, 500),
            "zero must disable the check, not mute everyone"
        );
        assert!(
            !forced_silence(1, 1),
            "one client is not over a limit of one"
        );
    }

    /// A query peer hears only the categories it registered for.
    #[test]
    fn a_query_peer_hears_only_its_categories() {
        let world = World::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let peer = world.register_query(tx);

        // Registered for channel 1 only: a server-wide change is not for it.
        world.set_subscriptions(peer, vec![EventCategory::Channel(1)]);
        world.broadcast(None, &command("notifytest").into_packet());
        assert!(
            rx.try_recv().is_err(),
            "a channel subscriber received a server event"
        );

        // A change in another channel is not for it either.
        world.broadcast_event(
            None,
            &command("notifytest").into_packet(),
            EventCategory::Channel(2),
        );
        assert!(
            rx.try_recv().is_err(),
            "a subscriber to channel 1 received channel 2's event"
        );

        // Its own channel is.
        world.broadcast_event(
            None,
            &command("notifytest").into_packet(),
            EventCategory::Channel(1),
        );
        assert!(rx.try_recv().is_ok(), "its own channel was dropped");

        // A text subscription does not cover structural changes.
        world.set_subscriptions(peer, vec![EventCategory::TextServer]);
        world.broadcast_event(
            None,
            &command("notifytest").into_packet(),
            EventCategory::Channel(1),
        );
        assert!(
            rx.try_recv().is_err(),
            "a text subscriber received a channel event"
        );
        world.broadcast_event(
            None,
            &command("notifytest").into_packet(),
            EventCategory::TextServer,
        );
        assert!(rx.try_recv().is_ok(), "a server text was dropped");
    }

    /// `event=server` is the superset of `event=channel`.
    #[test]
    fn a_server_subscriber_hears_channel_events() {
        let world = World::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let peer = world.register_query(tx);
        world.set_subscriptions(peer, vec![EventCategory::Server]);

        world.broadcast_event(
            None,
            &command("notifytest").into_packet(),
            EventCategory::Channel(7),
        );
        assert!(rx.try_recv().is_ok(), "event=server missed a channel event");

        // But not a chat message: text categories are registered separately.
        world.broadcast_event(
            None,
            &command("notifytest").into_packet(),
            EventCategory::TextServer,
        );
        assert!(
            rx.try_recv().is_err(),
            "event=server received a text message"
        );
    }

    /// Unregistering stops the stream, and a connected client is never filtered.
    #[test]
    fn unregistering_stops_notifications_and_clients_are_unfiltered() {
        let world = World::new();
        let (query_tx, mut query_rx) = tokio::sync::mpsc::unbounded_channel();
        let (client_tx, mut client_rx) = tokio::sync::mpsc::unbounded_channel();
        let peer = world.register_query(query_tx);
        world.register(5, client_tx);
        world.set_subscriptions(peer, vec![EventCategory::TextPrivate]);

        // A client is a client: it hears everything, registration or not.
        world.broadcast_event(
            None,
            &command("notifytest").into_packet(),
            EventCategory::Server,
        );
        assert!(client_rx.try_recv().is_ok(), "a client was filtered");

        world.unregister(peer);
        world.broadcast_event(
            None,
            &command("notifytest").into_packet(),
            EventCategory::TextPrivate,
        );
        assert!(
            query_rx.try_recv().is_err(),
            "a dropped query still received"
        );
    }

    /// A channel text reaches the queries watching that channel, and no
    /// connected client in another channel.
    #[test]
    fn a_channel_text_is_not_broadcast_to_clients() {
        let world = World::new();
        let (query_tx, mut query_rx) = tokio::sync::mpsc::unbounded_channel();
        let (client_tx, mut client_rx) = tokio::sync::mpsc::unbounded_channel();
        let peer = world.register_query(query_tx);
        world.register(5, client_tx);
        world.set_subscriptions(peer, vec![EventCategory::TextChannel(1)]);

        world.notify_queries(
            &command("notifytextmessage").into_packet(),
            EventCategory::TextChannel(1),
        );
        assert!(
            query_rx.try_recv().is_ok(),
            "the query watching channel 1 missed it"
        );
        assert!(
            client_rx.try_recv().is_err(),
            "a client received a channel text it was not sent"
        );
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

#[cfg(test)]
mod idle_tests {
    use super::*;

    #[test]
    fn an_idle_client_is_reported_and_a_fresh_one_is_not() {
        let world = World::new();
        let (idle, fresh) = world.with_state(|state| {
            let (a, a_db) =
                state.add_client("a".into(), "idle".into(), String::new(), String::new());
            let (b, b_db) =
                state.add_client("b".into(), "fresh".into(), String::new(), String::new());
            // A database row per client, with a 60-second idle window.
            for (db, uid, nick) in [(a_db, "a", "idle"), (b_db, "b", "fresh")] {
                state.database.insert(
                    uid.into(),
                    crate::store::StoredClient {
                        database_id: db,
                        uid: uid.into(),
                        nickname: nick.into(),
                        base_nickname: nick.into(),
                        description: String::new(),
                        icon_id: 0,
                        name_phonetic: String::new(),
                        server_groups: vec![GUEST_SERVER_GROUP],
                        channel_group: GUEST_CHANNEL_GROUP,
                        first_connected: 0,
                        last_connected: 0,
                        total_connections: 1,
                        permissions: vec![(
                            crate::perm::known::i_client_max_idletime(),
                            60,
                            false,
                            false,
                        )],
                    },
                );
            }
            // `idle` last spoke two minutes ago; `fresh` just now.
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            state.clients.get_mut(&a).expect("a").last_activity = now - 120;
            state.clients.get_mut(&b).expect("b").last_activity = now;
            (a, b)
        });
        let reported = world.idle_clients();
        assert!(
            reported.iter().any(|(id, _)| *id == idle),
            "the idle client was not reported: {reported:?}"
        );
        assert!(
            !reported.iter().any(|(id, _)| *id == fresh),
            "the fresh client was reported as idle: {reported:?}"
        );
    }
}
