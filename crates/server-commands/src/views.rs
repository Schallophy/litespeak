//! Packet builders shared by the dispatcher and the session.

use super::*;

pub(super) fn bool_int(value: bool) -> &'static str {
    if value { "1" } else { "0" }
}

pub(super) fn push_group_list(
    name: Option<&str>,
    id_field: &str,
    groups: &[Group],
    out: &mut Vec<OutPacket>,
) {
    // A ServerQuery reply is nameless; a client notification keeps the name.
    let mut cmd = match name {
        Some(name) => new_command(name),
        None => nameless(),
    };
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            cmd.start_new_part();
        }
        // The three "needed power" columns are resolved from the group's own
        // grants, not a constant. A stock Guest needs 0 to add or remove a
        // member while Server Admin needs 75; reporting 50 for both (as this did)
        // was a number nothing in the group actually held.
        let needed =
            |permid: u32| -> i32 { group.permissions.get(&permid).map(|g| g.value).unwrap_or(0) };
        cmd.arg(id_field, group.id);
        cmd.arg("name", &group.name);
        cmd.arg("type", group.kind);
        // `iconid` is the group's `i_icon_id` grant — measured on a 3.13.9:
        // setting `i_icon_id=42` on a group makes its listed `iconid` 42. The
        // stored `icon_id` is the fallback for a group that has no grant, which
        // is how the default channel groups keep their stock icons.
        let iconid = group
            .permissions
            .get(&crate::perm::known::i_icon_id())
            .map(|grant| i64::from(grant.value))
            .unwrap_or(group.icon_id);
        cmd.arg("iconid", iconid);
        // `savedb` is the group's own `b_group_is_permanent` grant, measured
        // against a 3.13.9: the stock Server Admin and Guest report `savedb=0`
        // because neither holds the grant, Normal reports `1` because it does,
        // and a `servergroupadd`-created group reports `1` because creation sets
        // it. Absence reads as 0, matching those stock groups.
        let savedb = if group
            .permissions
            .get(&crate::perm::known::b_group_is_permanent())
            .map(|grant| grant.value >= 1)
            .unwrap_or(false)
        {
            1
        } else {
            0
        };
        cmd.arg("savedb", savedb);
        // `sortid` and `namemode` are the group's own `i_group_sort_id` and
        // `i_group_show_name_in_tree` grants. A real 3.13.9 surfaces them here:
        // setting `i_group_sort_id=42` on a group makes its `sortid` 42 and
        // `i_group_show_name_in_tree=2` makes its `namemode` 2. The permissions
        // are not read anywhere else — the value is the grant.
        cmd.arg("sortid", needed(crate::perm::known::i_group_sort_id()));
        cmd.arg(
            "namemode",
            needed(crate::perm::known::i_group_show_name_in_tree()),
        );
        cmd.arg(
            "n_modifyp",
            needed(crate::perm::known::i_group_needed_modify_power()),
        );
        cmd.arg(
            "n_member_addp",
            needed(crate::perm::known::i_group_needed_member_add_power()),
        );
        cmd.arg(
            "n_member_removep",
            needed(crate::perm::known::i_group_needed_member_remove_power()),
        );
    }
    out.push(cmd.into_packet());
}

/// The optional columns a ServerQuery `clientlist` asks for.
pub(super) struct ClientListOptions {
    uid: bool,
    away: bool,
    voice: bool,
    times: bool,
    groups: bool,
    info: bool,
    icon: bool,
    country: bool,
    ip: bool,
}

impl ClientListOptions {
    pub(super) fn from_command(command: &Command) -> Self {
        let has = |name: &str| {
            command.flag(name).is_some() || command.flag(&format!("-{name}")).is_some()
        };
        Self {
            uid: has("uid"),
            away: has("away"),
            voice: has("voice"),
            times: has("times"),
            groups: has("groups"),
            info: has("info"),
            icon: has("icon"),
            country: has("country"),
            ip: has("ip"),
        }
    }
}

/// One row of a ServerQuery `clientlist`.
///
/// A stock query reply is nameless and only carries the columns its switches
/// asked for. The order is the one a 3.13.9 writes, not the switch order.
pub(super) fn write_client_list_query_part(
    cmd: &mut OutCommand,
    client: &Client,
    options: &ClientListOptions,
) {
    cmd.arg("clid", client.id);
    cmd.arg("cid", client.channel);
    cmd.arg("client_database_id", client.database_id);
    cmd.arg("client_nickname", &client.nickname);
    cmd.arg("client_type", client.client_type);
    if options.away {
        cmd.arg("client_away", bool_int(client.is_away));
        cmd.arg("client_away_message", &client.away_message);
    }
    if options.voice {
        cmd.arg("client_flag_talking", bool_int(client.is_talker));
        cmd.arg("client_input_muted", bool_int(client.input_muted));
        cmd.arg("client_output_muted", bool_int(client.output_muted));
        cmd.arg("client_input_hardware", bool_int(client.input_hardware));
        cmd.arg("client_output_hardware", bool_int(client.output_hardware));
        cmd.arg("client_talk_power", client.talk_power);
        cmd.arg("client_is_talker", bool_int(client.is_talker));
        cmd.arg(
            "client_is_priority_speaker",
            bool_int(client.is_priority_speaker),
        );
        cmd.arg("client_is_recording", bool_int(client.is_recording));
        cmd.arg(
            "client_is_channel_commander",
            bool_int(client.is_channel_commander),
        );
    }
    if options.uid {
        cmd.arg("client_unique_identifier", &client.uid);
    }
    if options.groups {
        cmd.arg("client_servergroups", join_ids(&client.server_groups));
        cmd.arg("client_channel_group_id", client.channel_group);
        cmd.arg("client_channel_group_inherited_channel_id", client.channel);
    }
    if options.info {
        cmd.arg("client_version", &client.version);
        cmd.arg("client_platform", &client.platform);
    }
    if options.times {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        cmd.arg(
            "client_idle_time",
            client_idle_ms(client.last_activity, now),
        );
        cmd.arg("client_created", client.connected_at);
        cmd.arg("client_lastconnected", client.connected_at);
    }
    if options.icon {
        cmd.arg("client_icon_id", client.icon_id);
    }
    if options.country {
        cmd.arg("client_country", &client.country);
    }
    if options.ip {
        cmd.arg("connection_client_ip", &client.ip);
    }
}

