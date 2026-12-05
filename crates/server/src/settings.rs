//! The virtual server's own settings, as `serveredit` changes them.
//!
//! A TeamSpeak server has about forty settings beyond its name: the host
//! message, the banner, the flood limits, the default groups. `serveredit`
//! accepts all of them and `serverinfo` reports all of them. Keeping only four
//! — name, welcome message, limit, password — means a shell that sets the host
//! message gets `ok` and then sees the old value forever, which is worse than
//! refusing it.
//!
//! This type is the whole set. It is plain data with stock defaults, so a state
//! file written before a setting existed still loads: every field is
//! `#[serde(default)]` and the default is what a fresh server has.

use serde::{Deserialize, Serialize};

/// Every editable setting of one virtual server.
///
/// The name, welcome message, client limit and password are not here: they live
/// on [`crate::world::State`] beside the clients and channels they describe, and
/// predate this type. These are the rest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSettings {
    // ---- The host message and banner ----
    /// A message the client shows on connect; `hostmessage_mode` decides how.
    #[serde(default)]
    pub hostmessage: String,
    /// 0 none, 1 log, 2 modal, 3 modal and quit.
    #[serde(default)]
    pub hostmessage_mode: u32,
    #[serde(default)]
    pub hostbanner_url: String,
    #[serde(default)]
    pub hostbanner_gfx_url: String,
    /// Seconds between banner animations; 0 means no animation.
    #[serde(default)]
    pub hostbanner_gfx_interval: u32,
    /// 0 no adjust, 1 adjust ignoring aspect, 2 adjust keeping aspect.
    #[serde(default)]
    pub hostbanner_mode: u32,
    #[serde(default)]
    pub hostbutton_tooltip: String,
    #[serde(default)]
    pub hostbutton_url: String,
    #[serde(default)]
    pub hostbutton_gfx_url: String,
    /// CRC32 of the server icon, or 0 for none.
    #[serde(default)]
    pub icon_id: i64,
    /// Slots kept free for clients holding `b_client_use_reserved_slot`.
    #[serde(default)]
    pub reserved_slots: u32,
    #[serde(default)]
    pub nickname: String,
    #[serde(default)]
    pub name_phonetic: String,

    // ---- Bandwidth and quotas ----
    #[serde(default)]
    pub max_download_bandwidth_total: u64,
    #[serde(default)]
    pub max_upload_bandwidth_total: u64,
    #[serde(default)]
    pub download_quota: u64,
    #[serde(default)]
    pub upload_quota: u64,

    // ---- Flood protection ----
    #[serde(default = "default_tick_reduce")]
    pub antiflood_points_tick_reduce: u32,
    #[serde(default = "default_command_block")]
    pub antiflood_points_to_command_block: u32,
    #[serde(default = "default_ip_block")]
    pub antiflood_points_to_ip_block: u32,

    // ---- Voice ----
    /// 0 per channel, 1 forced off, 2 forced on.
    #[serde(default)]
    pub codec_encryption_mode: u32,

    // ---- Who may join, and as whom ----
    /// The identity security level a client needs to connect.
    #[serde(default)]
    pub needed_identity_security_level: u32,
    /// The server group a new client joins.
    #[serde(default = "default_server_group")]
    pub default_server_group: u64,
    /// The channel group a new client gets.
    #[serde(default = "default_channel_group")]
    pub default_channel_group: u64,
    /// The channel group a client gets when it creates a channel.
    #[serde(default = "default_channel_admin_group")]
    pub default_channel_admin_group: u64,

    // ---- Complaints ----
    #[serde(default = "default_complain_autoban_count")]
    pub complain_autoban_count: u32,
    #[serde(default = "default_complain_autoban_time")]
    pub complain_autoban_time: u32,
    #[serde(default = "default_complain_remove_time")]
    pub complain_remove_time: u32,

    // ---- Misc ----
    #[serde(default = "default_forced_silence")]
    pub min_clients_in_channel_before_forced_silence: u32,
    /// The gain applied to everyone but the priority speaker, in dB.
    #[serde(default = "default_dimm")]
    pub priority_speaker_dimm_modificator: f32,
    #[serde(default)]
    pub channel_temp_delete_delay_default: u32,
    #[serde(default)]
    pub weblist_enabled: bool,
    /// Whether the server should be started automatically when the instance
    /// starts. Stored and reported; this server always starts its one server,
    /// so the value is a record of intent, not a switch it acts on.
    #[serde(default)]
    pub autostart: bool,
    /// The minimum client build a client must announce, as the number the real
    /// server reports. `0` means no minimum.
    #[serde(default)]
    pub min_client_version: u64,
    /// The machine id this server reports, changed with
    /// `b_virtualserver_change_machine_id`. Empty by default.
    #[serde(default)]
    pub machine_id: String,
    /// An opaque integrations string this server stores and reports. A stock
    /// 3.13.9 has no server-level integrations field, so this is additive; it is
    /// gated on `b_virtualserver_modify_integrations` so the right is real.
    #[serde(default)]
    pub integrations: String,
    /// The template id this server reports, gated on
    /// `b_virtualserver_change_template`. Additive for the same reason: the
    /// stock server assigns templates through the *instance*, not per server.
    #[serde(default)]
    pub template_id: u64,
    /// The voice UDP port this virtual server advertises. `0` means "the port
    /// the process is actually bound to", which is the normal case; setting it
    /// records a different value to report. Moving the live listener is a
    /// separate operation this single-socket server does not perform.
    #[serde(default)]
    pub voice_port: u16,

    // ---- What is logged ----
    #[serde(default)]
    pub log_client: bool,
    #[serde(default)]
    pub log_query: bool,
    #[serde(default)]
    pub log_channel: bool,
    #[serde(default)]
    pub log_permissions: bool,
    #[serde(default)]
    pub log_server: bool,
    #[serde(default)]
    pub log_filetransfer: bool,
}

