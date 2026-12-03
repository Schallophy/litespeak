//! Migration from an official TeamSpeak 3 server.
//!
//! An official server keeps its configuration in `ts3server.ini` and its state
//! in `ts3server.sqlitedb`. Pointing this server at that ini reads the ports and
//! the database location; if this server's own JSON state does not exist yet, the
//! database is imported once into that JSON. After that the JSON is the state and
//! the official database is never touched again.
//!
//! What is not carried over:
//!
//! - the server identity. The official database stores only the public UID, not
//!   the private key, so a new key (and therefore a new UID) is generated. A
//!   client whose bookmark pins the old UID will need to re-add the server.
//! - ServerQuery logins. The official table stores a password *hash*, and this
//!   server's query login compares the plaintext it was given. The hash cannot
//!   be turned back into a usable password; mint new logins with
//!   `clientsetserverquerylogin`.
//! - custom client fields, complaints' hashes and API keys, which this server
//!   does not model.
//!
//! Everything else that matters — channel tree and passwords, channel groups and
//! their permissions, server groups and their permissions, client identities and
//! group memberships, bans, tokens, offline messages and temporary passwords —
//! is imported. Files are not copied: when the ini is used, the file root is the
//! official `files` directory, which already has the same
//! `virtualserver_<id>/channel_<cid>` layout.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use crate::perm::{self, Grant};
use crate::store::{
    Stored, StoredBan, StoredChannel, StoredClient, StoredComplaint, StoredGroup, StoredMessage,
    StoredServer, StoredTempPassword, StoredToken,
};
use crate::world::{default_channel_groups, default_server_groups, SERVER_ADMIN_GROUP,
    GUEST_SERVER_GROUP};

/// What an official `ts3server.ini` says that this process needs.
#[derive(Debug, Default, Clone)]
pub struct OfficialConfig {
    /// `default_voice_port` / `voice_port`.
    pub voice_port: Option<u16>,
    /// `query_port`.
    pub query_port: Option<u16>,
    /// `filetransfer_port`.
    pub ft_port: Option<u16>,
    /// `dbsqlite3_path`, resolved against the ini's directory.
    pub db_path: Option<PathBuf>,
    /// The official `files` directory next to the ini.
    pub files_dir: Option<PathBuf>,
}

/// Read the parts of an official ini this server can honour.
///
/// The file is a flat `key=value` list. Unknown keys are kept out of the struct
/// rather than guessed at; a missing key is `None`, so the caller can fall back
/// to an environment variable or its own default.
pub fn read_ini(path: &Path) -> std::io::Result<OfficialConfig> {
    let text = std::fs::read_to_string(path)?;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let mut config = OfficialConfig {
        files_dir: Some(base.join("files")),
        ..Default::default()
    };
    let mut dbplugin = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        let port = || value.parse::<u16>().ok();
        match key {
            "default_voice_port" | "voice_port" => config.voice_port = port(),
            "query_port" => config.query_port = port(),
            "filetransfer_port" => config.ft_port = port(),
            "dbsqlite3_path" if !value.is_empty() => {
                config.db_path = Some(resolve(base, value));
            }
            "dbplugin" => dbplugin = Some(value.to_string()),
            _ => {}
        }
    }
    // Only the SQLite backend can be imported. Refusing is better than reading
    // a stale `ts3server.sqlitedb` left behind after a switch to MariaDB and
    // silently starting with the wrong data.
    if let Some(plugin) = dbplugin {
        if !plugin.is_empty() && plugin != "ts3db_sqlite3" && plugin != "sqlite3" {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                format!("database backend `{plugin}` is not SQLite; only ts3db_sqlite3 can be imported"),
            ));
        }
    }
    // `dbplugin` names the backend. An unsupported backend still has a path in
    // `dbpluginparameter`; rather than parse that format, only default to SQLite
    // when the plugin is the SQLite one or is absent.
    if config.db_path.is_none() {
        config.db_path = Some(base.join("ts3server.sqlitedb"));
    }
    Ok(config)
}