/// One row of `clientdbinfo` / `clientdbfind`.
///
/// A query reply uses the stock order (`client_lastip` last); a client
/// notification follows the declaration's order (last IP first).
pub(super) fn write_client_db_info_part(
    cmd: &mut OutCommand,
    row: &crate::store::StoredClient,
    query: bool,
    traffic: Option<&crate::store::StoredTraffic>,
    avatars: &crate::files::AvatarFiles,
    myts_id: &str,
) {
    let traffic = traffic.cloned().unwrap_or_default();
    // The official field is the avatar's file name, not a hash of the uid; an
    // identity that does not decode (the query login, a malformed uid) keeps it
    // empty. `client_flag_avatar` is the file's MD5, also empty without a
    // non-empty avatar.
    let avatar_name = crate::files::encode_uid(&row.uid).unwrap_or_default();
    let avatar_hash = avatars.hash(&row.uid);
    if query {
        cmd.arg("client_unique_identifier", &row.uid);
        cmd.arg("client_nickname", &row.nickname);
        cmd.arg("client_database_id", row.database_id);
        cmd.arg("client_created", row.first_connected);
        cmd.arg("client_lastconnected", row.last_connected);
        cmd.arg("client_totalconnections", row.total_connections);
        cmd.arg("client_flag_avatar", &avatar_hash);
        cmd.arg("client_description", &row.description);
        cmd.arg("client_month_bytes_uploaded", traffic.month_upload);
        cmd.arg("client_month_bytes_downloaded", traffic.month_download);
        cmd.arg("client_total_bytes_uploaded", traffic.total_upload);
        cmd.arg("client_total_bytes_downloaded", traffic.total_download);
        // The TS6 `ClientDatabaseInfo` carries the account id; the classic
        // avatar name follows it, as in the live query order.
        cmd.arg("client_myteamspeak_id", myts_id);
        cmd.arg("client_base64HashClientUID", &avatar_name);
        cmd.arg("client_lastip", "");
    } else {
        cmd.arg("client_lastip", "");
        cmd.arg("client_unique_identifier", &row.uid);
        cmd.arg("client_database_id", row.database_id);
        cmd.arg("client_nickname", &row.nickname);
        cmd.arg("client_flag_avatar", &avatar_hash);
        cmd.arg("client_description", &row.description);
        cmd.arg("client_created", row.first_connected);
        cmd.arg("client_lastconnected", row.last_connected);
        cmd.arg("client_totalconnections", row.total_connections);
        cmd.arg("client_month_bytes_uploaded", traffic.month_upload);
        cmd.arg("client_month_bytes_downloaded", traffic.month_download);
        cmd.arg("client_total_bytes_uploaded", traffic.total_upload);
        cmd.arg("client_total_bytes_downloaded", traffic.total_download);
        cmd.arg("client_base64HashClientUID", &avatar_name);
    }
}

/// One row of `clientlist`.
pub(super) fn write_client_list_part(cmd: &mut OutCommand, client: &Client) {
    cmd.arg("clid", client.id);
    cmd.arg("cid", client.channel);
    cmd.arg("client_database_id", client.database_id);
    cmd.arg("client_nickname", &client.nickname);
    cmd.arg("client_type", client.client_type);
    cmd.arg("client_unique_identifier", &client.uid);
    cmd.arg("client_away", bool_int(client.is_away));
    cmd.arg("client_away_message", &client.away_message);
    cmd.arg("client_flag_talking", bool_int(client.is_talker));
    cmd.arg("client_input_muted", bool_int(client.input_muted));
    cmd.arg("client_output_muted", bool_int(client.output_muted));
    cmd.arg("client_input_hardware", bool_int(client.input_hardware));
    cmd.arg("client_output_hardware", bool_int(client.output_hardware));
    cmd.arg("client_talk_power", client.talk_power);
    cmd.arg("client_is_talker", bool_int(client.is_talker));
    cmd.arg(
        "client_is_priority_speaker",
        bool_int(client.is_priority_speaker),
    );
    cmd.arg("client_is_recording", bool_int(client.is_recording));
    cmd.arg(
        "client_is_channel_commander",
        bool_int(client.is_channel_commander),
    );
    cmd.arg("client_is_sticky", bool_int(client.is_sticky));
    cmd.arg("client_created", client.connected_at);
    cmd.arg("client_lastconnected", client.connected_at);
    cmd.arg("client_servergroups", join_ids(&client.server_groups));
    cmd.arg("client_channel_group_id", client.channel_group);
    cmd.arg("client_channel_group_inherited_channel_id", 0);
    cmd.arg("client_version", &client.version);
    cmd.arg("client_platform", &client.platform);
    cmd.arg("client_country", &client.country);
    cmd.arg("client_badges", &client.badges);
    cmd.arg("client_signed_badges", &client.signed_badges);
}

/// The optional columns a ServerQuery `channellist` asks for.
pub(super) struct ChannelListOptions {
    topic: bool,
    flags: bool,
    voice: bool,
    icon: bool,
    limits: bool,
    seconds_empty: bool,
}

impl ChannelListOptions {
    pub(super) fn from_command(command: &Command) -> Self {
        let has = |name: &str| {
            command.flag(name).is_some() || command.flag(&format!("-{name}")).is_some()
        };
        Self {
            topic: has("topic"),
            flags: has("flags"),
            voice: has("voice"),
            icon: has("icon"),
            limits: has("limits"),
            seconds_empty: has("secondsempty"),
        }
    }
}

/// Clients in `channel` and every descendant, for `total_clients_family`.
pub(super) fn channel_family_clients(
    channel: u64,
    channels: &[Channel],
    counts: &BTreeMap<u64, u32>,
) -> u32 {
    channels
        .iter()
        .filter(|candidate| {
            let mut current = candidate.id;
            for _ in 0..64 {
                if current == channel {
                    return true;
                }
                if current == 0 {
                    return false;
                }
                let Some(parent) = channels.iter().find(|c| c.id == current).map(|c| c.parent)
                else {
                    return false;
                };
                current = parent;
            }
            false
        })
        .map(|candidate| counts.get(&candidate.id).copied().unwrap_or(0))
        .sum()
}

