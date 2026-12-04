//! The official server snapshot format: zstd-compressed text.
//!
//! `serversnapshotcreate` answers `version=3 data=<base64(zstd(text))>`. The text
//! is pipe-separated rows: a server header, `begin_channels`/`end_channels`,
//! `begin_clients`/`end_clients`, then a permissions section with server and
//! channel group rows and per-channel grants.

use std::collections::BTreeMap;
use std::io::Cursor;

use base64::prelude::*;

use crate::commands::ServerConfig;
use crate::perm::Grant;

type PendingGroup = (bool, u64, String, Vec<(u32, Grant)>);
use crate::world::{Channel, State};

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace(' ', "\\s")
        .replace('|', "\\p")
        .replace('/', "\\/")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

fn unescape(value: &str) -> String {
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

fn pairs(row: &str) -> Vec<(&str, &str)> {
    row.split_whitespace()
        .filter_map(|part| part.split_once('='))
        .collect()
}

fn get<'a>(row: &'a [(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    row.iter().find(|(name, _)| *name == key).map(|(_, v)| *v)
}

fn permission_name(permid: u32) -> Option<String> {
    let name = if permid >= crate::world::GRANT_POWER_BASE {
        let base = crate::permissions::name(permid - crate::world::GRANT_POWER_BASE);
        if base == "unknown" {
            return None;
        }
        format!("i_needed_modify_power_{base}")
    } else {
        let name = crate::permissions::name(permid);
        if name == "unknown" {
            return None;
        }
        name.to_string()
    };
    // Only permissions the official 3.13.9 table knows can appear in a snapshot;
    // our CSV also has client-side names a stock server would reject.
    crate::official_ids::OFFICIAL_IDS
        .iter()
        .any(|(official, _)| *official == name)
        .then_some(name)
}

fn channel_uuid(id: u64) -> String {
    let hash = id.wrapping_mul(1_000_003);
    format!(
        "{:08x}-{:04x}-4{:03x}-a{:03x}-{:012x}",
        id as u32,
        (id & 0xffff) as u16,
        ((hash >> 16) & 0xfff) as u32,
        (hash & 0xfff) as u32,
        hash & 0xffffffffffff
    )
}

/// Build the official text, then compress and base64 it.
pub fn encode(state: &State, config: &ServerConfig) -> String {
    let mut parts: Vec<String> = Vec::new();
    let settings = &state.settings;
    parts.push(format!(
        "virtualserver_unique_identifier={} virtualserver_name={} virtualserver_welcomemessage={} \
         virtualserver_maxclients={} virtualserver_password={} virtualserver_created={} \
         virtualserver_codec_encryption_mode={} virtualserver_keypair={} \
         virtualserver_hostmessage={} virtualserver_hostmessage_mode={} \
         virtualserver_filebase=files\\/virtualserver_1 virtualserver_default_server_group={} \
         virtualserver_default_channel_group={} virtualserver_flag_password={} \
         virtualserver_default_channel_admin_group={} \
         virtualserver_max_download_total_bandwidth=18446744073709551615 \
         virtualserver_max_upload_total_bandwidth=18446744073709551615 \
         virtualserver_hostbanner_url={} virtualserver_hostbanner_gfx_url={} \
         virtualserver_hostbanner_gfx_interval={} virtualserver_complain_autoban_count={} \
         virtualserver_complain_autoban_time={} virtualserver_complain_remove_time={} \
         virtualserver_min_clients_in_channel_before_forced_silence={} \
         virtualserver_priority_speaker_dimm_modificator={:.4} \
         virtualserver_antiflood_points_tick_reduce={} \
         virtualserver_antiflood_points_needed_command_block={} \
         virtualserver_antiflood_points_needed_ip_block={} \
         virtualserver_hostbutton_tooltip={} virtualserver_hostbutton_url={} \
         virtualserver_hostbutton_gfx_url={} \
         virtualserver_download_quota=18446744073709551615 \
         virtualserver_upload_quota=18446744073709551615 \
         virtualserver_needed_identity_security_level={} virtualserver_log_client={} \
         virtualserver_log_query={} virtualserver_log_channel={} virtualserver_log_permissions={} \
         virtualserver_log_server={} virtualserver_log_filetransfer={} \
         virtualserver_min_client_version=1560850141 virtualserver_name_phonetic={} \
         virtualserver_icon_id={} virtualserver_reserved_slots={} virtualserver_weblist_enabled={} \
         virtualserver_hostbanner_mode={} virtualserver_channel_temp_delete_delay_default={} \
         virtualserver_min_android_version=1559834030 virtualserver_min_ios_version=1559144369 \
         virtualserver_nickname={} virtualserver_accounting_token \
         virtualserver_antiflood_points_needed_plugin_block=0 \
         virtualserver_file_storage_class end_virtualserver",
        config.identity.to_pub().get_uid().replace('/', "\\/"),
        escape(&state.name),
        escape(&state.welcome_message),
        state.max_clients,
        escape(&state.password),
        time::OffsetDateTime::now_utc().unix_timestamp(),
        settings.codec_encryption_mode,
        config.identity.to_ts().replace('/', "\\/"),
        escape(&settings.hostmessage),
        settings.hostmessage_mode,
        settings.default_server_group,
        settings.default_channel_group,
        u32::from(!state.password.is_empty()),
        settings.default_channel_admin_group,
        escape(&settings.hostbanner_url),
        escape(&settings.hostbanner_gfx_url),
        settings.hostbanner_gfx_interval,
        settings.complain_autoban_count,
        settings.complain_autoban_time,
        settings.complain_remove_time,
        settings.min_clients_in_channel_before_forced_silence,
        settings.priority_speaker_dimm_modificator,
        settings.antiflood_points_tick_reduce,
        settings.antiflood_points_to_command_block,
        settings.antiflood_points_to_ip_block,
        escape(&settings.hostbutton_tooltip),
        escape(&settings.hostbutton_url),
        escape(&settings.hostbutton_gfx_url),
        settings.needed_identity_security_level,
        u8::from(settings.log_client),
        u8::from(settings.log_query),
        u8::from(settings.log_channel),
        u8::from(settings.log_permissions),
        u8::from(settings.log_server),
        u8::from(settings.log_filetransfer),
        escape(&settings.name_phonetic),
        settings.icon_id,
        settings.reserved_slots,
        u8::from(settings.weblist_enabled),
        settings.hostbanner_mode,
        settings.channel_temp_delete_delay_default,
        escape(&settings.nickname),
    ));

    for (i, channel) in state.channels.values().enumerate() {
        let prefix = if i == 0 { "begin_channels " } else { "" };
        parts.push(format!(
            "{prefix}channel_id={} channel_pid={} channel_name={} channel_topic={} \
             channel_description={} channel_password={} channel_codec={} channel_codec_quality={} \
             channel_maxclients={} channel_maxfamilyclients={} channel_order={} \
             channel_flag_permanent={} channel_flag_semi_permanent={} channel_flag_default={} \
             channel_flag_password={} channel_codec_latency_factor=1 channel_codec_is_unencrypted=1 \
             channel_security_salt channel_unique_identifier={} channel_flag_maxclients_unlimited={} \
             channel_flag_maxfamilyclients_unlimited={} channel_flag_maxfamilyclients_inherited=0 \
             channel_filepath=files\\/virtualserver_1\\/channel_{} channel_name_phonetic={} \
             channel_banner_gfx_url channel_banner_mode=0",
            channel.id,
            channel.parent,
            escape(&channel.name),
            escape(&channel.topic),
            escape(&channel.description),
            escape(&channel.password),
            channel.codec,
            channel.codec_quality,
            channel.max_clients,
            channel.max_family_clients,
            channel.order,
            u32::from(channel.is_permanent),
            u32::from(!channel.is_permanent),
            u32::from(channel.is_default),
            u32::from(channel.has_password),
            channel_uuid(channel.id),
            u32::from(channel.max_clients < 0),
            u32::from(channel.max_family_clients < 0),
            channel.id,
            escape(&channel.name_phonetic),
        ));
    }
    parts.push("end_channels".to_string());

    if state.database.is_empty() {
        parts.push("begin_clients".to_string());
    }
    for (i, client) in state.database.values().enumerate() {
        let prefix = if i == 0 { "begin_clients " } else { "" };
        parts.push(format!(
            "{prefix}client_id={} client_unique_id={} client_nickname={} \
             client_lastconnected={} client_totalconnections={} client_created={} \
             client_description={}",
            client.database_id,
            escape(&client.uid),
            escape(&client.nickname),
            client.last_connected,
            client.total_connections,
            client.first_connected,
            escape(&client.description),
        ));
    }
    parts.push("end_clients".to_string());

    parts.push("begin_permissions".to_string());
    write_groups(&mut parts, "server_groups", &state.server_groups);
    parts.push("end_relations".to_string());
    write_groups(&mut parts, "channel_groups", &state.channel_groups);
    parts.push("end_relations".to_string());
    parts.push("client_flat end_flat".to_string());
    // Channel-specific grants.
    let mut first = true;
    for channel in state.channels.values() {
        for (&permid, grant) in &channel.permissions {
            let Some(name) = permission_name(permid) else { continue };
            let prefix = if first {
                first = false;
                "channel_flat "
            } else {
                ""
            };
            parts.push(format!(
                "{prefix}id1={} id2=0 permid={} permvalue={} permskip={} permnegated={}",
                channel.id,
                name,
                grant.value,
                u32::from(grant.skip),
                u32::from(grant.negated),
            ));
        }
    }
    if first {
        parts.push("channel_flat end_flat".to_string());
    } else {
        parts.push("end_flat".to_string());
    }
    parts.push("channel_client_flat end_flat".to_string());
    parts.push("end_permissions".to_string());
    parts.push("begin_apikeys end_apikeys".to_string());

    let mut text = parts.join("|");
    // The official writer puts a bare name for an empty value. An `name=`
    // followed by a separator is rejected by its deploy parser.
    let mut cleaned = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        cleaned.push(ch);
        if ch == '=' && matches!(chars.peek(), Some(' ') | Some('|') | None) {
            cleaned.pop();
        }
    }
    text = cleaned;
    let compressed = zstd::stream::encode_all(Cursor::new(text.into_bytes()), 3).unwrap_or_default();
    BASE64_STANDARD.encode(compressed)
}

fn write_groups(parts: &mut Vec<String>, marker: &str, groups: &[crate::world::Group]) {
    let mut first = true;
    for group in groups.iter().filter(|group| group.kind == 1) {
        if first {
            first = false;
        } else {
            parts.push("end_group".to_string());
        }
        parts.push(format!("{marker} id={} name={}", group.id, escape(&group.name)));
        for (permid, grant) in &group.permissions {
            let Some(name) = permission_name(*permid) else { continue };
            parts.push(format!(
                "permid={} permvalue={} permskip={} permnegated={}",
                name,
                grant.value,
                u32::from(grant.skip),
                u32::from(grant.negated),
            ));
        }
    }
    if !first {
        parts.push("end_group".to_string());
    }
    parts.push("end_groups".to_string());
}

/// Decode an official payload. `None` when it is not base64+zstd (the legacy
/// text snapshot this server used before).
pub fn decode_payload(data: &str) -> Option<String> {
    let bytes = BASE64_STANDARD.decode(data).ok()?;
    let raw = zstd::stream::decode_all(Cursor::new(bytes)).ok()?;
    String::from_utf8(raw).ok()
}

/// Deploy an official snapshot text. Returns the `(old, new)` channel-id pairs.
pub fn deploy(
    state: &mut State,
    text: &str,
    _config: &ServerConfig,
) -> Vec<(u64, u64)> {
    let parts: Vec<&str> = text.split('|').collect();
    let Some(header) = parts.first() else {
        return Vec::new();
    };
    let header = pairs(header);
    if let Some(name) = get(&header, "virtualserver_name") {
        let name = unescape(name);
        if !name.is_empty() {
            state.name = name;
        }
    }
    if let Some(value) = get(&header, "virtualserver_welcomemessage") {
        state.welcome_message = unescape(value);
    }
    if let Some(value) = get(&header, "virtualserver_maxclients").and_then(|v| v.parse().ok()) {
        state.max_clients = value;
    }
    if let Some(value) = get(&header, "virtualserver_password") {
        state.password = unescape(value);
    }
    if let Some(value) = get(&header, "virtualserver_default_server_group").and_then(|v| v.parse().ok()) {
        state.settings.default_server_group = value;
    }
    if let Some(value) = get(&header, "virtualserver_default_channel_group").and_then(|v| v.parse().ok()) {
        state.settings.default_channel_group = value;
    }
    if let Some(value) = get(&header, "virtualserver_default_channel_admin_group").and_then(|v| v.parse().ok()) {
        state.settings.default_channel_admin_group = value;
    }
    let default_channel = parts
        .iter()
        .skip(1)
        .take_while(|p| !p.starts_with("end_channels"))
        .filter_map(|row| {
            let row = pairs(row);
            if get(&row, "channel_flag_default") == Some("1") {
                get(&row, "channel_id").and_then(|v| v.parse().ok())
            } else {
                None
            }
        })
        .next();

    let mut channels: BTreeMap<u64, Channel> = BTreeMap::new();
    let mut mapping = Vec::new();
    for part in parts.iter().skip(1).take_while(|p| !p.starts_with("end_channels")) {
        let row = pairs(part);
        let Some(id) = get(&row, "channel_id").and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        let parent = get(&row, "channel_pid").and_then(|v| v.parse().ok()).unwrap_or(0);
        let name = get(&row, "channel_name")
            .map(unescape)
            .unwrap_or_else(|| format!("Channel {id}"));
        let channel = Channel {
            id,
            permissions: BTreeMap::new(),
            parent,
            name,
            topic: get(&row, "channel_topic").map(unescape).unwrap_or_default(),
            description: get(&row, "channel_description").map(unescape).unwrap_or_default(),
            order: get(&row, "channel_order").and_then(|v| v.parse().ok()).unwrap_or(0),
            codec: get(&row, "channel_codec").and_then(|v| v.parse().ok()).unwrap_or(5),
            codec_quality: get(&row, "channel_codec_quality").and_then(|v| v.parse().ok()).unwrap_or(10),
            max_clients: get(&row, "channel_maxclients").and_then(|v| v.parse().ok()).unwrap_or(-1),
            max_family_clients: get(&row, "channel_maxfamilyclients").and_then(|v| v.parse().ok()).unwrap_or(-1),
            needed_talk_power: get(&row, "channel_needed_talk_power").and_then(|v| v.parse().ok()).unwrap_or(0),
            is_default: get(&row, "channel_flag_default") == Some("1"),
            is_private: get(&row, "channel_flag_private") == Some("1"),
            is_permanent: get(&row, "channel_flag_permanent") != Some("0"),
            has_password: get(&row, "channel_flag_password") == Some("1"),
            password: get(&row, "channel_password").map(unescape).unwrap_or_default(),
            created_at: time::OffsetDateTime::now_utc().unix_timestamp(),
            delete_delay: get(&row, "channel_delete_delay").and_then(|v| v.parse().ok()).unwrap_or(0),
            name_phonetic: get(&row, "channel_name_phonetic").map(unescape).unwrap_or_default(),
            forced_silence: false,
        };
        if channel.is_default || default_channel == Some(id) {
            mapping.push((id, id));
        }
        channels.insert(id, channel);
    }
    if !channels.is_empty() {
        if !channels.values().any(|c| c.is_default) {
            if let Some(first) = channels.values_mut().next() {
                first.is_default = true;
            }
        }
        state.next_channel_id = channels.keys().next_back().copied().unwrap_or(1) + 1;
        state.channels = channels;
        state.channel_client_permissions.clear();
    }
    // Group and channel permissions. The sections are:
    //   server_groups / channel_groups rows (first row carries id/name and the
    //   first grant), `end_group`, `end_groups`, `end_relations`,
    //   `channel_flat` rows with id1/permid.
    let mut pending: Option<PendingGroup> = None;
    for part in parts.iter() {
        if part.starts_with("begin_permissions") || part.starts_with("end_relations") {
            continue;
        }
        if let Some(rest) = part.strip_prefix("server_groups ") {
            finish_group(state, pending.take());
            let row = pairs(rest);
            let id = get(&row, "id").and_then(|v| v.parse().ok()).unwrap_or(0);
            let name = get(&row, "name").map(unescape).unwrap_or_default();
            let mut grants = Vec::new();
            add_permission(&row, &mut grants);
            pending = Some((false, id, name, grants));
            continue;
        }
        if let Some(rest) = part.strip_prefix("channel_groups ") {
            finish_group(state, pending.take());
            let row = pairs(rest);
            let id = get(&row, "id").and_then(|v| v.parse().ok()).unwrap_or(0);
            let name = get(&row, "name").map(unescape).unwrap_or_default();
            let mut grants = Vec::new();
            add_permission(&row, &mut grants);
            pending = Some((true, id, name, grants));
            continue;
        }
        if part.starts_with("end_group") || part.starts_with("end_groups") {
            finish_group(state, pending.take());
            continue;
        }
        if let Some((_, _, _, grants)) = pending.as_mut() {
            let row = pairs(part);
            add_permission(&row, grants);
            continue;
        }
        for row in part.split('|') {
            let row = pairs(row);
            let Some(id1) = get(&row, "id1").and_then(|v| v.parse::<u64>().ok()) else {
                continue;
            };
            let Some(permid) = get(&row, "permid").and_then(|name| {
                crate::permissions::id(name).or_else(|| crate::world::grant_power_key(name))
            }) else {
                continue;
            };
            let value = get(&row, "permvalue").and_then(|v| v.parse().ok()).unwrap_or(0);
            let negated = get(&row, "permnegated") == Some("1");
            let skip = get(&row, "permskip") == Some("1");
            if let Some(channel) = state.channels.get_mut(&id1) {
                channel.permissions.insert(permid, Grant { value, negated, skip });
            }
        }
    }
    finish_group(state, pending.take());

    mapping.retain(|(old, new)| old != new);
    mapping
}

fn add_permission(row: &[(&str, &str)], grants: &mut Vec<(u32, Grant)>) {
    let Some(permid) = get(row, "permid").and_then(|name| {
        crate::permissions::id(name).or_else(|| crate::world::grant_power_key(name))
    }) else {
        return;
    };
    let value = get(row, "permvalue").and_then(|v| v.parse().ok()).unwrap_or(0);
    grants.push((
        permid,
        Grant {
            value,
            negated: get(row, "permnegated") == Some("1"),
            skip: get(row, "permskip") == Some("1"),
        },
    ));
}

fn finish_group(
    state: &mut State,
    group: Option<PendingGroup>,
) {
    let Some((channel_group, id, name, grants)) = group else {
        return;
    };
    if id == 0 {
        return;
    }
    let groups = if channel_group {
        &mut state.channel_groups
    } else {
        &mut state.server_groups
    };
    if !groups.iter().any(|group| group.id == id) {
        groups.push(crate::world::Group {
            id,
            name,
            kind: 1,
            icon_id: 0,
            permissions: BTreeMap::new(),
        });
    }
    if let Some(group) = groups.iter_mut().find(|group| group.id == id) {
        group.permissions.clear();
        group.permissions.extend(grants);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::ServerConfig;
    use crate::store::Stored;

    #[test]
    fn an_official_snapshot_round_trips() {
        let source = State::from_stored(&Stored::fresh(0));
        let text = encode(&source, &ServerConfig::default());
        let decoded = decode_payload(&text).expect("zstd payload");
        assert!(decoded.contains("virtualserver_name="), "{decoded:.120}");
        assert!(decoded.contains("begin_channels"));
        assert!(decoded.contains("begin_permissions"));

        let mut target = State::from_stored(&Stored::fresh(0));
        deploy(&mut target, &decoded, &ServerConfig::default());
        assert_eq!(target.name, source.name);
        assert_eq!(target.channels.len(), source.channels.len());
        let default = target.channels.values().find(|c| c.is_default).expect("default");
        assert_eq!(default.id, source.channels.values().next().unwrap().id);
    }

    /// Run with the `data=...` body of a live `serversnapshotcreate` in
    /// `LITESPEAK_SNAPSHOT`. It must import the channel tree.
    #[test]
    #[ignore]
    fn a_real_snapshot_deploys() {
        let data = std::env::var("LITESPEAK_SNAPSHOT").expect("LITESPEAK_SNAPSHOT");
        let text = decode_payload(&data).expect("base64+zstd");
        let mut state = State::from_stored(&Stored::fresh(0));
        deploy(&mut state, &text, &ServerConfig::default());
        assert!(state.channels.len() >= 2, "{}", state.channels.len());
        assert!(state.channels.values().any(|c| c.name == "Default Channel"));
        assert!(state
            .server_groups
            .iter()
            .any(|g| g.id == 211 && !g.permissions.is_empty()));
        assert!(state
            .channel_groups
            .iter()
            .any(|g| g.id == 199 && !g.permissions.is_empty()));
    }
}