fn resolve(base: &Path, value: &str) -> PathBuf {
    let path = Path::new(value);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("could not read {0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("{0}")]
    Invalid(String),
}

/// Import an official `ts3server.sqlitedb` into this server's stored form.
///
/// The first official server becomes the file's own server (the one the handshake
/// lands on); the rest become `virtual_servers`. A database with no servers is
/// refused rather than replaced by a fresh one.
pub fn import(path: &Path) -> Result<Stored, ImportError> {
    if !path.exists() {
        return Err(ImportError::Io(
            path.to_path_buf(),
            std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"),
        ));
    }
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut server_ids: Vec<i64> = {
        let mut statement = connection.prepare("select server_id from servers order by server_id")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    if server_ids.is_empty() {
        return Err(ImportError::Invalid(
            "the official database has no virtual servers".to_string(),
        ));
    }
    server_ids.sort_unstable();
    let first = server_ids[0];
    let mut stored = read_server(&connection, first)?;
    for sid in &server_ids[1..] {
        // The first server is always id 1 in a state file. An extra official
        // server with the same id would collide, so skip only that impossible
        // duplicate.
        if *sid == 1 {
            continue;
        }
        stored.virtual_servers.push(StoredServer {
            id: *sid as u64,
            server: read_server(&connection, *sid)?,
        });
    }
    Ok(stored)
}

fn read_server(connection: &Connection, sid: i64) -> Result<Stored, ImportError> {
    let mut stored = Stored::fresh(0);
    let properties = properties(connection, "server_properties", "id", sid)?;

    if let Some(name) = properties.get("virtualserver_name") {
        stored.name = name.clone();
    }
    if let Some(welcome) = properties.get("virtualserver_welcomemessage") {
        stored.welcome_message = welcome.clone();
    }
    if let Some(value) = properties.get("virtualserver_maxclients") {
        if let Ok(value) = value.parse() {
            stored.max_clients = value;
        }
    }
    if let Some(value) = properties.get("virtualserver_password") {
        stored.password = value.clone();
    }
    read_settings(&mut stored, &properties);

    // Groups first: settings and client memberships both refer to their ids.
    let (server_groups, server_map) = read_server_groups(connection, sid)?;
    stored.server_groups = server_groups;
    let (channel_groups, channel_map) = read_channel_groups(connection, sid)?;
    stored.channel_groups = channel_groups;

    // The default group settings name official ids; rewrite them to this
    // server's ids, or leave the stock default when the group is missing.
    if let Some(value) = properties.get("virtualserver_default_server_group") {
        if let Some(id) = value.parse::<i64>().ok().and_then(|id| server_map.get(&id)) {
            stored.settings.default_server_group = *id;
        }
    }
    if let Some(value) = properties.get("virtualserver_default_channel_group") {
        if let Some(id) = value.parse::<i64>().ok().and_then(|id| channel_map.get(&id)) {
            stored.settings.default_channel_group = *id;
        }
    }
    if let Some(value) = properties.get("virtualserver_default_channel_admin_group") {
        if let Some(id) = value.parse::<i64>().ok().and_then(|id| channel_map.get(&id)) {
            stored.settings.default_channel_admin_group = *id;
        }
    }

    let (channels, channel_remap) = read_channels(connection, sid)?;
    stored.next_channel_id = channels.iter().map(|c| c.id).max().unwrap_or(0) + 1;
    stored.channels = channels;

    stored.clients = read_clients(connection, sid, &server_map, &channel_map)?;
    stored.next_database_id = stored
        .clients
        .iter()
        .map(|c| c.database_id)
        .max()
        .unwrap_or(0)
        + 1;
    stored.next_client_id = 1;

    stored.tokens = read_tokens(connection, sid, &server_map, &channel_map, &channel_remap)?;
    stored.bans = read_bans(connection, sid)?;
    stored.messages = read_messages(connection, sid)?;
    stored.complaints = read_complaints(connection, sid)?;
    stored.temp_passwords =
        read_temp_passwords(connection, sid, &channel_remap)?;
    stored.next_message_id = stored.messages.iter().map(|m| m.id).max().unwrap_or(0) + 1;
    Ok(stored)
}

fn read_settings(stored: &mut Stored, properties: &HashMap<String, String>) {
    let settings = &mut stored.settings;
    let get = |key: &str| properties.get(key).map(String::as_str);
    let number = |key: &str| get(key).and_then(|v| v.parse::<u64>().ok());
    let boolean = |key: &str| get(key).map(|v| v != "0");

    if let Some(value) = get("virtualserver_hostmessage") {
        settings.hostmessage = value.to_string();
    }
    if let Some(value) = number("virtualserver_hostmessage_mode") {
        settings.hostmessage_mode = value as u32;
    }
    if let Some(value) = get("virtualserver_hostbanner_url") {
        settings.hostbanner_url = value.to_string();
    }
    if let Some(value) = get("virtualserver_hostbanner_gfx_url") {
        settings.hostbanner_gfx_url = value.to_string();
    }
    if let Some(value) = number("virtualserver_hostbanner_gfx_interval") {
        settings.hostbanner_gfx_interval = value as u32;
    }
    if let Some(value) = number("virtualserver_hostbanner_mode") {
        settings.hostbanner_mode = value as u32;
    }
    if let Some(value) = get("virtualserver_hostbutton_tooltip") {
        settings.hostbutton_tooltip = value.to_string();
    }
    if let Some(value) = get("virtualserver_hostbutton_url") {
        settings.hostbutton_url = value.to_string();
    }
    if let Some(value) = get("virtualserver_hostbutton_gfx_url") {
        settings.hostbutton_gfx_url = value.to_string();
    }
    if let Some(value) = number("virtualserver_icon_id") {
        settings.icon_id = value as i64;
    }
    if let Some(value) = number("virtualserver_reserved_slots") {
        settings.reserved_slots = value as u32;
    }
    if let Some(value) = get("virtualserver_name_phonetic") {
        settings.name_phonetic = value.to_string();
    }
    if let Some(value) = number("virtualserver_max_download_total_bandwidth") {
        settings.max_download_bandwidth_total = value;
    }
    if let Some(value) = number("virtualserver_max_upload_total_bandwidth") {
        settings.max_upload_bandwidth_total = value;
    }
    if let Some(value) = number("virtualserver_download_quota") {
        settings.download_quota = value;
    }
    if let Some(value) = number("virtualserver_upload_quota") {
        settings.upload_quota = value;
    }
    if let Some(value) = number("virtualserver_antiflood_points_tick_reduce") {
        settings.antiflood_points_tick_reduce = value as u32;
    }
    if let Some(value) = number("virtualserver_antiflood_points_to_command_block") {
        settings.antiflood_points_to_command_block = value as u32;
    }
    if let Some(value) = number("virtualserver_antiflood_points_to_ip_block") {
        settings.antiflood_points_to_ip_block = value as u32;
    }
    if let Some(value) = number("virtualserver_codec_encryption_mode") {
        settings.codec_encryption_mode = value as u32;
    }
    if let Some(value) = number("virtualserver_needed_identity_security_level") {
        settings.needed_identity_security_level = value as u32;
    }
    if let Some(value) = number("virtualserver_complain_autoban_count") {
        settings.complain_autoban_count = value as u32;
    }
    if let Some(value) = number("virtualserver_complain_autoban_time") {
        settings.complain_autoban_time = value as u32;
    }
    if let Some(value) = number("virtualserver_complain_remove_time") {
        settings.complain_remove_time = value as u32;
    }
    if let Some(value) = number("virtualserver_min_clients_in_channel_before_forced_silence") {
        settings.min_clients_in_channel_before_forced_silence = value as u32;
    }
    if let Some(value) = get("virtualserver_priority_speaker_dimm_modificator") {
        if let Ok(value) = value.parse() {
            settings.priority_speaker_dimm_modificator = value;
        }
    }
    if let Some(value) = number("virtualserver_channel_temp_delete_delay_default") {
        settings.channel_temp_delete_delay_default = value as u32;
    }
    if let Some(value) = boolean("virtualserver_weblist_enabled") {
        settings.weblist_enabled = value;
    }
    if let Some(value) = boolean("virtualserver_autostart") {
        settings.autostart = value;
    }
    if let Some(value) = number("virtualserver_min_client_version") {
        settings.min_client_version = value;
    }
    if let Some(value) = get("virtualserver_machine_id") {
        settings.machine_id = value.to_string();
    }
    if let Some(value) = get("virtualserver_log_client") {
        settings.log_client = value != "0";
    }
    if let Some(value) = get("virtualserver_log_query") {
        settings.log_query = value != "0";
    }
    if let Some(value) = get("virtualserver_log_channel") {
        settings.log_channel = value != "0";
    }
    if let Some(value) = get("virtualserver_log_permissions") {
        settings.log_permissions = value != "0";
    }
    if let Some(value) = get("virtualserver_log_server") {
        settings.log_server = value != "0";
    }
    if let Some(value) = get("virtualserver_log_filetransfer") {
        settings.log_filetransfer = value != "0";
    }
}

fn properties(
    connection: &Connection,
    table: &str,
    id_column: &str,
    id: i64,
) -> Result<HashMap<String, String>, rusqlite::Error> {
    let sql = format!("select ident, value from {table} where {id_column} = ?1");
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map([id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.collect::<Result<_, _>>()
}

fn read_server_groups(
    connection: &Connection,
    sid: i64,
) -> Result<(Vec<StoredGroup>, HashMap<i64, u64>), rusqlite::Error> {
    let mut groups: Vec<StoredGroup> = default_server_groups()
        .iter()
        .map(StoredGroup::from)
        .collect();
    let mut map = HashMap::new();
    let mut next = 11u64;

    let mut statement = connection.prepare(
        "select group_id, name, type from groups_server where server_id = ?1 order by group_id",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (official_id, name, kind) = row?;
        let target = if kind == 1 {
            match name.as_str() {
                "Server Admin" => Some(SERVER_ADMIN_GROUP),
                "Guest" => Some(GUEST_SERVER_GROUP),
                "Normal" => Some(10),
                "Channel Admin" => Some(6),
                "Operator" => Some(7),
                _ => None,
            }
        } else {
            None
        };
        let target_id = match target {
            Some(id) => id,
            None => {
                let id = next;
                next += 1;
                id
            }
        };
        map.insert(official_id, target_id);
        let mut permissions = read_permissions(connection, "perm_server_group", official_id)?;
        // A mapped default group keeps this server's own baseline, with the
        // official grants overriding where both name a permission. Without the
        // baseline, an imported admin could not run commands this server checks.
        let baseline: Option<BTreeMap<u32, Grant>> = match target_id {
            8 => Some(perm::guest_grants()),
            9 => Some(perm::admin_grants()),
            _ => None,
        };
        if let Some(mut baseline) = baseline {
            baseline.append(&mut permissions);
            permissions = baseline;
        }
        let permissions = grant_rows(permissions);
        if let Some(existing) = groups.iter_mut().find(|g| g.id == target_id) {
            existing.name = name;
            existing.kind = kind as u32;
            existing.permissions = permissions;
        } else {
            groups.push(StoredGroup {
                id: target_id,
                name,
                kind: kind as u32,
                icon_id: 0,
                permissions,
            });
        }
    }
    Ok((groups, map))
}

fn read_channel_groups(
    connection: &Connection,
    sid: i64,
) -> Result<(Vec<StoredGroup>, HashMap<i64, u64>), rusqlite::Error> {
    let mut groups: Vec<StoredGroup> = default_channel_groups()
        .iter()
        .map(StoredGroup::from)
        .collect();
    let mut map = HashMap::new();
    let mut next = 11u64;

    let mut statement = connection.prepare(
        "select group_id, name, type from groups_channel where server_id = ?1 order by group_id",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (official_id, name, kind) = row?;
        let target = if kind == 1 {
            match name.as_str() {
                "Channel Admin" => Some(9),
                "Operator" => Some(10),
                "Guest" => Some(crate::world::GUEST_CHANNEL_GROUP),
                _ => None,
            }
        } else {
            None
        };
        let target_id = match target {
            Some(id) => id,
            None => {
                let id = next;
                next += 1;
                id
            }
        };
        map.insert(official_id, target_id);
        let permissions = read_permissions(connection, "perm_channel_groups", official_id)?;
        let permissions = grant_rows(permissions);
        if let Some(existing) = groups.iter_mut().find(|g| g.id == target_id) {
            existing.name = name;
            existing.kind = kind as u32;
            existing.permissions = permissions;
        } else {
            groups.push(StoredGroup {
                id: target_id,
                name,
                kind: kind as u32,
                icon_id: 0,
                permissions,
            });
        }
    }
    Ok((groups, map))
}

fn read_permissions(
    connection: &Connection,
    table: &str,
    group_id: i64,
) -> Result<BTreeMap<u32, Grant>, rusqlite::Error> {
    let sql = format!(
        "select perm_id, perm_value, perm_negated, perm_skip from {table} where id1 = ?1"
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map([group_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i32>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    let mut permissions = BTreeMap::new();
    for row in rows {
        let (name, value, negated, skip) = row?;
        let Some(permid) = permission_id(&name) else {
            continue;
        };
        permissions.insert(
            permid,
            Grant {
                value,
                negated: negated != 0,
                skip: skip != 0,
            },
        );
    }
    Ok(permissions)
}

fn grant_rows(permissions: BTreeMap<u32, Grant>) -> Vec<(u32, i32, bool, bool)> {
    permissions
        .into_iter()
        .map(|(id, grant)| (id, grant.value, grant.negated, grant.skip))
        .collect()
}

/// A `perm_id` from the official database as this server's number.
///
/// Grant-Power names are not in the generated table; they live at
/// `GRANT_POWER_BASE + permid` in this server, so the same rule is applied here.
fn permission_id(name: &str) -> Option<u32> {
    if let Some(id) = crate::permissions::id(name) {
        return Some(id);
    }
    crate::world::grant_power_key(name)
}

fn read_channels(
    connection: &Connection,
    sid: i64,
) -> Result<(Vec<StoredChannel>, HashMap<u64, u64>), rusqlite::Error> {
    let mut rows: Vec<(i64, i64)> = {
        let mut statement =
            connection.prepare("select channel_id, channel_parent_id from channels where server_id = ?1")?;
        let rows = statement.query_map([sid], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    rows.sort_unstable();

    // The default channel becomes id 1: a client that sends no default channel
    // lands there, and that must be the same channel the official server used.
    let mut default_id = 0;
    let mut all_properties = HashMap::new();
    for (id, _) in &rows {
        let properties = channel_properties(connection, sid, *id)?;
        if properties
            .get("channel_flag_default")
            .map(|v| v == "1")
            .unwrap_or(false)
        {
            default_id = *id;
        }
        all_properties.insert(*id, properties);
    }
    if default_id == 0 {
        default_id = rows.first().map(|(id, _)| *id).unwrap_or(0);
    }

    let mut remap = HashMap::new();
    let mut next = 2u64;
    for (id, _) in &rows {
        if *id == default_id {
            remap.insert(*id as u64, 1);
        } else if *id == 1 {
            remap.insert(1, next);
            next += 1;
        } else {
            remap.insert(*id as u64, *id as u64);
        }
    }

    let mut channels = Vec::new();
    for (id, parent) in &rows {
        let properties = all_properties.remove(id).unwrap_or_default();
        let mapped = remap[&(*id as u64)];
        let mapped_parent = if *id == default_id {
            0
        } else {
            remap.get(&(*parent as u64)).copied().unwrap_or(0)
        };
        let mut channel = StoredChannel {
            id: mapped,
            parent: mapped_parent,
            name: format!("Channel {id}"),
            topic: String::new(),
            description: String::new(),
            order: 0,
            codec: 5,
            codec_quality: 10,
            max_clients: -1,
            max_family_clients: -1,
            needed_talk_power: 0,
            is_default: *id == default_id,
            is_private: false,
            is_permanent: true,
            has_password: false,
            password: String::new(),
            created_at: 0,
            delete_delay: 0,
            name_phonetic: String::new(),
            permissions: Vec::new(),
        };
        apply_channel_properties(&mut channel, &properties);
        let permissions = read_channel_permissions(connection, *id)?;
        channel.permissions = permissions
            .into_iter()
            .map(|(id, grant)| (id, grant.value, grant.negated, grant.skip))
            .collect();
        channels.push(channel);
    }

    // A database with no channels still needs the one the handshake lands on.
    if channels.is_empty() {
        channels.push(StoredChannel::from(&crate::world::Channel::default_channel()));
    }
    Ok((channels, remap))
}

fn channel_properties(
    connection: &Connection,
    sid: i64,
    id: i64,
) -> Result<HashMap<String, String>, rusqlite::Error> {
    let mut statement = connection
        .prepare("select ident, value from channel_properties where server_id = ?1 and id = ?2")?;
    let rows = statement.query_map([sid, id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.collect::<Result<_, _>>()
}

fn apply_channel_properties(channel: &mut StoredChannel, properties: &HashMap<String, String>) {
    let get = |key: &str| properties.get(key).map(String::as_str);
    if let Some(value) = get("channel_name") {
        channel.name = value.to_string();
    }
    if let Some(value) = get("channel_topic") {
        channel.topic = value.to_string();
    }
    if let Some(value) = get("channel_description") {
        channel.description = value.to_string();
    }
    if let Some(value) = get("channel_order").and_then(|v| v.parse().ok()) {
        channel.order = value;
    }
    if let Some(value) = get("channel_codec").and_then(|v| v.parse().ok()) {
        channel.codec = value;
    }
    if let Some(value) = get("channel_codec_quality").and_then(|v| v.parse().ok()) {
        channel.codec_quality = value;
    }
    if let Some(value) = get("channel_maxclients").and_then(|v| v.parse().ok()) {
        channel.max_clients = value;
    }
    if let Some(value) = get("channel_maxfamilyclients").and_then(|v| v.parse().ok()) {
        channel.max_family_clients = value;
    }
    if let Some(value) = get("channel_needed_talk_power").and_then(|v| v.parse().ok()) {
        channel.needed_talk_power = value;
    }
    if let Some(value) = get("channel_flag_private") {
        channel.is_private = value != "0";
    }
    if let Some(value) = get("channel_flag_permanent") {
        channel.is_permanent = value != "0";
    }
    if let Some(value) = get("channel_flag_password") {
        channel.has_password = value != "0";
    }
    if let Some(value) = get("channel_password") {
        channel.password = value.to_string();
    }
    if let Some(value) = get("channel_created_at").and_then(|v| v.parse().ok()) {
        channel.created_at = value;
    }
    if let Some(value) = get("channel_delete_delay").and_then(|v| v.parse().ok()) {
        channel.delete_delay = value;
    }
    if let Some(value) = get("channel_name_phonetic") {
        channel.name_phonetic = value.to_string();
    }
}

fn read_channel_permissions(
    connection: &Connection,
    channel_id: i64,
) -> Result<BTreeMap<u32, Grant>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select perm_id, perm_value, perm_negated, perm_skip from perm_channel where id1 = ?1",
    )?;
    let rows = statement.query_map([channel_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i32>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    let mut permissions = BTreeMap::new();
    for row in rows {
        let (name, value, negated, skip) = row?;
        if let Some(permid) = permission_id(&name) {
            permissions.insert(
                permid,
                Grant {
                    value,
                    negated: negated != 0,
                    skip: skip != 0,
                },
            );
        }
    }
    Ok(permissions)
}

fn read_clients(
    connection: &Connection,
    sid: i64,
    server_map: &HashMap<i64, u64>,
    channel_map: &HashMap<i64, u64>,
) -> Result<Vec<StoredClient>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select client_id, client_unique_id, client_nickname, client_lastconnected, \
         client_totalconnections from clients where server_id = ?1 order by client_id",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    let mut clients = Vec::new();
    for row in rows {
        let (database_id, uid, nickname, last_connected, total_connections) = row?;
        // Query identities are not voice clients. Their logins are hashes this
        // server cannot use, so importing them would only create dead rows.
        if uid == "serveradmin" || uid == "ServerQuery" {
            continue;
        }
        let properties = properties(connection, "client_properties", "id", database_id)?;
        let mut server_groups = Vec::new();
        let mut channel_group = 0u64;
        {
            let mut statement = connection.prepare(
                "select group_id from group_server_to_client \
                 where server_id = ?1 and id1 = ?2",
            )?;
            let rows = statement.query_map([sid, database_id], |row| row.get::<_, i64>(0))?;
            for group in rows {
                if let Some(id) = server_map.get(&group?) {
                    if !server_groups.contains(id) {
                        server_groups.push(*id);
                    }
                }
            }
        }
        {
            let mut statement = connection.prepare(
                "select group_id, id2 from group_channel_to_client \
                 where server_id = ?1 and id1 = ?2 order by rowid",
            )?;
            let rows = statement.query_map([sid, database_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (group, channel) = row?;
                // Prefer the channel-group row for the default channel (which
                // is remapped to 1); otherwise take the first one. This server
                // stores one channel group per client.
                let channel = channel_remap_channel(channel_map, channel);
                if channel_group == 0 || channel == 1 {
                    if let Some(id) = channel_map.get(&group) {
                        channel_group = *id;
                    }
                }
            }
        }
        let permissions = read_client_permissions(connection, database_id, sid)?;
        clients.push(StoredClient {
            database_id,
            uid,
            nickname,
            description: properties.get("client_description").cloned().unwrap_or_default(),
            icon_id: properties
                .get("client_icon_id")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            name_phonetic: properties
                .get("client_nickname_phonetic")
                .cloned()
                .unwrap_or_default(),
            server_groups,
            channel_group,
            first_connected: last_connected,
            last_connected,
            total_connections: total_connections.max(0) as u64,
            permissions: permissions
                .into_iter()
                .map(|(id, grant)| (id, grant.value, grant.negated, grant.skip))
                .collect(),
        });
    }
    Ok(clients)
}

fn channel_remap_channel(map: &HashMap<i64, u64>, channel: i64) -> u64 {
    map.get(&channel).copied().unwrap_or(channel as u64)
}

fn read_client_permissions(
    connection: &Connection,
    client: i64,
    _sid: i64,
) -> Result<BTreeMap<u32, Grant>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select perm_id, perm_value, perm_negated, perm_skip from perm_client where id1 = ?1",
    )?;
    let rows = statement.query_map([client], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i32>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    let mut permissions = BTreeMap::new();
    for row in rows {
        let (name, value, negated, skip) = row?;
        if let Some(permid) = permission_id(&name) {
            permissions.insert(
                permid,
                Grant {
                    value,
                    negated: negated != 0,
                    skip: skip != 0,
                },
            );
        }
    }
    Ok(permissions)
}

fn read_tokens(
    connection: &Connection,
    sid: i64,
    server_map: &HashMap<i64, u64>,
    channel_map: &HashMap<i64, u64>,
    channel_remap: &HashMap<u64, u64>,
) -> Result<Vec<StoredToken>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select token_key, token_type, token_id1, token_id2, token_created, token_description \
         from tokens where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    let mut tokens = Vec::new();
    for row in rows {
        let (token, token_type, id1, id2, created_at, description) = row?;
        let group = if token_type == 1 {
            0
        } else {
            server_map.get(&id1).copied().unwrap_or(0)
        };
        let channel_group = if token_type == 1 {
            channel_map.get(&id1).copied().unwrap_or(0)
        } else {
            0
        };
        let _ = channel_remap;
        let _ = id2;
        tokens.push(StoredToken {
            token,
            description,
            group,
            channel_group,
            token_type: token_type.max(0) as u32,
            created_at,
            uses_left: 0,
        });
    }
    Ok(tokens)
}

fn read_bans(connection: &Connection, sid: i64) -> Result<Vec<StoredBan>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select ban_id, ban_ip, ban_uid, ban_name, ban_timestamp, ban_length, \
         ban_invoker_client_id, ban_reason from bans where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, String>(7)?,
        ))
    })?;
    let mut bans = Vec::new();
    for row in rows {
        let (id, ip, uid, nickname, created_at, length, creator, reason) = row?;
        let expires_at = if length <= 0 { 0 } else { created_at + length };
        let nickname = if nickname.is_empty() {
            ip.clone()
        } else {
            nickname
        };
        bans.push(StoredBan {
            id: id.max(0) as u64,
            ip,
            uid,
            nickname,
            reason,
            created_at,
            expires_at,
            creator,
        });
    }
    Ok(bans)
}

fn read_messages(connection: &Connection, sid: i64) -> Result<Vec<StoredMessage>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select message_id, message_to_client_id, message_subject, message_msg, \
         message_timestamp, message_flag_read from messages where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
        ))
    })?;
    let mut messages = Vec::new();
    for row in rows {
        let (id, to, subject, message, timestamp, read) = row?;
        let Some(uid) = client_uid(connection, sid, to)? else {
            continue;
        };
        messages.push(StoredMessage {
            id: id.max(0) as u64,
            uid,
            subject,
            message,
            timestamp,
            read: read != 0,
        });
    }
    Ok(messages)
}