/// One row of a ServerQuery `channellist`.
///
/// A stock query reply is nameless and only carries the columns its switches
/// asked for; a desktop-client reply is named and always carries the whole set.
pub(super) fn write_channel_list_query_part(
    cmd: &mut OutCommand,
    channel: &Channel,
    clients: u32,
    family: u32,
    seconds_empty: i64,
    options: &ChannelListOptions,
) {
    cmd.arg("cid", channel.id);
    cmd.arg("pid", channel.parent);
    cmd.arg("channel_order", channel.order);
    cmd.arg("channel_name", &channel.name);
    if options.topic {
        cmd.arg("channel_topic", &channel.topic);
    }
    if options.flags {
        cmd.arg("channel_flag_default", bool_int(channel.is_default));
        cmd.arg("channel_flag_password", bool_int(channel.has_password));
        cmd.arg("channel_flag_permanent", bool_int(channel.is_permanent));
        cmd.arg("channel_flag_semi_permanent", bool_int(channel.is_semi));
    }
    if options.voice {
        cmd.arg("channel_codec", channel.codec);
        cmd.arg("channel_codec_quality", channel.codec_quality);
        cmd.arg("channel_needed_talk_power", channel.needed_talk_power);
    }
    if options.icon {
        cmd.arg("channel_icon_id", 0);
    }
    if options.seconds_empty {
        cmd.arg("seconds_empty", seconds_empty);
    }
    if options.limits {
        cmd.arg("total_clients_family", family);
        cmd.arg("channel_maxclients", channel.max_clients);
        cmd.arg("channel_maxfamilyclients", channel.max_family_clients);
    }
    cmd.arg("total_clients", clients);
    cmd.arg("channel_needed_subscribe_power", 0);
}

/// One row of `channellist`.
pub fn write_channel_list_part(
    cmd: &mut OutCommand,
    channel: &Channel,
    clients: u32,
    encryption_mode: u32,
) {
    // Field set and order copied from a live 3.13.9 `channellist` row. The
    // stock client validates the row while parsing; extra or reordered fields
    // made it abort with `invalid channelID`.
    cmd.arg("cid", channel.id);
    cmd.arg("cpid", channel.parent);
    cmd.arg("channel_name", &channel.name);
    cmd.arg("channel_topic", &channel.topic);
    cmd.arg("channel_codec", channel.codec);
    cmd.arg("channel_codec_quality", channel.codec_quality);
    cmd.arg("channel_maxclients", channel.max_clients);
    cmd.arg("channel_maxfamilyclients", channel.max_family_clients);
    cmd.arg("channel_order", channel.order);
    cmd.arg("channel_flag_permanent", bool_int(channel.is_permanent));
    cmd.arg("channel_flag_semi_permanent", bool_int(channel.is_semi));
    cmd.arg("channel_flag_default", bool_int(channel.is_default));
    cmd.arg("channel_flag_password", bool_int(channel.has_password));
    cmd.arg("channel_codec_latency_factor", 1);
    cmd.arg(
        "channel_codec_is_unencrypted",
        bool_int(crate::world::channel_is_unencrypted(
            channel,
            encryption_mode,
        )),
    );
    cmd.arg("channel_delete_delay", channel.delete_delay);
    // The official identifier, when the channel came from an official
    // database. The desktop client keys its channel tree by this id; a made-up
    // one makes the client order the tree by its own rules.
    cmd.arg(
        "channel_unique_identifier",
        if channel.unique_identifier.is_empty() {
            crate::snapshot::channel_uuid(channel.id)
        } else {
            channel.unique_identifier.clone()
        },
    );
    cmd.arg(
        "channel_flag_maxclients_unlimited",
        bool_int(channel.max_clients < 0),
    );
    cmd.arg(
        "channel_flag_maxfamilyclients_unlimited",
        bool_int(channel.max_family_clients < 0),
    );
    cmd.arg("channel_flag_maxfamilyclients_inherited", 0);
    cmd.arg("channel_needed_talk_power", channel.needed_talk_power);
    cmd.arg("channel_forced_silence", bool_int(channel.forced_silence));
    cmd.arg("channel_name_phonetic", &channel.name_phonetic);
    cmd.arg("channel_icon_id", 0);
    cmd.arg("channel_banner_gfx_url", "");
    cmd.arg("channel_banner_mode", 0);
    let _ = clients;
}

/// One row of `channelinfo`.
pub(super) fn write_channel_info_part(
    cmd: &mut OutCommand,
    channel: &Channel,
    encryption_mode: u32,
    filepath: &str,
    seconds_empty: i64,
) {
    cmd.arg("pid", channel.parent);
    cmd.arg("channel_name", &channel.name);
    cmd.arg("channel_topic", &channel.topic);
    cmd.arg("channel_description", &channel.description);
    // A real server sends the password to a client that may edit the channel;
    // sending it empty would make the shell show "no password" and then clear it
    // on the next save. Only reachable behind the edit permission.
    cmd.arg("channel_password", &channel.password);
    cmd.arg("channel_codec", channel.codec);
    cmd.arg("channel_codec_quality", channel.codec_quality);
    cmd.arg("channel_maxclients", channel.max_clients);
    cmd.arg("channel_maxfamilyclients", channel.max_family_clients);
    cmd.arg("channel_order", channel.order);
    cmd.arg("channel_flag_permanent", bool_int(channel.is_permanent));
    cmd.arg("channel_flag_semi_permanent", bool_int(channel.is_semi));
    cmd.arg("channel_flag_default", bool_int(channel.is_default));
    cmd.arg("channel_flag_password", bool_int(channel.has_password));
    cmd.arg("channel_codec_latency_factor", 1);
    // `virtualserver_codec_encryption_mode`: 0 per channel (this server does not
    // encrypt, so the channel is unencrypted), 1 forced off, 2 forced on.
    cmd.arg(
        "channel_codec_is_unencrypted",
        bool_int(crate::world::channel_is_unencrypted(
            channel,
            encryption_mode,
        )),
    );
    cmd.arg("channel_security_salt", "");
    cmd.arg("channel_delete_delay", channel.delete_delay);
    // The official identifier, when the channel came from an official
    // database. The desktop client keys its channel tree by this id; a made-up
    // one makes the client order the tree by its own rules.
    cmd.arg(
        "channel_unique_identifier",
        if channel.unique_identifier.is_empty() {
            crate::snapshot::channel_uuid(channel.id)
        } else {
            channel.unique_identifier.clone()
        },
    );
    cmd.arg(
        "channel_flag_maxclients_unlimited",
        bool_int(channel.max_clients < 0),
    );
    cmd.arg(
        "channel_flag_maxfamilyclients_unlimited",
        bool_int(channel.max_family_clients < 0),
    );
    cmd.arg("channel_flag_maxfamilyclients_inherited", 0);
    cmd.arg("channel_filepath", filepath);
    cmd.arg("channel_needed_talk_power", channel.needed_talk_power);
    cmd.arg("channel_forced_silence", bool_int(channel.forced_silence));
    cmd.arg("channel_name_phonetic", &channel.name_phonetic);
    cmd.arg("channel_icon_id", 0);
    cmd.arg("channel_banner_gfx_url", "");
    cmd.arg("channel_banner_mode", 0);
    cmd.arg("seconds_empty", seconds_empty);
}