fn default_tick_reduce() -> u32 {
    5
}
fn default_command_block() -> u32 {
    150
}
fn default_ip_block() -> u32 {
    250
}
fn default_server_group() -> u64 {
    crate::world::GUEST_SERVER_GROUP
}
fn default_channel_group() -> u64 {
    crate::world::GUEST_CHANNEL_GROUP
}
fn default_channel_admin_group() -> u64 {
    199
}
fn default_complain_autoban_count() -> u32 {
    5
}
fn default_complain_autoban_time() -> u32 {
    1200
}
fn default_complain_remove_time() -> u32 {
    3600
}
fn default_forced_silence() -> u32 {
    100
}
fn default_dimm() -> f32 {
    -18.0
}

impl Default for ServerSettings {
    fn default() -> Self {
        // Round-trip through the defaults so there is one list of them, not two
        // that can drift.
        serde_json::from_str("{}").expect("an empty object fills every default")
    }
}

impl ServerSettings {
    /// The defaults a fresh server has, matching what `serverinfo` used to
    /// hardcode.
    pub fn stock() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_match_a_stock_server() {
        let settings = ServerSettings::default();
        assert_eq!(settings.default_server_group, 213);
        assert_eq!(settings.default_channel_group, 202);
        assert_eq!(settings.antiflood_points_to_command_block, 150);
        assert_eq!(settings.complain_autoban_count, 5);
        assert!((settings.priority_speaker_dimm_modificator + 18.0).abs() < f32::EPSILON);
    }

    /// A file written before a setting existed still loads: the missing field
    /// takes its default instead of failing the whole load.
    #[test]
    fn an_old_file_takes_the_defaults() {
        let settings: ServerSettings =
            serde_json::from_str(r#"{"hostmessage":"rules"}"#).expect("loads");
        assert_eq!(settings.hostmessage, "rules");
        assert_eq!(settings.default_server_group, 213);
        assert_eq!(settings.antiflood_points_tick_reduce, 5);
    }
}