fn client_uid(
    connection: &Connection,
    sid: i64,
    client_id: i64,
) -> Result<Option<String>, rusqlite::Error> {
    let mut statement =
        connection.prepare("select client_unique_id from clients where server_id = ?1 and client_id = ?2")?;
    let mut rows = statement.query_map([sid, client_id], |row| row.get::<_, String>(0))?;
    rows.next().transpose()
}

fn read_complaints(connection: &Connection, sid: i64) -> Result<Vec<StoredComplaint>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select complain_from_client_id, complain_to_client_id, complain_message, \
         complain_timestamp from complains where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    let mut complaints = Vec::new();
    for row in rows {
        let (from, to, message, timestamp) = row?;
        let Some(from_name) = client_nickname(connection, sid, from)? else {
            continue;
        };
        let Some(target_name) = client_nickname(connection, sid, to)? else {
            continue;
        };
        complaints.push(StoredComplaint {
            target: to,
            target_name,
            from,
            from_name,
            message,
            timestamp,
        });
    }
    Ok(complaints)
}

fn client_nickname(
    connection: &Connection,
    sid: i64,
    client_id: i64,
) -> Result<Option<String>, rusqlite::Error> {
    let mut statement =
        connection.prepare("select client_nickname from clients where server_id = ?1 and client_id = ?2")?;
    let mut rows = statement.query_map([sid, client_id], |row| row.get::<_, String>(0))?;
    rows.next().transpose()
}