/// One row of `clientinfo`.
/// The Grant-Power name for a permission.
///
/// Every permission has an `i_needed_modify_power_<name>` in the real table, but
/// that family is not in the vendored `Permissions.csv` (which is what the
/// `permid` mapping is built from), so it cannot be resolved as a `permid`. The
/// name is enough: `grant_power` looks it up in the same per-name store.
pub(super) fn grant_power_name(name: &str) -> String {
    format!("i_needed_modify_power_{name}")
}

/// One row of a ServerQuery `clientinfo`.
///
/// A stock query reply is nameless and in the query order, which starts with
/// `cid` and puts the connection counters at the end. The desktop client's
/// `ClientInfo` declaration uses a different order (the one
/// [`write_client_info_part`] writes), so the two shapes stay separate.
pub(super) fn write_client_info_query_part(
    cmd: &mut OutCommand,
    client: &Client,
    show_address: bool,
    row: Option<&crate::store::StoredClient>,
    traffic: Option<&crate::store::StoredTraffic>,
    avatars: &crate::files::AvatarFiles,
) {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let avatar_name = crate::files::encode_uid(&client.uid).unwrap_or_default();
    let avatar_hash = avatars.hash(&client.uid);
    cmd.arg("cid", client.channel);
    cmd.arg(
        "client_idle_time",
        client_idle_ms(client.last_activity, now),
    );
    cmd.arg("client_unique_identifier", &client.uid);
    cmd.arg("client_nickname", &client.nickname);
    cmd.arg("client_version", &client.version);
    cmd.arg("client_platform", &client.platform);
    cmd.arg("client_input_muted", bool_int(client.input_muted));
    cmd.arg("client_output_muted", bool_int(client.output_muted));
    cmd.arg(
        "client_outputonly_muted",
        bool_int(client.output_only_muted),
    );
    cmd.arg("client_input_hardware", bool_int(client.input_hardware));
    cmd.arg("client_output_hardware", bool_int(client.output_hardware));
    cmd.arg("client_default_channel", "");
    cmd.arg("client_meta_data", &client.meta_data);
    cmd.arg("client_is_recording", bool_int(client.is_recording));
    cmd.arg("client_version_sign", "");
    cmd.arg("client_security_hash", "");
    cmd.arg(
        "client_login_name",
        if client.client_type == 1 {
            "serveradmin"
        } else {
            ""
        },
    );
    cmd.arg("client_database_id", client.database_id);
    cmd.arg("client_channel_group_id", client.channel_group);
    cmd.arg("client_servergroups", join_ids(&client.server_groups));
    let created = row
        .map(|row| row.first_connected)
        .unwrap_or(client.connected_at);
    let last = row
        .map(|row| row.last_connected)
        .unwrap_or(client.connected_at);
    let total = row.map(|row| row.total_connections).unwrap_or(1);
    cmd.arg("client_created", created);
    cmd.arg("client_lastconnected", last);
    cmd.arg("client_totalconnections", total);
    cmd.arg("client_away", bool_int(client.is_away));
    cmd.arg("client_away_message", &client.away_message);
    cmd.arg("client_type", client.client_type);
    cmd.arg("client_flag_avatar", &avatar_hash);
    cmd.arg("client_talk_power", client.talk_power);
    cmd.arg("client_talk_request", bool_int(client.talk_request));
    cmd.arg("client_talk_request_msg", &client.talk_request_message);
    cmd.arg("client_description", &client.description);
    cmd.arg("client_is_talker", bool_int(client.is_talker));
    // Monthly/total accounting lives in the database on a stock server and
    // stays 0 for a client that has not disconnected yet.
    let traffic = traffic.cloned().unwrap_or_default();
    cmd.arg("client_month_bytes_uploaded", traffic.month_upload);
    cmd.arg("client_month_bytes_downloaded", traffic.month_download);
    cmd.arg("client_total_bytes_uploaded", traffic.total_upload);
    cmd.arg("client_total_bytes_downloaded", traffic.total_download);
    cmd.arg(
        "client_is_priority_speaker",
        bool_int(client.is_priority_speaker),
    );
    cmd.arg("client_nickname_phonetic", &client.name_phonetic);
    cmd.arg(
        "client_needed_serverquery_view_power",
        client.needed_view_power,
    );
    cmd.arg("client_default_token", "");
    cmd.arg("client_icon_id", client.icon_id);
    cmd.arg(
        "client_is_channel_commander",
        bool_int(client.is_channel_commander),
    );
    cmd.arg("client_country", &client.country);
    cmd.arg("client_channel_group_inherited_channel_id", client.channel);
    cmd.arg("client_badges", &client.badges);
    cmd.arg("client_myteamspeak_id", &client.myteamspeak_id);
    cmd.arg("client_integrations", &client.integrations);
    cmd.arg(
        "client_active_integrations_info",
        &client.active_integrations_info,
    );
    cmd.arg("client_myteamspeak_avatar", &client.myteamspeak_avatar);
    cmd.arg("client_signed_badges", &client.signed_badges);
    cmd.arg("client_base64HashClientUID", &avatar_name);
    cmd.arg("connection_filetransfer_bandwidth_sent", 0);
    cmd.arg("connection_filetransfer_bandwidth_received", 0);
    cmd.arg(
        "connection_packets_sent_total",
        stats_sent_packets(&client.connection),
    );
    cmd.arg(
        "connection_bytes_sent_total",
        stats_sent_bytes(&client.connection),
    );
    cmd.arg(
        "connection_packets_received_total",
        stats_received_packets(&client.connection),
    );
    cmd.arg(
        "connection_bytes_received_total",
        stats_received_bytes(&client.connection),
    );
    cmd.arg(
        "connection_bandwidth_sent_last_second_total",
        stats_sent_second(&client.connection),
    );
    cmd.arg(
        "connection_bandwidth_sent_last_minute_total",
        stats_sent_minute(&client.connection),
    );
    cmd.arg(
        "connection_bandwidth_received_last_second_total",
        stats_received_second(&client.connection),
    );
    cmd.arg(
        "connection_bandwidth_received_last_minute_total",
        stats_received_minute(&client.connection),
    );
    cmd.arg(
        "connection_connected_time",
        now.saturating_sub(client.connected_at).max(0),
    );
    cmd.arg(
        "connection_client_ip",
        if show_address { client.ip.as_str() } else { "" },
    );
}

