//! The live members of a server, in a form another process can pick up.
//!
//! The world's stored state — the channels, the groups, the database rows —
//! comes back from the database or from the stored form. The *live* members
//! do not: they are the clients that are connected right now, with the
//! channel they are in, the flags they set and the permissions they hold.
//!
//! Without them the new process would know the accounts but not the
//! sessions: the permission check would refuse every command, because it
//! looks the client up in the live table.
//!
//! The live table is small — one row per connected client — so it travels
//! with the rest of the handover.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// One connected client, as it travels to the new process.
///
/// This carries the fields that only exist while a client is connected: the
/// channel it is in, the mute flags, the talk power. The rest — the uid, the
/// nickname, the groups — comes back with the stored state.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LiveClient {
    /// The session id, the `clid` the protocol calls it.
    pub id: u16,
    /// The database row this client belongs to.
    pub database_id: i64,
    /// The client's long-term key, as a base64 uid.
    pub uid: String,
    /// The name the server last assigned.
    pub nickname: String,
    /// The hardware id, used to replace a stale same-machine session.
    pub hwid: String,
    /// The channel the client is in.
    pub channel: u64,
    // Older handovers do not contain these fields.
    #[serde(default)]
    pub subscribed_channels: Option<BTreeSet<u64>>,
    #[serde(default)]
    pub retained_implicit_channels: BTreeSet<u64>,
    /// The client's type: `0` for a voice client, `1` for a query session.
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
    pub is_sticky: bool,
    pub is_talker: bool,
    pub talk_request: bool,
    pub talk_request_message: String,
    pub talk_power: i32,
    pub needed_view_power: i32,
    pub channel_group: u64,
    pub server_groups: Vec<u64>,
    pub description: String,
    pub meta_data: String,
    pub country: String,
    pub badges: String,
    pub signed_badges: String,
    pub myteamspeak_id: String,
    pub myteamspeak_avatar: String,
    pub integrations: String,
    pub active_integrations_info: String,
    pub version: String,
    pub platform: String,
    pub icon_id: i64,
    pub name_phonetic: String,
    pub unread_messages: usize,
    /// The peer's address, as a ban records it.
    pub ip: String,
    /// The peer's UDP source port.
    pub port: u16,
}

impl LiveClient {
    /// Takes the live state of a client.
    pub fn from_client(client: &crate::world::Client) -> LiveClient {
        LiveClient {
            id: client.id,
            database_id: client.database_id,
            uid: client.uid.clone(),
            nickname: client.nickname.clone(),
            hwid: client.hwid.clone(),
            channel: client.channel,
            subscribed_channels: client.subscribed_channels.clone(),
            retained_implicit_channels: client.retained_implicit_channels.clone(),
            client_type: client.client_type,
            input_muted: client.input_muted,
            output_muted: client.output_muted,
            output_only_muted: client.output_only_muted,
            input_hardware: client.input_hardware,
            output_hardware: client.output_hardware,
            is_recording: client.is_recording,
            is_away: client.is_away,
            away_message: client.away_message.clone(),
            is_priority_speaker: client.is_priority_speaker,
            is_channel_commander: client.is_channel_commander,
            is_sticky: client.is_sticky,
            is_talker: client.is_talker,
            talk_request: client.talk_request,
            talk_request_message: client.talk_request_message.clone(),
            talk_power: client.talk_power,
            needed_view_power: client.needed_view_power,
            channel_group: client.channel_group,
            server_groups: client.server_groups.clone(),
            description: client.description.clone(),
            meta_data: client.meta_data.clone(),
            country: client.country.clone(),
            badges: client.badges.clone(),
            signed_badges: client.signed_badges.clone(),
            myteamspeak_id: client.myteamspeak_id.clone(),
            myteamspeak_avatar: client.myteamspeak_avatar.clone(),
            integrations: client.integrations.clone(),
            active_integrations_info: client.active_integrations_info.clone(),
            version: client.version.clone(),
            platform: client.platform.clone(),
            icon_id: client.icon_id,
            name_phonetic: client.name_phonetic.clone(),
            unread_messages: client.unread_messages,
            ip: client.ip.clone(),
            port: client.port,
        }
    }

    /// Puts the live state back into a client.
    pub fn apply(&self, client: &mut crate::world::Client) {
        client.database_id = self.database_id;
        client.uid = self.uid.clone();
        client.nickname = self.nickname.clone();
        client.hwid = self.hwid.clone();
        client.channel = self.channel;
        client
            .subscribed_channels
            .clone_from(&self.subscribed_channels);
        client
            .retained_implicit_channels
            .clone_from(&self.retained_implicit_channels);
        client.client_type = self.client_type;
        client.input_muted = self.input_muted;
        client.output_muted = self.output_muted;
        client.output_only_muted = self.output_only_muted;
        client.input_hardware = self.input_hardware;
        client.output_hardware = self.output_hardware;
        client.is_recording = self.is_recording;
        client.is_away = self.is_away;
        client.away_message = self.away_message.clone();
        client.is_priority_speaker = self.is_priority_speaker;
        client.is_channel_commander = self.is_channel_commander;
        client.is_sticky = self.is_sticky;
        client.is_talker = self.is_talker;
        client.talk_request = self.talk_request;
        client.talk_request_message = self.talk_request_message.clone();
        client.talk_power = self.talk_power;
        client.needed_view_power = self.needed_view_power;
        client.channel_group = self.channel_group;
        client.server_groups = self.server_groups.clone();
        client.description = self.description.clone();
        client.meta_data = self.meta_data.clone();
        client.country = self.country.clone();
        client.badges = self.badges.clone();
        client.signed_badges = self.signed_badges.clone();
        client.myteamspeak_id = self.myteamspeak_id.clone();
        client.myteamspeak_avatar = self.myteamspeak_avatar.clone();
        client.integrations = self.integrations.clone();
        client.active_integrations_info = self.active_integrations_info.clone();
        client.version = self.version.clone();
        client.platform = self.platform.clone();
        client.icon_id = self.icon_id;
        client.name_phonetic = self.name_phonetic.clone();
        client.unread_messages = self.unread_messages;
        client.ip = self.ip.clone();
        client.port = self.port;
    }
}