fn read_temp_passwords(
    connection: &Connection,
    sid: i64,
    channel_remap: &HashMap<u64, u64>,
) -> Result<Vec<StoredTempPassword>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select temporary_password_plaintext, temporary_password_description, \
         temporary_password_channel_id, temporary_password_start_timestamp, \
         temporary_password_end_timestamp, temporary_password_creator_id \
         from temporary_passwords where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
        ))
    })?;
    let mut passwords = Vec::new();
    for row in rows {
        let (password, description, channel, start, end, creator) = row?;
        let channel = if channel <= 0 {
            0
        } else {
            channel_remap
                .get(&(channel as u64))
                .copied()
                .unwrap_or(channel as u64)
        };
        passwords.push(StoredTempPassword {
            password,
            description,
            channel,
            start,
            end,
            creator,
        });
    }
    Ok(passwords)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_reads_ports_and_path() {
        let dir = std::env::temp_dir().join(format!("litespeak-ini-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ts3server.ini");
        std::fs::write(
            &path,
            "default_voice_port=9988\nquery_port=10012\nfiletransfer_port=30034\n\
             dbsqlite3_path=db/teamspeak.sqlitedb\n; ignored=1\n",
        )
        .unwrap();
        let config = read_ini(&path).unwrap();
        assert_eq!(config.voice_port, Some(9988));
        assert_eq!(config.query_port, Some(10012));
        assert_eq!(config.ft_port, Some(30034));
        assert_eq!(config.db_path.unwrap(), dir.join("db/teamspeak.sqlitedb"));
        assert_eq!(config.files_dir.unwrap(), dir.join("files"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