pub(super) fn stats_sent_packets(stats: &crate::world::ConnectionStats) -> u64 {
    stats.packets_sent_speech + stats.packets_sent_keepalive + stats.packets_sent_control
}

pub(super) fn stats_sent_bytes(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bytes_sent_speech + stats.bytes_sent_keepalive + stats.bytes_sent_control
}

pub(super) fn stats_received_packets(stats: &crate::world::ConnectionStats) -> u64 {
    stats.packets_received_speech
        + stats.packets_received_keepalive
        + stats.packets_received_control
}

pub(super) fn stats_received_bytes(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bytes_received_speech + stats.bytes_received_keepalive + stats.bytes_received_control
}

pub(super) fn stats_sent_second(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bandwidth_sent_second_speech
        + stats.bandwidth_sent_second_keepalive
        + stats.bandwidth_sent_second_control
}

pub(super) fn stats_sent_minute(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bandwidth_sent_minute_speech
        + stats.bandwidth_sent_minute_keepalive
        + stats.bandwidth_sent_minute_control
}

pub(super) fn stats_received_second(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bandwidth_received_second_speech
        + stats.bandwidth_received_second_keepalive
        + stats.bandwidth_received_second_control
}

pub(super) fn stats_received_minute(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bandwidth_received_minute_speech
        + stats.bandwidth_received_minute_keepalive
        + stats.bandwidth_received_minute_control
}

pub(super) fn write_client_info_part(
    cmd: &mut OutCommand,
    client: &Client,
    show_address: bool,
    row: Option<&crate::store::StoredClient>,
    traffic: Option<&crate::store::StoredTraffic>,
    avatars: &crate::files::AvatarFiles,
) {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let avatar_name = crate::files::encode_uid(&client.uid).unwrap_or_default();
    let avatar_hash = avatars.hash(&client.uid);
    cmd.arg(
        "client_idle_time",
        client_idle_ms(client.last_activity, now),
    );
    cmd.arg("client_version", &client.version);
    cmd.arg("client_version_sign", "");
    cmd.arg("client_platform", &client.platform);
    cmd.arg("client_default_channel", "");
    cmd.arg("client_security_hash", "");
    cmd.arg(
        "client_login_name",
        if client.client_type == 1 {
            "serveradmin"
        } else {
            ""
        },
    );
    cmd.arg("client_default_token", "");
    cmd.arg("connection_filetransfer_bandwidth_sent", 0);
    cmd.arg("connection_filetransfer_bandwidth_received", 0);
    cmd.arg(
        "connection_packets_sent_total",
        stats_sent_packets(&client.connection),
    );
    cmd.arg(
        "connection_packets_received_total",
        stats_received_packets(&client.connection),
    );
    cmd.arg(
        "connection_bytes_sent_total",
        stats_sent_bytes(&client.connection),
    );
    cmd.arg(
        "connection_bytes_received_total",
        stats_received_bytes(&client.connection),
    );
    cmd.arg(
        "connection_bandwidth_sent_last_second_total",
        stats_sent_second(&client.connection),
    );
    cmd.arg(
        "connection_bandwidth_received_last_second_total",
        stats_received_second(&client.connection),
    );
    cmd.arg(
        "connection_bandwidth_sent_last_minute_total",
        stats_sent_minute(&client.connection),
    );
    cmd.arg(
        "connection_bandwidth_received_last_minute_total",
        stats_received_minute(&client.connection),
    );
    cmd.arg(
        "connection_connected_time",
        now.saturating_sub(client.connected_at).max(0),
    );
    cmd.arg(
        "connection_client_ip",
        if show_address { client.ip.as_str() } else { "" },
    );
    cmd.arg("cid", client.channel);
    cmd.arg("client_unique_identifier", &client.uid);
    cmd.arg("client_database_id", client.database_id);
    cmd.arg("client_nickname", &client.nickname);
    cmd.arg("client_type", client.client_type);
    cmd.arg("client_input_muted", bool_int(client.input_muted));
    cmd.arg("client_output_muted", bool_int(client.output_muted));
    cmd.arg(
        "client_outputonly_muted",
        bool_int(client.output_only_muted),
    );
    cmd.arg("client_input_hardware", bool_int(client.input_hardware));
    cmd.arg("client_output_hardware", bool_int(client.output_hardware));
    cmd.arg("client_meta_data", &client.meta_data);
    cmd.arg("client_is_recording", bool_int(client.is_recording));
    cmd.arg("client_channel_group_id", client.channel_group);
    cmd.arg("client_channel_group_inherited_channel_id", client.channel);
    cmd.arg("client_servergroups", join_ids(&client.server_groups));
    cmd.arg("client_away", bool_int(client.is_away));
    cmd.arg("client_away_message", &client.away_message);
    cmd.arg("client_talk_power", client.talk_power);
    cmd.arg("client_talk_request", bool_int(client.talk_request));
    cmd.arg("client_talk_request_msg", &client.talk_request_message);
    cmd.arg("client_is_talker", bool_int(client.is_talker));
    cmd.arg(
        "client_is_priority_speaker",
        bool_int(client.is_priority_speaker),
    );
    cmd.arg("client_unread_messages", client.unread_messages);
    cmd.arg("client_nickname_phonetic", &client.name_phonetic);
    cmd.arg(
        "client_needed_serverquery_view_power",
        client.needed_view_power,
    );
    cmd.arg(
        "client_is_channel_commander",
        bool_int(client.is_channel_commander),
    );
    cmd.arg("client_is_sticky", bool_int(client.is_sticky));
    cmd.arg("client_country", &client.country);
    cmd.arg("client_badges", &client.badges);
    cmd.arg("client_myteamspeak_id", &client.myteamspeak_id);
    cmd.arg("client_integrations", &client.integrations);
    cmd.arg(
        "client_active_integrations_info",
        &client.active_integrations_info,
    );
    cmd.arg("client_myteamspeak_avatar", &client.myteamspeak_avatar);
    cmd.arg("client_signed_badges", &client.signed_badges);
    let created = row
        .map(|row| row.first_connected)
        .unwrap_or(client.connected_at);
    let last = row
        .map(|row| row.last_connected)
        .unwrap_or(client.connected_at);
    let total = row.map(|row| row.total_connections).unwrap_or(1);
    cmd.arg("client_created", created);
    cmd.arg("client_lastconnected", last);
    cmd.arg("client_totalconnections", total);
    // Monthly/total accounting lives in the database on a stock server and
    // stays 0 for a client that has not disconnected yet.
    let traffic = traffic.cloned().unwrap_or_default();
    cmd.arg("client_month_bytes_uploaded", traffic.month_upload);
    cmd.arg("client_month_bytes_downloaded", traffic.month_download);
    cmd.arg("client_total_bytes_uploaded", traffic.total_upload);
    cmd.arg("client_total_bytes_downloaded", traffic.total_download);
    cmd.arg("client_base64HashClientUID", &avatar_name);
    cmd.arg("client_flag_avatar", &avatar_hash);
    cmd.arg("client_description", &client.description);
    cmd.arg("client_icon_id", client.icon_id);
}

/// `notifycliententerview` for a client that just joined.
///
/// The client's own connection needs this too: it is what tells a client its
/// own book entry, and without it the member list stays empty even though
/// `clientlist` would return it.
/// The `notifychannelcreated` packet for a channel.
///
/// Both `channelcreate` and `channelsubscribe` send this: the first to announce
/// a new channel, the second to hand a joining client the tree it cannot ask
/// for with `channellist` (which needs `b_virtualserver_channel_list`, and a
/// stock Guest holds none of the list permissions). A real server delivers the
/// tree the same way, so a guest with no list rights still draws every channel.
pub fn channel_created_packet(
    channel: &Channel,
    invoker_id: u16,
    invoker: &(String, String),
    codec_encryption_mode: u32,
) -> OutPacket {
    let (invoker_name, invoker_uid) = invoker;
    let mut cmd = new_command("notifychannelcreated");
    cmd.arg("cid", channel.id);
    cmd.arg("cpid", channel.parent);
    cmd.arg("channel_name", &channel.name);
    cmd.arg("channel_order", channel.order);
    // The notification is what creates the channel in a client's book; the
    // list is only fetched on connect. Leaving the voice settings out meant
    // a newly created channel showed the stock codec until the next
    // reconnect, even though the server had stored what was asked for.
    cmd.arg("channel_topic", &channel.topic);
    cmd.arg("channel_codec", channel.codec);
    cmd.arg("channel_codec_quality", channel.codec_quality);
    cmd.arg("channel_codec_latency_factor", 1);
    cmd.arg(
        "channel_codec_is_unencrypted",
        bool_int(crate::world::channel_is_unencrypted(
            channel,
            codec_encryption_mode,
        )),
    );
    cmd.arg("channel_maxclients", channel.max_clients);
    cmd.arg("channel_maxfamilyclients", channel.max_family_clients);
    cmd.arg("channel_needed_talk_power", channel.needed_talk_power);
    cmd.arg("channel_flag_permanent", bool_int(channel.is_permanent));
    cmd.arg("channel_flag_semi_permanent", bool_int(channel.is_semi));
    cmd.arg("channel_flag_default", bool_int(channel.is_default));
    cmd.arg("channel_flag_private", bool_int(channel.is_private));
    cmd.arg("channel_flag_password", bool_int(channel.has_password));
    cmd.arg(
        "channel_flag_maxclients_unlimited",
        bool_int(channel.max_clients < 0),
    );
    cmd.arg(
        "channel_flag_maxfamilyclients_unlimited",
        bool_int(channel.max_family_clients < 0),
    );
    cmd.arg("channel_flag_maxfamilyclients_inherited", 0);
    cmd.arg("channel_delete_delay", channel.delete_delay);
    cmd.arg("channel_name_phonetic", &channel.name_phonetic);
    cmd.arg("invokerid", invoker_id);
    cmd.arg("invokername", invoker_name);
    cmd.arg("invokeruid", invoker_uid);
    cmd.into_packet()
}

/// A `notifyclientleftview` for a client that is being dropped by the server,
/// with a reason. Used by the idle sweep, which lives in the binary and cannot
/// reach the private builders here.
pub fn client_left_view(client_id: u16, channel: u64, reason: u32, message: &str) -> OutPacket {
    let mut cmd = new_command("notifyclientleftview");
    cmd.arg("reasonid", reason);
    cmd.arg("reasonmsg", message);
    cmd.arg("clid", client_id);
    cmd.arg("cfid", channel);
    cmd.arg("ctid", 0);
    cmd.into_packet()
}

/// Builds the client entry in the order expected by the official client.
pub fn ordered_client_enter_view(
    client: &Client,
    avatar_hash: &str,
    include_meta: bool,
    reason: u8,
    groups_override: Option<&str>,
    wire_198: bool,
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
        client_enter_view_with_avatar(client, avatar_hash)
    } else {
        let mut public = client.clone();
        public.meta_data.clear();
        client_enter_view_with_avatar(&public, avatar_hash)
    };
    let text = String::from_utf8_lossy(packet.content()).into_owned();
    let mut tokens: Vec<&str> = text.split(' ').filter(|t| !t.is_empty()).collect();
    let command = tokens.remove(0);
    let mut body = String::from(command);
    for name in ORDER {
        if *name == "client_servergroups" {
            match groups_override {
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
    if wire_198 {
        body = body.replace("ctid=1 ", "ctid=198 ").replace(
            "client_channel_group_inherited_channel_id=1 ",
            "client_channel_group_inherited_channel_id=198 ",
        );
    }
    let mut out = tsproto_packets::packets::OutPacket::new_with_dir(
        tsproto_packets::packets::Direction::S2C,
        tsproto_packets::packets::Flags::empty(),
        tsproto_packets::packets::PacketType::Command,
    );
    out.data_mut().extend_from_slice(body.as_bytes());
    out
}

/// A `notifycliententerview` without the avatar hash.
///
/// Callers that know where avatars are stored use
/// [`client_enter_view_with_avatar`] so a member's picture hash travels with the
/// join row; the wrapper keeps the packet shape for callers that do not.
pub fn client_enter_view(client: &Client) -> OutPacket {
    client_enter_view_with_avatar(client, "")
}

/// A `notifycliententerview` carrying the official `client_flag_avatar` MD5.
pub fn client_enter_view_with_avatar(client: &Client, avatar_hash: &str) -> OutPacket {
    let mut cmd = new_command("notifycliententerview");
    cmd.arg("reasonid", 0);
    cmd.arg("ctid", client.channel);
    cmd.arg("clid", client.id);
    cmd.arg("client_database_id", client.database_id);
    cmd.arg("client_nickname", &client.nickname);
    cmd.arg("client_type", client.client_type);
    cmd.arg("cfid", 0);
    cmd.arg("client_unique_identifier", &client.uid);
    cmd.arg("client_flag_avatar", avatar_hash);
    cmd.arg("client_description", &client.description);
    cmd.arg("client_icon_id", client.icon_id);
    cmd.arg("client_input_muted", bool_int(client.input_muted));
    cmd.arg("client_output_muted", bool_int(client.output_muted));
    cmd.arg(
        "client_outputonly_muted",
        bool_int(client.output_only_muted),
    );
    cmd.arg("client_input_hardware", bool_int(client.input_hardware));
    cmd.arg("client_output_hardware", bool_int(client.output_hardware));
    cmd.arg("client_meta_data", &client.meta_data);
    cmd.arg("client_is_recording", bool_int(client.is_recording));
    cmd.arg("client_channel_group_id", client.channel_group);
    cmd.arg("client_channel_group_inherited_channel_id", 0);
    cmd.arg("client_servergroups", join_ids(&client.server_groups));
    cmd.arg("client_away", bool_int(client.is_away));
    cmd.arg("client_away_message", &client.away_message);
    cmd.arg("client_talk_power", client.talk_power);
    cmd.arg("client_talk_request", bool_int(client.talk_request));
    cmd.arg("client_talk_request_msg", &client.talk_request_message);
    cmd.arg("client_is_talker", bool_int(client.is_talker));
    cmd.arg(
        "client_is_priority_speaker",
        bool_int(client.is_priority_speaker),
    );
    cmd.arg("client_unread_messages", client.unread_messages);
    cmd.arg("client_nickname_phonetic", &client.name_phonetic);
    cmd.arg(
        "client_needed_serverquery_view_power",
        client.needed_view_power,
    );
    cmd.arg(
        "client_is_channel_commander",
        bool_int(client.is_channel_commander),
    );
    cmd.arg("client_is_sticky", bool_int(client.is_sticky));
    cmd.arg("client_country", &client.country);
    cmd.arg("client_badges", &client.badges);
    cmd.arg("client_myteamspeak_id", &client.myteamspeak_id);
    cmd.arg("client_integrations", &client.integrations);
    cmd.arg(
        "client_active_integrations_info",
        &client.active_integrations_info,
    );
    cmd.arg("client_myteamspeak_avatar", &client.myteamspeak_avatar);
    cmd.arg("client_signed_badges", &client.signed_badges);
    cmd.into_packet()
}

/// A stored permission list as the live map.
pub(super) fn stored_permissions(rows: &[(u32, i32, bool, bool)]) -> crate::perm::Grants {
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

/// One permission row: `permid` plus its value. With `-permsid` a stock server
/// also sends the permission's name as `permsid`.
pub(super) fn write_perm_part(
    cmd: &mut OutCommand,
    permid: u32,
    grant: crate::perm::Grant,
    with_names: bool,
) {
    cmd.arg("permid", permissions::wire_id(permid));
    if with_names {
        cmd.arg("permsid", permissions::name(permid));
    }
    cmd.arg("permvalue", grant.value);
    cmd.arg("permnegated", bool_int(grant.negated));
    cmd.arg("permskip", bool_int(grant.skip));
}

/// `-permsid` asks for the permission names in a list reply.
pub(super) fn wants_permsid(command: &Command) -> bool {
    command.flag("-permsid") == Some(true) || command.flag("permsid") == Some(true)
}

/// A permission list reply, one part per grant.
pub(super) fn push_perm_list(
    name: &str,
    id_field: &str,
    owner: u64,
    grants: &crate::perm::Grants,
    with_names: bool,
    query: bool,
    out: &mut Vec<OutPacket>,
) -> bool {
    // A ServerQuery reply is nameless and puts the owner id first; a client
    // notification keeps its name and the shape its declaration expects.
    let mut cmd = if query { nameless() } else { new_command(name) };
    let mut first = true;
    for (&permid, &grant) in grants.iter() {
        // A client-only name the stock table dropped has no wire id of its own;
        // sending it would read as some other permission.
        if !permissions::is_wire_known(permid) {
            continue;
        }
        if !first {
            cmd.start_new_part();
        }
        first = false;
        // Every permission-list notification leads with its owner id, exactly
        // as the declaration lists it (`cgid permid permvalue …`). A trailing
        // owner id leaves the desktop client unable to attach the row to the
        // group, which shows up as the group editor reporting an unknown
        // auto-update type and silently discarding edits.
        cmd.arg(id_field, owner);
        write_perm_part(&mut cmd, permid, grant, with_names);
    }
    // A permission list with no wire-known rows is not a packet with no parts:
    // the client's parser requires the row fields and answers `parameter not
    // found`, then drops the connection. The callers decide between an empty
    // result for the query and plain success for a voice client.
    if first {
        return false;
    }
    out.push(cmd.into_packet());
    true
}

pub(super) fn hash_api_key(key: &str) -> String {
    // The official server stores base64(SHA-256(key)) in `api_keys`. SHA-1 is
    // only what the *query login* password uses; an API key written the old way
    // is rejected by a stock server's WebQuery.
    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;
    use sha2::{Digest, Sha256};
    BASE64_STANDARD.encode(Sha256::digest(key.as_bytes()))
}

/// SQL-style `%` wildcard, used by `queryloginlist`.
pub(super) fn wildcard(pattern: &str, value: &str) -> bool {
    let parts: Vec<&str> = pattern.split('%').collect();
    if parts.len() == 1 {
        return value == pattern;
    }
    let mut rest = value;
    if !parts[0].is_empty() {
        let Some(stripped) = rest.strip_prefix(parts[0]) else {
            return false;
        };
        rest = stripped;
    }
    for part in &parts[1..parts.len() - 1] {
        if part.is_empty() {
            continue;
        }
        let Some(index) = rest.find(part) else {
            return false;
        };
        rest = &rest[index + part.len()..];
    }
    if let Some(last) = parts.last() {
        rest.ends_with(last)
    } else {
        true
    }
}

pub(super) fn join_ids(ids: &[u64]) -> String {
    ids.iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// The badge UUIDs inside a `myts_signed_badge` blob.
///
/// The blob is a structured binary payload, but every badge id in it is a
/// 36-character UUID in ASCII. A stock server extracts exactly these; a
/// TeamSpeak 6 client shows a badge when its UUID appears in
/// `client_signed_badges`.
pub(super) fn myts_badge_ids(blob: &[u8]) -> Vec<String> {
    pub(super) fn is_uuid(bytes: &[u8]) -> bool {
        const DASHES: [usize; 4] = [8, 13, 18, 23];
        bytes.len() == 36
            && DASHES.iter().all(|&i| bytes[i] == b'-')
            && bytes
                .iter()
                .enumerate()
                .all(|(i, byte)| DASHES.contains(&i) || byte.is_ascii_hexdigit())
    }

    let mut ids = Vec::new();
    let mut i = 0;
    while i + 36 <= blob.len() {
        if is_uuid(&blob[i..i + 36]) {
            let id = String::from_utf8_lossy(&blob[i..i + 36]).into_owned();
            if !ids.contains(&id) {
                ids.push(id);
            }
            i += 36;
        } else {
            i += 1;
        }
    }
    ids
}

/// Adds a client to the world and announces it.
///
/// Returns the client's id and the packet every session should see, including
/// the new one.
pub fn join(
    world: &World,
    uid: String,
    nickname: String,
    version: String,
    platform: String,
) -> (Client, OutPacket) {
    let client = world.with_state(|state: &mut State| {
        let (id, _) = state.add_client(uid, nickname, version, platform);
        state.clients[&id].clone()
    });
    let packet = client_enter_view(&client);
    (client, packet)
}

/// Deletes temporary channels that have been empty past their delete delay.
///
/// A semi-permanent channel survives being empty until the server restarts; a
/// temporary one is removed after `channel_delete_delay` seconds (the server's
/// `virtualserver_channel_temp_delete_delay_default` when it named none). A
/// channel with children is left alone: deleting it would orphan them.
///
/// The binary calls this once a second. The world lock serialises sweeps, so a
/// second caller is harmless.
pub fn sweep_temp_channels(world: &World) {
    let deletions = world.with_state(|state| {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let occupied: BTreeSet<u64> = state.clients.values().map(|c| c.channel).collect();
        let parents: BTreeSet<u64> = state
            .channels
            .values()
            .map(|c| c.parent)
            .filter(|p| *p != 0)
            .collect();
        let candidates: Vec<u64> = state
            .channels
            .values()
            .filter(|c| !c.is_permanent && !c.is_semi)
            .map(|c| c.id)
            .collect();
        // Every channel keeps the empty clock, not only the temporary ones:
        // `channellist -secondsempty` reports it for permanent channels too.
        let channel_ids: Vec<u64> = state.channels.keys().copied().collect();
        for id in channel_ids {
            if occupied.contains(&id) {
                state.empty_since.remove(&id);
            } else {
                state.empty_since.entry(id).or_insert(now);
            }
        }

        let mut remove = Vec::new();
        for id in candidates {
            if occupied.contains(&id) || parents.contains(&id) {
                continue;
            }
            let delay = state
                .channels
                .get(&id)
                .map(|c| u64::from(c.delete_delay))
                .unwrap_or(0);
            let since = *state.empty_since.entry(id).or_insert(now);
            if now.saturating_sub(since) >= delay as i64 {
                remove.push(id);
            }
        }

        let mut out = Vec::new();
        for id in remove {
            if let Some(channel) = state.channels.remove(&id) {
                state.empty_since.remove(&id);
                let mut cmd = new_command("notifychanneldeleted");
                cmd.arg("cid", channel.id);
                cmd.arg("invokerid", 0);
                cmd.arg("invokername", "");
                cmd.arg("invokeruid", "");
                cmd.arg("reasonid", 0);
                out.push((channel.id, cmd.into_packet()));
            }
        }
        out
    });
    for (id, packet) in deletions {
        world.broadcast_event(None, &packet, EventCategory::Channel(id));
    }
}
