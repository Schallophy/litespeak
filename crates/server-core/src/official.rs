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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::perm::{self, Grant};
use crate::store::{
    Stored, StoredBan, StoredChannel, StoredClient, StoredComplaint, StoredGroup, StoredMessage,
    StoredServer, StoredTempPassword, StoredToken,
};
use crate::world::{default_channel_groups, default_server_groups};

/// The `client_properties.ident` that stores an account's base nickname.
///
/// The official `clients` schema has no base-name column, and adding one would
/// make the database unusable by the stock server. A custom property is the
/// documented extension point: the stock server carries it through, and this
/// server reads it back on the next import, so the value survives an
/// official-database round trip.
pub const BASE_NICKNAME_PROPERTY: &str = "litespeak_base_nickname";

/// What an official `ts3server.ini` says that this process needs.
#[derive(Debug, Default, Clone)]
pub struct OfficialConfig {
    /// `default_voice_port` / `voice_port`.
    pub voice_port: Option<u16>,
    /// `query_port` / `query_ip`.
    pub query_port: Option<u16>,
    pub query_ip: Option<String>,
    /// `filetransfer_port` / `filetransfer_ip`.
    pub ft_port: Option<u16>,
    pub ft_ip: Option<String>,
    /// `query_http_port` / `query_http_ip`.
    pub query_http_port: Option<u16>,
    pub query_http_ip: Option<String>,
    /// `query_ssh_port` / `query_ssh_ip`.
    pub query_ssh_port: Option<u16>,
    pub query_ssh_ip: Option<String>,
    /// `query_protocols=raw,ssh,http`; `None` keeps all three enabled.
    pub query_protocols: Option<Vec<String>>,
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
            "query_ip" => config.query_ip = Some(value.to_string()),
            "filetransfer_port" => config.ft_port = port(),
            "filetransfer_ip" => config.ft_ip = Some(value.to_string()),
            "query_http_port" => config.query_http_port = port(),
            "query_http_ip" => config.query_http_ip = Some(value.to_string()),
            "query_ssh_port" => config.query_ssh_port = port(),
            "query_ssh_ip" => config.query_ssh_ip = Some(value.to_string()),
            "query_protocols" => {
                config.query_protocols = Some(
                    value
                        .split(',')
                        .map(|protocol| protocol.trim().to_ascii_lowercase())
                        .filter(|protocol| !protocol.is_empty())
                        .collect(),
                )
            }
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
    if let Some(plugin) = dbplugin
        && !plugin.is_empty()
        && plugin != "ts3db_sqlite3"
        && plugin != "sqlite3"
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            format!(
                "database backend `{plugin}` is not SQLite; only ts3db_sqlite3 can be imported"
            ),
        ));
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

/// The instance-level ServerQuery flood settings.
///
/// The official server stores these in `instance_properties`, not in the ini.
/// A JSON-only server keeps the check disabled; a server using the official
/// database gets the same values the official server would use.
pub fn instance_query_flood(path: &Path) -> Result<(u32, u64), ImportError> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut commands = 10;
    let mut seconds = 3;
    let mut statement = connection.prepare(
        "select ident, value from instance_properties where ident in \
         ('serverinstance_serverquery_flood_commands', 'serverinstance_serverquery_flood_time')",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (ident, value) = row?;
        let value: u64 = value.parse().unwrap_or(0);
        match ident.as_str() {
            "serverinstance_serverquery_flood_commands" => commands = value as u32,
            "serverinstance_serverquery_flood_time" => seconds = value.max(1),
            _ => {}
        }
    }
    Ok((commands, seconds))
}

/// The official concurrent ServerQuery connections limit per address.
///
/// Stored in `instance_properties` as
/// `serverinstance_serverquery_max_connections_per_ip` (a stock database says
/// 5). A missing value disables the cap, the same as a JSON-only server.
pub fn instance_query_connection_limit(path: &Path) -> Result<u32, ImportError> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let value: Option<String> = connection
        .query_row(
            "select value from instance_properties where ident = \
             'serverinstance_serverquery_max_connections_per_ip'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.and_then(|text| text.parse().ok()).unwrap_or(0))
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
        let mut statement =
            connection.prepare("select server_id from servers order by server_id")?;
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
    let mut stored = read_server(&connection, first, true)?;
    stored.filetransfer_port = instance_filetransfer_port(&connection)?;
    for sid in &server_ids[1..] {
        // The first server is always id 1 in a state file. An extra official
        // server with the same id would collide, so skip only that impossible
        // duplicate.
        if *sid == 1 {
            continue;
        }
        stored.virtual_servers.push(StoredServer {
            id: *sid as u64,
            server: read_server(&connection, *sid, false)?,
        });
    }
    Ok(stored)
}

fn instance_filetransfer_port(connection: &Connection) -> Result<u16, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select value from instance_properties where ident = 'serverinstance_filetransfer_port'",
    )?;
    let mut rows = statement.query([])?;
    match rows.next()? {
        Some(row) => Ok(row.get::<_, String>(0)?.parse().unwrap_or(30033)),
        None => Ok(30033),
    }
}

fn read_server(
    connection: &Connection,
    sid: i64,
    include_instance_groups: bool,
) -> Result<Stored, ImportError> {
    let mut stored = Stored::fresh(0);
    let properties = properties(connection, "server_properties", "server_id", sid)?;

    // The official server keeps its private key here, in the same `to_ts`
    // format this server uses. Carrying it over keeps the server UID unchanged,
    // which is what makes a client's bookmark survive the migration.
    if let Some(key) = properties.get("virtualserver_keypair")
        && tsproto_types::crypto::EccKeyPrivP256::from_ts(key).is_ok()
    {
        stored.identity = key.clone();
    }
    if let Some(name) = properties.get("virtualserver_name") {
        stored.name = name.clone();
    }
    if let Some(welcome) = properties.get("virtualserver_welcomemessage") {
        stored.welcome_message = welcome.clone();
    }
    if let Some(value) = properties.get("virtualserver_maxclients")
        && let Ok(value) = value.parse()
    {
        stored.max_clients = value;
    }
    if let Some(value) = properties.get("virtualserver_password") {
        stored.password = value.clone();
        // The official schema stores the salted hash; keep it as-is. An empty
        // value means no password. A database written by an older build of this
        // server holds the plaintext, which the load path converts.
        stored.password_hashed = true;
    }
    read_settings(&mut stored, &properties);
    {
        let mut statement =
            connection.prepare("select server_port from servers where server_id = ?1")?;
        let mut rows = statement.query([sid])?;
        if let Some(row) = rows.next()? {
            let port: i64 = row.get(0)?;
            if port > 0 && port <= u16::MAX as i64 {
                stored.settings.voice_port = port as u16;
            }
        }
    }

    // Groups first: settings and client memberships both refer to their ids.
    let (server_groups, server_map) = read_server_groups(connection, sid, include_instance_groups)?;
    stored.server_groups = server_groups;
    let (channel_groups, channel_map) =
        read_channel_groups(connection, sid, include_instance_groups)?;
    stored.channel_groups = channel_groups;

    // The default group settings name official ids; rewrite them to this
    // server's ids, or leave the stock default when the group is missing.
    if let Some(value) = properties.get("virtualserver_default_server_group")
        && let Some(id) = value.parse::<i64>().ok().and_then(|id| server_map.get(&id))
    {
        stored.settings.default_server_group = *id;
    }
    if let Some(value) = properties.get("virtualserver_default_channel_group")
        && let Some(id) = value
            .parse::<i64>()
            .ok()
            .and_then(|id| channel_map.get(&id))
    {
        stored.settings.default_channel_group = *id;
    }
    if let Some(value) = properties.get("virtualserver_default_channel_admin_group")
        && let Some(id) = value
            .parse::<i64>()
            .ok()
            .and_then(|id| channel_map.get(&id))
    {
        stored.settings.default_channel_admin_group = *id;
    }

    let (channels, channel_remap) = read_channels(connection, sid)?;
    stored.next_channel_id = channels.iter().map(|c| c.id).max().unwrap_or(0) + 1;
    stored.channels = channels;

    stored.clients = read_clients(
        connection,
        sid,
        &server_map,
        &channel_map,
        stored.settings.default_channel_group,
    )?;
    stored.custom_fields = read_custom_fields(connection, sid)?;
    stored.client_traffic = read_client_traffic(connection, sid)?;
    stored.query_logins = read_query_logins(connection, sid)?;
    let highest_row = stored
        .clients
        .iter()
        .map(|c| c.database_id)
        .max()
        .unwrap_or(0);
    stored.next_database_id = highest_row + 1;
    // The protocol id and the database row id are two different numbers: the
    // protocol calls one `clid` and the database calls the other
    // `client_id`, and a client pairs them up from the enter-view
    // notification.
    //
    // A stock server counts them separately. Measured against a live 3.13.9:
    // the protocol ids ran 1, 2, 3, 4, 5 while the database rows ran 121 to
    // 125 for the same connections, and the protocol ids went on to 161 while
    // the rows stopped at 125 — two independent sequences that happen to
    // overlap. The `clients` table is an `AUTOINCREMENT` primary key, so the
    // row ids come from the database, and the protocol ids come from the
    // server's own connection counter.
    //
    // This server used to number its sessions from the highest row instead,
    // and to start the row counter at the same place, so a session id and a
    // row id were always the same number. That is not what a stock server
    // does, and it has two visible effects: the ids a client sees then
    // depend on how many rows the database happens to hold, so every restart
    // and every new account moves them, and the two numbers never carry
    // different information.
    stored.next_client_id = 1;

    stored.tokens = read_tokens(connection, sid, &server_map, &channel_map, &channel_remap)?;
    stored.bans = read_bans(connection, sid)?;
    stored.messages = read_messages(connection, sid)?;
    stored.complaints = read_complaints(connection, sid)?;
    stored.temp_passwords = read_temp_passwords(connection, sid, &channel_remap)?;
    stored.api_keys = read_api_keys(connection, sid, include_instance_groups)?;
    stored.next_api_key_id = stored.api_keys.iter().map(|k| k.id).max().unwrap_or(0) + 1;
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
    if let Some(value) = get("virtualserver_priority_speaker_dimm_modificator")
        && let Ok(value) = value.parse()
    {
        settings.priority_speaker_dimm_modificator = value;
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
    include_instance: bool,
) -> Result<(Vec<StoredGroup>, HashMap<i64, u64>), rusqlite::Error> {
    let mut groups: Vec<StoredGroup> = Vec::new();
    let mut map = HashMap::new();
    let mut next = 1u64;

    // A live group inherits its grants from the template group named by
    // `org_group_id`; the official schema often leaves the live group's own
    // `perm_server_group` rows empty (a stock 3.13.7 database has none for
    // `Normal`). Read the template's grants once per template id, then fall
    // back to them when the live group carries none of its own.
    let mut template_cache: HashMap<i64, BTreeMap<u32, Grant>> = HashMap::new();
    // A client can be listed under a *template* group (`server_id = 0`) rather
    // than its live counterpart: the stock server treats the two as the same
    // group, but their ids differ (6 vs 211, say). Remember which live group a
    // template maps to, so a membership that names the template id resolves.
    let mut template_to_live: HashMap<i64, u64> = HashMap::new();

    let mut statement = connection.prepare(
        "select group_id, name, type, server_id, org_group_id from groups_server \
         where server_id = ?1 or (?2 and server_id = 0) order by server_id, group_id",
    )?;
    let rows = statement.query_map(rusqlite::params![sid, include_instance], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, Option<i64>>(4)?,
        ))
    })?;
    for row in rows {
        let (official_id, name, kind, group_server, org_group_id) = row?;
        // Keep the official id: scripts, clients and tooling expect the same
        // server group numbers after a migration. Only a duplicate or a zero
        // id has to move.
        let mut target_id = official_id.max(1) as u64;
        if groups.iter().any(|group| group.id == target_id) {
            while groups.iter().any(|group| group.id == next) {
                next += 1;
            }
            target_id = next;
            next += 1;
        }
        map.insert(official_id, target_id);
        // A live group names its template; record the reverse so a membership
        // stored under the template id can be resolved to this live group.
        if let Some(template) = org_group_id {
            template_to_live.insert(template, target_id);
        }
        let mut permissions =
            read_permissions(connection, "perm_server_group", group_server, official_id)?;
        // A live group (`type = 1`) inherits from its template when its own
        // table is empty. The stock server resolves permissions through
        // `org_group_id`, and its live `Normal` group has no rows of its own, so
        // importing only the live rows left every Normal member with no
        // permissions at all — `i_client_max_channel_subscriptions` resolved to
        // 0 and `channelsubscribe` was refused. Copy the template's grants when
        // the live group has none.
        if permissions.is_empty()
            && let Some(template) = org_group_id
        {
            let grants = match template_cache.get(&template) {
                Some(grants) => grants.clone(),
                None => {
                    let grants = read_permissions(connection, "perm_server_group", 0, template)?;
                    template_cache.insert(template, grants.clone());
                    grants
                }
            };
            permissions = grants;
        }
        // The server's own minimum grants are merged under the official set:
        // a stock Server Admin often carries more, but this server checks a few
        // names the official table may not include.
        let baseline: Option<BTreeMap<u32, Grant>> = if kind == 1 {
            match name.as_str() {
                "Guest" => Some(perm::guest_grants()),
                "Server Admin" => Some(perm::admin_grants()),
                "Normal" => Some(perm::from_rows(crate::stock_groups::normal())),
                _ => None,
            }
        } else {
            None
        };
        if let Some(mut baseline) = baseline {
            baseline.append(&mut permissions);
            permissions = baseline;
        }
        groups.push(StoredGroup {
            id: target_id,
            name,
            kind: kind as u32,
            icon_id: 0,
            permissions: grant_rows(permissions),
        });
    }
    if groups.is_empty() {
        groups = default_server_groups()
            .iter()
            .map(StoredGroup::from)
            .collect();
    }
    // A membership can name a template id. Point it at the live group that
    // inherits from it, so the client keeps the group the stock server meant
    // instead of importing with no group at all. This overrides the template's
    // own entry: a client is never meaningfully "in" a template group, and the
    // stock server resolves such a row through `org_group_id`.
    for (template, live) in template_to_live {
        map.insert(template, live);
    }
    Ok((groups, map))
}

fn read_channel_groups(
    connection: &Connection,
    sid: i64,
    include_instance: bool,
) -> Result<(Vec<StoredGroup>, HashMap<i64, u64>), rusqlite::Error> {
    let mut groups: Vec<StoredGroup> = Vec::new();
    let mut map = HashMap::new();
    let mut next = 1u64;

    let mut statement = connection.prepare(
        "select group_id, name, type, server_id from groups_channel \
         where server_id = ?1 or (?2 and server_id = 0) order by server_id, group_id",
    )?;
    let rows = statement.query_map(rusqlite::params![sid, include_instance], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    for row in rows {
        let (official_id, name, kind, group_server) = row?;
        let mut target_id = official_id.max(1) as u64;
        if groups.iter().any(|group| group.id == target_id) {
            while groups.iter().any(|group| group.id == next) {
                next += 1;
            }
            target_id = next;
            next += 1;
        }
        map.insert(official_id, target_id);
        groups.push(StoredGroup {
            id: target_id,
            name,
            kind: kind as u32,
            icon_id: 0,
            permissions: grant_rows(read_permissions(
                connection,
                "perm_channel_groups",
                group_server,
                official_id,
            )?),
        });
    }
    if groups.is_empty() {
        groups = default_channel_groups()
            .iter()
            .map(StoredGroup::from)
            .collect();
    }
    Ok((groups, map))
}

fn read_permissions(
    connection: &Connection,
    table: &str,
    server: i64,
    group_id: i64,
) -> Result<BTreeMap<u32, Grant>, rusqlite::Error> {
    let sql = format!(
        "select perm_id, perm_value, perm_negated, perm_skip from {table} where server_id = ?1 and id1 = ?2"
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map([server, group_id], |row| {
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

fn read_api_keys(
    connection: &Connection,
    sid: i64,
    include_instance: bool,
) -> Result<Vec<crate::store::StoredApiKey>, rusqlite::Error> {
    let sql = if include_instance {
        "select api_key_id, api_key_owner_dbid, api_key_scope, api_key_hash, \
         api_key_created_at, api_key_expires_at from api_keys \
         where server_id = ?1 or server_id = 0"
    } else {
        "select api_key_id, api_key_owner_dbid, api_key_scope, api_key_hash, \
         api_key_created_at, api_key_expires_at from api_keys where server_id = ?1"
    };
    let mut statement = connection.prepare(sql)?;
    let rows = statement.query_map([sid], |row| {
        // A stock database stores the scope as an integer bitmask; older files
        // (and our own previous export) used the query spelling.
        let (scope, scope_bits) = match row.get_ref(2)? {
            rusqlite::types::ValueRef::Integer(bits) => {
                let bits = bits as u32;
                (crate::store::scope_name_for_bits(bits).to_string(), bits)
            }
            rusqlite::types::ValueRef::Text(text) => {
                let name = String::from_utf8_lossy(text).into_owned();
                let bits = crate::store::scope_bits_for_name(&name);
                (name, bits)
            }
            _ => ("read".to_string(), 1),
        };
        Ok(crate::store::StoredApiKey {
            id: row.get::<_, i64>(0)? as u64,
            owner: row.get(1)?,
            scope,
            scope_bits,
            hash: row.get(3)?,
            created_at: row.get(4)?,
            expires_at: row.get(5)?,
        })
    })?;
    rows.collect()
}

fn read_channels(
    connection: &Connection,
    sid: i64,
) -> Result<(Vec<StoredChannel>, HashMap<u64, u64>), rusqlite::Error> {
    let mut rows: Vec<(i64, i64)> = {
        let mut statement = connection
            .prepare("select channel_id, channel_parent_id from channels where server_id = ?1")?;
        let rows = statement.query_map([sid], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    rows.sort_unstable();

    // Keep the official channel ids. The default channel is found by its flag,
    // not by assuming id 1, so scripts and file paths keep the same numbers.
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
    for (id, _) in &rows {
        remap.insert(*id as u64, *id as u64);
    }

    let mut channels = Vec::new();
    for (id, parent) in &rows {
        let properties = all_properties.remove(id).unwrap_or_default();
        let mapped = remap[&(*id as u64)];
        let mapped_parent = if *parent <= 0 { 0 } else { *parent as u64 };
        let mut channel = StoredChannel {
            id: mapped,
            parent: mapped_parent,
            name: format!("Channel {id}"),
            topic: String::new(),
            description: String::new(),
            order: 0,
            codec: 5,
            codec_quality: 10,
            is_unencrypted: true,
            max_clients: -1,
            max_family_clients: -1,
            needed_talk_power: 0,
            is_default: *id == default_id,
            is_private: false,
            is_permanent: true,
            is_semi: false,
            has_password: false,
            password: String::new(),
            created_at: 0,
            delete_delay: 0,
            name_phonetic: String::new(),
            filepath: String::new(),
            unique_identifier: String::new(),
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
        channels.push(StoredChannel::from(
            &crate::world::Channel::default_channel(),
        ));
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
    if let Some(value) = get("channel_codec_is_unencrypted") {
        channel.is_unencrypted = value != "0";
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
    if let Some(value) = get("channel_flag_semi_permanent") {
        channel.is_semi = value != "0";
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
    // The desktop client keys its channel tree by this id. A made-up one makes
    // the client order the tree by its own rules instead of the server's.
    if let Some(value) = get("channel_unique_identifier") {
        channel.unique_identifier = value.to_string();
    }
    if let Some(value) = get("channel_filepath") {
        channel.filepath = value.to_string();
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

fn read_query_logins(
    connection: &Connection,
    sid: i64,
) -> Result<Vec<crate::store::StoredQueryLogin>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select client_login_name, client_login_password, client_id from clients \
         where server_id = ?1 and client_login_name is not null and client_login_password is not null",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok(crate::store::StoredQueryLogin {
            name: row.get(0)?,
            password: row.get(1)?,
            database_id: row.get(2)?,
            hashed: true,
        })
    })?;
    rows.collect()
}

fn read_clients(
    connection: &Connection,
    sid: i64,
    server_map: &HashMap<i64, u64>,
    channel_map: &HashMap<i64, u64>,
    default_channel_group: u64,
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
        // The query accounts are not voice clients: they never join a channel
        // and their logins are hashes this server cannot use. Their rows still
        // have to be imported, because they are the rows an official client
        // reconnects to — the client logs in as `serveradmin` and the server
        // answers with the row that carries that identity. Dropping the row
        // made the server treat the client as a new account, which is what a
        // stock client reports as "invalid clientID" and an identity change.
        let is_query_account = uid == "serveradmin" || uid == "ServerQuery";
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
                if let Some(id) = server_map.get(&group?)
                    && !server_groups.contains(id)
                {
                    server_groups.push(*id);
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
                if (channel_group == 0 || channel == 1)
                    && let Some(id) = channel_map.get(&group)
                {
                    channel_group = *id;
                }
            }
        }
        let permissions = read_client_permissions(connection, database_id, sid)?;
        // The default channel's group is implicit in an official database: no
        // `group_channel_to_client` row exists, but the client still belongs to
        // the server's default channel group. Storing 0 made the desktop
        // client draw its channel-group placeholders.
        let channel_group = if channel_group == 0 {
            default_channel_group
        } else {
            channel_group
        };
        clients.push(StoredClient {
            database_id,
            uid,
            nickname: nickname.clone(),
            base_nickname: properties
                .get(BASE_NICKNAME_PROPERTY)
                .cloned()
                .unwrap_or_default(),
            description: properties
                .get("client_description")
                .cloned()
                .unwrap_or_default(),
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
        if is_query_account {
            // A query account is not a member of the server, so it holds no
            // groups and no channel group. It is a row the query login and a
            // reconnecting client recognise, not a client that can talk.
            let last = clients.len() - 1;
            clients[last].server_groups = Vec::new();
            clients[last].channel_group = 0;
            clients[last].permissions = Vec::new();
        }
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
        let channel = channel_remap
            .get(&(id2.max(0) as u64))
            .copied()
            .unwrap_or(0);
        tokens.push(StoredToken {
            token,
            description,
            group,
            channel_group,
            channel,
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
    let mut statement = connection
        .prepare("select client_unique_id from clients where server_id = ?1 and client_id = ?2")?;
    let mut rows = statement.query_map([sid, client_id], |row| row.get::<_, String>(0))?;
    rows.next().transpose()
}

fn read_complaints(
    connection: &Connection,
    sid: i64,
) -> Result<Vec<StoredComplaint>, rusqlite::Error> {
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
    let mut statement = connection
        .prepare("select client_nickname from clients where server_id = ?1 and client_id = ?2")?;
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

/// Write this server's state back into an official database.
///
/// The database is the interchange format: the official server can be started on
/// it after this one stops, and it will see the channels, groups, clients, bans,
/// tokens and settings this server wrote. Callers must only run one server at a
/// time; the official server caches its state and would not see writes made while
/// it is running.
///
/// The write is transactional. Rows this server owns (everything scoped to the
/// virtual server plus the template/query groups it created) are replaced; the
/// instance-level rows and the stock templates are kept.
pub fn export(stored: &Stored, path: &Path) -> Result<(), ImportError> {
    use rusqlite::OpenFlags;
    let mut connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    connection.busy_timeout(std::time::Duration::from_secs(5))?;
    let transaction = connection.transaction()?;
    write_server(&transaction, 1, stored, true)?;
    for extra in &stored.virtual_servers {
        let sid = if extra.id == 0 { 2 } else { extra.id };
        write_server(&transaction, sid as i64, &extra.server, false)?;
    }
    transaction.execute(
        "update instance_properties set value = ?1 where ident = 'serverinstance_filetransfer_port'",
        [stored.filetransfer_port.to_string()],
    )?;
    transaction.commit()?;
    Ok(())
}

#[allow(dead_code)]
#[derive(Default, Clone)]
struct ClientExtras {
    login_name: Option<String>,
    login_password: Option<String>,
    month_upload: i64,
    month_download: i64,
    total_upload: i64,
    total_download: i64,
    lastip: Option<String>,
    org_client_id: Option<i64>,
}

/// The extra columns of a ban row.
///
/// `enforcements` is nullable in the official schema, so a ban the official
/// server wrote before it counted one has no value there.
#[derive(Default, Clone)]
struct BanExtras {
    name: String,
    invoker_uid: String,
    invoker_name: String,
    enforcements: Option<i64>,
    hash: String,
    mytsid: String,
    lastnickname: String,
}

/// The extra columns of a token row.
///
/// `from_client_id` is nullable in the official schema, and the bootstrap
/// privilege key the official server creates has no value there. Reading it as
/// a plain integer fails on exactly that row, so it stays optional and is
/// written back unchanged.
#[derive(Default, Clone)]
struct TokenExtras {
    customset: String,
    from_client_id: Option<i64>,
}

/// The extra columns of a message row. Both are nullable in the official
/// schema: a message the server filed on its own has no sender.
#[derive(Default, Clone)]
struct MessageExtras {
    from_client_id: Option<i64>,
    from_uid: Option<String>,
}

fn read_client_traffic(
    connection: &Connection,
    sid: i64,
) -> Result<std::collections::BTreeMap<i64, crate::store::StoredTraffic>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "select client_id, client_month_upload, client_month_download, \
         client_total_upload, client_total_download from clients where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            crate::store::StoredTraffic {
                month_upload: row.get::<_, i64>(1)?.max(0),
                month_download: row.get::<_, i64>(2)?.max(0),
                total_upload: row.get::<_, i64>(3)?.max(0),
                total_download: row.get::<_, i64>(4)?.max(0),
            },
        ))
    })?;
    let mut traffic = std::collections::BTreeMap::new();
    for row in rows {
        let (client, value) = row?;
        traffic.insert(client, value);
    }
    Ok(traffic)
}

fn read_custom_fields(
    connection: &Connection,
    sid: i64,
) -> Result<
    std::collections::BTreeMap<i64, std::collections::BTreeMap<String, String>>,
    rusqlite::Error,
> {
    let mut statement = connection
        .prepare("select client_id, ident, value from custom_fields where server_id = ?1")?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?.unwrap_or_default(),
        ))
    })?;
    let mut fields = std::collections::BTreeMap::new();
    for row in rows {
        let (client, ident, value) = row?;
        fields
            .entry(client)
            .or_insert_with(std::collections::BTreeMap::new)
            .insert(ident, value);
    }
    Ok(fields)
}

fn read_client_extras(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
) -> Result<HashMap<i64, ClientExtras>, rusqlite::Error> {
    let mut statement = tx.prepare(
        "select client_id, client_login_name, client_login_password, client_month_upload, \
         client_month_download, client_total_upload, client_total_download, client_lastip, \
         org_client_id from clients where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            ClientExtras {
                login_name: row.get(1)?,
                login_password: row.get(2)?,
                month_upload: row.get(3)?,
                month_download: row.get(4)?,
                total_upload: row.get(5)?,
                total_download: row.get(6)?,
                lastip: row.get(7)?,
                org_client_id: row.get(8)?,
            },
        ))
    })?;
    rows.collect::<Result<_, _>>()
}

fn read_ban_extras(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
) -> Result<HashMap<i64, BanExtras>, rusqlite::Error> {
    let mut statement = tx.prepare(
        "select ban_id, ban_name, ban_invoker_uid, ban_invoker_name, ban_enforcements, \
         ban_hash, ban_mytsid, ban_lastnickname from bans where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            BanExtras {
                name: row.get(1)?,
                invoker_uid: row.get(2)?,
                invoker_name: row.get(3)?,
                enforcements: row.get(4)?,
                hash: row.get(5)?,
                mytsid: row.get(6)?,
                lastnickname: row.get(7)?,
            },
        ))
    })?;
    rows.collect::<Result<_, _>>()
}

fn read_token_extras(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
) -> Result<HashMap<String, TokenExtras>, rusqlite::Error> {
    let mut statement = tx.prepare(
        "select token_key, token_customset, token_from_client_id from tokens where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, String>(0)?,
            TokenExtras {
                customset: row.get(1)?,
                from_client_id: row.get(2)?,
            },
        ))
    })?;
    rows.collect::<Result<_, _>>()
}

fn read_message_extras(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
) -> Result<HashMap<i64, MessageExtras>, rusqlite::Error> {
    let mut statement = tx.prepare(
        "select message_id, message_from_client_id, message_from_client_uid from messages \
         where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            MessageExtras {
                from_client_id: row.get(1)?,
                from_uid: row.get(2)?,
            },
        ))
    })?;
    rows.collect::<Result<_, _>>()
}

type ComplaintKey = (i64, i64, i64, String);

fn read_complaint_hashes(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
) -> Result<HashMap<ComplaintKey, String>, rusqlite::Error> {
    let mut statement = tx.prepare(
        "select complain_from_client_id, complain_to_client_id, complain_timestamp, \
         complain_message, complain_hash from complains where server_id = ?1",
    )?;
    let rows = statement.query_map([sid], |row| {
        Ok((
            (
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ),
            row.get::<_, String>(4)?,
        ))
    })?;
    rows.collect::<Result<_, _>>()
}

fn write_server(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    server: &Stored,
    instance: bool,
) -> Result<(), rusqlite::Error> {
    // Read the fields this server does not model before replacing the rows, so
    // a switch back keeps the official client login, traffic counters, ban
    // metadata, token custom sets and message senders.
    let client_extras = read_client_extras(tx, sid)?;
    let ban_extras = read_ban_extras(tx, sid)?;
    let token_extras = read_token_extras(tx, sid)?;
    let message_extras = read_message_extras(tx, sid)?;
    let complaint_hashes = read_complaint_hashes(tx, sid)?;

    // Rows owned by one virtual server. Templates and query groups live at
    // `server_id = 0`; only the ones this store wrote are removed below.
    for table in [
        "channels",
        "clients",
        "group_server_to_client",
        "group_channel_to_client",
        "perm_server_group",
        "perm_channel_groups",
        "perm_channel",
        "perm_client",
        "tokens",
        "bans",
        "messages",
        "complains",
        "temporary_passwords",
        "custom_fields",
    ] {
        tx.execute(&format!("delete from {table} where server_id = ?1"), [sid])?;
    }
    // API-key ids are globally unique. The first server owns the instance
    // keys (`server_id = 0`) too; remove them before re-inserting the state's
    // keys, or an imported instance key collides with its own reinsertion.
    tx.execute("delete from api_keys where server_id = ?1", [sid])?;
    if instance {
        tx.execute("delete from api_keys where server_id = 0", [])?;
    }
    tx.execute("delete from groups_server where server_id = ?1", [sid])?;
    tx.execute("delete from groups_channel where server_id = ?1", [sid])?;
    for group in server
        .server_groups
        .iter()
        .filter(|group| instance && group.kind != 1)
    {
        tx.execute(
            "delete from groups_server where server_id = 0 and group_id = ?1",
            [group.id as i64],
        )?;
        delete_group_permissions(tx, "perm_server_group", 0, group.id)?;
    }
    for group in server
        .channel_groups
        .iter()
        .filter(|group| instance && group.kind != 1)
    {
        tx.execute(
            "delete from groups_channel where server_id = 0 and group_id = ?1",
            [group.id as i64],
        )?;
        delete_group_permissions(tx, "perm_channel_groups", 0, group.id)?;
    }

    // `servers` has one row per virtual server. Keep its port: the port this
    // process binds is an ini/argument, not part of the stored world.
    let existing_port: Option<i64> = {
        let mut statement = tx.prepare("select server_port from servers where server_id = ?1")?;
        let mut rows = statement.query_map([sid], |row| row.get(0))?;
        rows.next().transpose()?
    };
    tx.execute(
        "insert or ignore into servers (server_id, server_port, server_autostart, \
         server_machine_id, server_month_upload, server_month_download, \
         server_total_upload, server_total_download) \
         values (?1, ?2, 1, '', 0, 0, 0, 0)",
        rusqlite::params![sid, existing_port.unwrap_or(9987)],
    )?;
    tx.execute(
        "update servers set server_machine_id = ?2 where server_id = ?1",
        rusqlite::params![sid, server.settings.machine_id],
    )?;
    if server.settings.voice_port > 0 {
        tx.execute(
            "update servers set server_port = ?2 where server_id = ?1",
            rusqlite::params![sid, server.settings.voice_port as i64],
        )?;
    }

    let server_group_map = export_server_group_map(server);
    let channel_group_map = export_channel_group_map(server);
    write_properties(tx, sid, server, &server_group_map, &channel_group_map)?;
    let channel_map = channel_id_map(tx, server)?;
    let channel_orders = channel_orders(server, &channel_map);
    write_channels(tx, sid, server, &channel_map, &channel_orders)?;
    write_server_groups(tx, sid, server, &server_group_map, instance)?;
    write_channel_groups(tx, sid, server, &channel_group_map, instance)?;
    write_clients(
        tx,
        sid,
        server,
        &channel_map,
        &server_group_map,
        &channel_group_map,
        &client_extras,
        &server.query_logins,
    )?;
    write_custom_fields(tx, sid, server)?;

    for token in &server.tokens {
        let (group, channel_group) = if token.token_type == 1 {
            (
                0,
                *channel_group_map
                    .get(&token.channel_group)
                    .unwrap_or(&token.channel_group),
            )
        } else {
            (
                *server_group_map.get(&token.group).unwrap_or(&token.group),
                0,
            )
        };
        let extras = token_extras.get(&token.token).cloned().unwrap_or_default();
        tx.execute(
            "insert into tokens (server_id, token_key, token_type, token_id1, token_id2, \
             token_created, token_description, token_customset, token_from_client_id) \
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                sid,
                token.token,
                i64::from(token.token_type),
                i64::try_from(if token.token_type == 1 {
                    channel_group
                } else {
                    group
                })
                .unwrap_or(i64::MAX),
                i64::try_from(if token.token_type == 1 {
                    *channel_map.get(&token.channel).unwrap_or(&token.channel)
                } else {
                    0
                })
                .unwrap_or(i64::MAX),
                token.created_at,
                token.description,
                extras.customset,
                extras.from_client_id,
            ],
        )?;
    }

    for ban in &server.bans {
        let invoker = server
            .clients
            .iter()
            .find(|client| client.database_id == ban.creator);
        let length = if ban.expires_at > 0 {
            (ban.expires_at - ban.created_at).max(0)
        } else {
            0
        };
        let extras = ban_extras
            .get(&(ban.id as i64))
            .cloned()
            .unwrap_or_default();
        let invoker_uid = if extras.invoker_uid.is_empty() {
            invoker
                .map(|client| client.uid.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            extras.invoker_uid
        };
        let invoker_name = if extras.invoker_name.is_empty() {
            invoker
                .map(|client| client.nickname.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            extras.invoker_name
        };
        tx.execute(
            "insert into bans (ban_id, server_id, ban_ip, ban_name, ban_uid, ban_timestamp, \
             ban_length, ban_invoker_client_id, ban_invoker_uid, ban_invoker_name, ban_reason, \
             ban_enforcements, ban_hash, ban_mytsid, ban_lastnickname) \
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            rusqlite::params![
                ban.id as i64,
                sid,
                ban.ip,
                if extras.name.is_empty() {
                    ban.nickname.clone()
                } else {
                    extras.name
                },
                ban.uid,
                ban.created_at,
                length,
                ban.creator,
                invoker_uid,
                invoker_name,
                ban.reason,
                extras.enforcements.unwrap_or(0),
                extras.hash,
                extras.mytsid,
                extras.lastnickname,
            ],
        )?;
    }

    for message in &server.messages {
        let recipient = server
            .clients
            .iter()
            .find(|client| client.uid == message.uid)
            .map(|client| client.database_id)
            .unwrap_or(0);
        let extras = message_extras
            .get(&(message.id as i64))
            .cloned()
            .unwrap_or_default();
        tx.execute(
            "insert into messages (message_id, server_id, message_from_client_id, \
             message_from_client_uid, message_to_client_id, message_subject, message_msg, \
             message_timestamp, message_flag_read) \
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                message.id as i64,
                sid,
                extras.from_client_id,
                extras.from_uid,
                recipient,
                message.subject,
                message.message,
                message.timestamp,
                if message.read { 1 } else { 0 },
            ],
        )?;
    }

    for complaint in &server.complaints {
        let key = (
            complaint.from,
            complaint.target,
            complaint.timestamp,
            complaint.message.clone(),
        );
        let hash = complaint_hashes.get(&key).cloned().unwrap_or_default();
        tx.execute(
            "insert into complains (server_id, complain_from_client_id, complain_to_client_id, \
             complain_message, complain_timestamp, complain_hash) \
             values (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                sid,
                complaint.from,
                complaint.target,
                complaint.message,
                complaint.timestamp,
                hash,
            ],
        )?;
    }

    for password in &server.temp_passwords {
        use base64::Engine;
        use base64::prelude::BASE64_STANDARD;
        use sha1::{Digest, Sha1};
        let hash = BASE64_STANDARD.encode(Sha1::digest(password.password.as_bytes()));
        tx.execute(
            "insert into temporary_passwords (server_id, temporary_password_hash, \
             temporary_password_plaintext, temporary_password_creator_id, \
             temporary_password_start_timestamp, temporary_password_end_timestamp, \
             temporary_password_channel_id, temporary_password_channel_password, \
             temporary_password_description) \
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', ?8)",
            rusqlite::params![
                sid,
                hash,
                password.password,
                password.creator,
                password.start,
                password.end,
                *channel_map
                    .get(&password.channel)
                    .unwrap_or(&password.channel) as i64,
                password.description,
            ],
        )?;
    }
    for key in &server.api_keys {
        tx.execute(
            "insert into api_keys (api_key_id, server_id, api_key_hash, api_key_owner_dbid, \
             api_key_scope, api_key_created_at, api_key_expires_at) \
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                key.id as i64,
                sid,
                key.hash,
                key.owner,
                key.scope_bits() as i64,
                key.created_at,
                key.expires_at,
            ],
        )?;
    }
    Ok(())
}

fn delete_group_permissions(
    tx: &rusqlite::Transaction<'_>,
    table: &str,
    sid: i64,
    group: u64,
) -> Result<(), rusqlite::Error> {
    tx.execute(
        &format!("delete from {table} where server_id = ?1 and id1 = ?2"),
        [sid, group as i64],
    )?;
    Ok(())
}

fn write_properties(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    server: &Stored,
    server_group_map: &HashMap<u64, u64>,
    channel_group_map: &HashMap<u64, u64>,
) -> Result<(), rusqlite::Error> {
    let settings = &server.settings;
    set_property(tx, sid, "virtualserver_name", &server.name)?;
    set_property(
        tx,
        sid,
        "virtualserver_welcomemessage",
        &server.welcome_message,
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_maxclients",
        &server.max_clients.to_string(),
    )?;
    // `server.password` is already the official salted hash; write it back
    // unchanged so a stock server started on this database keeps the same
    // password. An old JSON state was converted on load.
    set_property(tx, sid, "virtualserver_password", &server.password)?;
    set_property(
        tx,
        sid,
        "virtualserver_flag_password",
        if server.password.is_empty() { "0" } else { "1" },
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_default_server_group",
        &server_group_map
            .get(&settings.default_server_group)
            .unwrap_or(&settings.default_server_group)
            .to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_default_channel_group",
        &channel_group_map
            .get(&settings.default_channel_group)
            .unwrap_or(&settings.default_channel_group)
            .to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_default_channel_admin_group",
        &channel_group_map
            .get(&settings.default_channel_admin_group)
            .unwrap_or(&settings.default_channel_admin_group)
            .to_string(),
    )?;
    set_property(tx, sid, "virtualserver_hostmessage", &settings.hostmessage)?;
    set_property(
        tx,
        sid,
        "virtualserver_hostmessage_mode",
        &settings.hostmessage_mode.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_hostbanner_url",
        &settings.hostbanner_url,
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_hostbanner_gfx_url",
        &settings.hostbanner_gfx_url,
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_hostbanner_gfx_interval",
        &settings.hostbanner_gfx_interval.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_hostbanner_mode",
        &settings.hostbanner_mode.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_hostbutton_tooltip",
        &settings.hostbutton_tooltip,
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_hostbutton_url",
        &settings.hostbutton_url,
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_hostbutton_gfx_url",
        &settings.hostbutton_gfx_url,
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_icon_id",
        &settings.icon_id.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_reserved_slots",
        &settings.reserved_slots.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_name_phonetic",
        &settings.name_phonetic,
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_max_download_total_bandwidth",
        &settings.max_download_bandwidth_total.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_max_upload_total_bandwidth",
        &settings.max_upload_bandwidth_total.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_download_quota",
        &settings.download_quota.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_upload_quota",
        &settings.upload_quota.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_antiflood_points_tick_reduce",
        &settings.antiflood_points_tick_reduce.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_antiflood_points_to_command_block",
        &settings.antiflood_points_to_command_block.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_antiflood_points_to_ip_block",
        &settings.antiflood_points_to_ip_block.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_codec_encryption_mode",
        &settings.codec_encryption_mode.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_needed_identity_security_level",
        &settings.needed_identity_security_level.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_complain_autoban_count",
        &settings.complain_autoban_count.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_complain_autoban_time",
        &settings.complain_autoban_time.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_complain_remove_time",
        &settings.complain_remove_time.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_min_clients_in_channel_before_forced_silence",
        &settings
            .min_clients_in_channel_before_forced_silence
            .to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_priority_speaker_dimm_modificator",
        &settings.priority_speaker_dimm_modificator.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_channel_temp_delete_delay_default",
        &settings.channel_temp_delete_delay_default.to_string(),
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_weblist_enabled",
        if settings.weblist_enabled { "1" } else { "0" },
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_autostart",
        if settings.autostart { "1" } else { "0" },
    )?;
    set_property(
        tx,
        sid,
        "virtualserver_min_client_version",
        &settings.min_client_version.to_string(),
    )?;
    set_property(tx, sid, "virtualserver_machine_id", &settings.machine_id)?;
    for (name, enabled) in [
        ("virtualserver_log_client", settings.log_client),
        ("virtualserver_log_query", settings.log_query),
        ("virtualserver_log_channel", settings.log_channel),
        ("virtualserver_log_permissions", settings.log_permissions),
        ("virtualserver_log_server", settings.log_server),
        ("virtualserver_log_filetransfer", settings.log_filetransfer),
    ] {
        set_property(tx, sid, name, if enabled { "1" } else { "0" })?;
    }
    // The private key is what makes the UID survive a switch back to the
    // official server. Write both; the UID is derived from the key.
    set_property(tx, sid, "virtualserver_keypair", &server.identity)?;
    if let Ok(key) = tsproto_types::crypto::EccKeyPrivP256::from_ts(&server.identity) {
        set_property(
            tx,
            sid,
            "virtualserver_unique_identifier",
            &key.to_pub().get_uid(),
        )?;
    }
    Ok(())
}

fn set_property(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    ident: &str,
    value: &str,
) -> Result<(), rusqlite::Error> {
    let changed = tx.execute(
        "update server_properties set value = ?3 where server_id = ?1 and ident = ?2",
        rusqlite::params![sid, ident, value],
    )?;
    if changed == 0 {
        tx.execute(
            "insert into server_properties (server_id, id, ident, value) \
             values (?1, (select coalesce(max(id), 0) + 1 from server_properties), ?2, ?3)",
            rusqlite::params![sid, ident, value],
        )?;
    }
    Ok(())
}

fn channel_property_exists(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    channel: i64,
    ident: &str,
) -> Result<bool, rusqlite::Error> {
    let mut statement = tx.prepare(
        "select 1 from channel_properties where server_id = ?1 and id = ?2 and ident = ?3 limit 1",
    )?;
    let mut rows = statement.query(rusqlite::params![sid, channel, ident])?;
    Ok(rows.next()?.is_some())
}

fn channel_uuid(sid: i64, id: u64) -> String {
    // Stable across writes: the official server uses this to recognise a channel
    // in snapshots, so regenerating it every save would churn that identity.
    let hash = (sid as u64).wrapping_mul(1_000_003).wrapping_add(id);
    format!(
        "{:08x}-{:04x}-4{:03x}-a{:03x}-{:012x}",
        sid as u32,
        (id & 0xffff) as u16,
        ((hash >> 16) & 0xfff) as u32,
        (hash & 0xfff) as u32,
        hash & 0xffffffffffff
    )
}

fn channel_orders(server: &Stored, channel_map: &HashMap<u64, u64>) -> HashMap<u64, u64> {
    // The official server treats `channel_order` as the id of the previous
    // sibling, not a sort index. Walk the same linked list the client sees and
    // write the exported ids, so a migrated database keeps its order. A stale
    // hint is normalized by `ordered_sibling_ids`, which appends the channels
    // the chain did not reach.
    let channels: std::collections::BTreeMap<u64, crate::world::Channel> = server
        .channels
        .iter()
        .cloned()
        .map(|channel| (channel.id, crate::world::Channel::from(channel)))
        .collect();
    let parents: std::collections::BTreeSet<u64> = server
        .channels
        .iter()
        .map(|channel| channel.parent)
        .collect();
    let mut orders = HashMap::new();
    for parent in parents {
        let mut previous = 0;
        for id in crate::world::State::ordered_sibling_ids(&channels, parent) {
            let exported = channel_map[&id];
            orders.insert(id, previous);
            previous = exported;
        }
    }
    orders
}

fn write_channels(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    server: &Stored,
    channel_map: &HashMap<u64, u64>,
    channel_orders: &HashMap<u64, u64>,
) -> Result<(), rusqlite::Error> {
    for channel in &server.channels {
        let id = channel_map[&channel.id];
        let parent = if channel.parent == 0 {
            0
        } else {
            *channel_map.get(&channel.parent).unwrap_or(&channel.parent)
        };
        tx.execute(
            "insert into channels (channel_id, channel_parent_id, server_id, org_channel_id) \
             values (?1, ?2, ?3, NULL)",
            rusqlite::params![id as i64, parent as i64, sid],
        )?;
        let values = [
            ("channel_name", channel.name.clone()),
            ("channel_topic", channel.topic.clone()),
            ("channel_description", channel.description.clone()),
            (
                "channel_order",
                channel_orders
                    .get(&channel.id)
                    .copied()
                    .unwrap_or(0)
                    .to_string(),
            ),
            ("channel_codec", channel.codec.to_string()),
            ("channel_codec_quality", channel.codec_quality.to_string()),
            (
                "channel_codec_is_unencrypted",
                if channel.is_unencrypted { "1" } else { "0" }.to_string(),
            ),
            ("channel_maxclients", channel.max_clients.to_string()),
            (
                "channel_maxfamilyclients",
                channel.max_family_clients.to_string(),
            ),
            (
                "channel_needed_talk_power",
                channel.needed_talk_power.to_string(),
            ),
            (
                "channel_flag_default",
                if channel.is_default { "1" } else { "0" }.to_string(),
            ),
            (
                "channel_flag_permanent",
                if channel.is_permanent { "1" } else { "0" }.to_string(),
            ),
            (
                "channel_flag_semi_permanent",
                if channel.is_semi { "1" } else { "0" }.to_string(),
            ),
            (
                "channel_flag_password",
                if channel.has_password { "1" } else { "0" }.to_string(),
            ),
            ("channel_password", channel.password.clone()),
            ("channel_delete_delay", channel.delete_delay.to_string()),
            ("channel_name_phonetic", channel.name_phonetic.clone()),
            // The official loader requires these; omitting any of them makes it
            // abort while loading the virtual server rather than report a bad
            // row.
            (
                "channel_filepath",
                if channel.filepath.is_empty() {
                    format!("files/virtualserver_{sid}/channel_{id}")
                } else {
                    channel.filepath.clone()
                },
            ),
            (
                "channel_flag_maxclients_unlimited",
                if channel.max_clients < 0 { "1" } else { "0" }.to_string(),
            ),
            (
                "channel_flag_maxfamilyclients_unlimited",
                if channel.max_family_clients < 0 {
                    "1"
                } else {
                    "0"
                }
                .to_string(),
            ),
        ];
        for (ident, value) in values {
            set_channel_property(tx, sid, id as i64, ident, &value)?;
        }
        // The official identifier and the channel's encryption/banner/salt
        // properties belong to the official server. Keep them when they exist;
        // only a channel this server created needs a fresh identifier.
        if !channel_property_exists(tx, sid, id as i64, "channel_unique_identifier")? {
            let identifier = if channel.unique_identifier.is_empty() {
                channel_uuid(sid, id)
            } else {
                channel.unique_identifier.clone()
            };
            set_channel_property(tx, sid, id as i64, "channel_unique_identifier", &identifier)?;
        }
        for &(permid, value, negated, skip) in &channel.permissions {
            let Some(name) = permission_name(permid) else {
                continue;
            };
            tx.execute(
                "insert into perm_channel (server_id, id1, id2, perm_id, perm_value, perm_negated, perm_skip) \
                 values (?1, ?2, 0, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    sid,
                    id as i64,
                    name,
                    value,
                    if negated { 1 } else { 0 },
                    if skip { 1 } else { 0 },
                ],
            )?;
        }
    }
    // Properties of channels this server no longer has are dropped; unknown
    // properties on channels that still exist are kept, so data this server does
    // not model (banners, salts, custom keys) survives a switch back.
    let live: Vec<i64> = server
        .channels
        .iter()
        .map(|channel| channel_map[&channel.id] as i64)
        .collect();
    let mut statement =
        tx.prepare("select distinct id from channel_properties where server_id = ?1")?;
    let rows = statement.query_map([sid], |row| row.get::<_, i64>(0))?;
    let mut orphans = Vec::new();
    for row in rows {
        let id = row?;
        if !live.contains(&id) {
            orphans.push(id);
        }
    }
    drop(statement);
    for id in orphans {
        tx.execute(
            "delete from channel_properties where server_id = ?1 and id = ?2",
            rusqlite::params![sid, id],
        )?;
    }
    Ok(())
}

fn set_channel_property(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    channel: i64,
    ident: &str,
    value: &str,
) -> Result<(), rusqlite::Error> {
    tx.execute(
        "delete from channel_properties where server_id = ?1 and id = ?2 and ident = ?3",
        rusqlite::params![sid, channel, ident],
    )?;
    tx.execute(
        "insert into channel_properties (server_id, id, ident, value) values (?1, ?2, ?3, ?4)",
        rusqlite::params![sid, channel, ident, value],
    )?;
    Ok(())
}

fn channel_id_map(
    tx: &rusqlite::Transaction<'_>,
    server: &Stored,
) -> Result<HashMap<u64, u64>, rusqlite::Error> {
    // Channel ids are globally unique in the official schema: two virtual
    // servers cannot both own cid 1. Keep an id when it is free, otherwise move
    // it to the next free number. A later import reads the moved id, so the
    // mapping is stable after the first write.
    let mut used = HashSet::new();
    {
        let mut statement = tx.prepare("select channel_id from channels")?;
        let rows = statement.query_map([], |row| row.get::<_, i64>(0))?;
        for row in rows {
            used.insert(row?);
        }
    }
    let mut next = used.iter().copied().max().unwrap_or(0) + 1;
    let mut map = HashMap::new();
    for channel in &server.channels {
        let id = channel.id as i64;
        let mapped = if used.contains(&id) {
            while used.contains(&next) {
                next += 1;
            }
            let mapped = next as u64;
            next += 1;
            mapped
        } else {
            id as u64
        };
        used.insert(mapped as i64);
        map.insert(channel.id, mapped);
    }
    Ok(map)
}

fn export_server_group_map(server: &Stored) -> HashMap<u64, u64> {
    let mut map = HashMap::new();
    for group in &server.server_groups {
        // The three stock regular groups get their official ids back, so tools
        // and scripts that expect 211/212/213 keep working. Groups this server
        // created keep their own id.
        let id = if group.kind == 1 {
            match group.name.as_str() {
                "Server Admin" => 211,
                "Normal" => 212,
                "Guest" => 213,
                _ => group.id,
            }
        } else {
            group.id
        };
        map.insert(group.id, id);
    }
    map
}

fn export_channel_group_map(server: &Stored) -> HashMap<u64, u64> {
    let mut map = HashMap::new();
    for group in &server.channel_groups {
        let id = if group.kind == 1 {
            match group.name.as_str() {
                "Channel Admin" => 199,
                "Operator" => 200,
                "Voice" => 201,
                "Guest" => 202,
                _ => group.id,
            }
        } else {
            group.id
        };
        map.insert(group.id, id);
    }
    map
}

fn write_custom_fields(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    server: &Stored,
) -> Result<(), rusqlite::Error> {
    for (client, fields) in &server.custom_fields {
        for (ident, value) in fields {
            tx.execute(
                "insert or replace into custom_fields (server_id, client_id, ident, value) \
                 values (?1, ?2, ?3, ?4)",
                rusqlite::params![sid, client, ident, value],
            )?;
        }
    }
    Ok(())
}

fn write_server_groups(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    server: &Stored,
    map: &HashMap<u64, u64>,
    instance: bool,
) -> Result<(), rusqlite::Error> {
    for group in &server.server_groups {
        if !instance && group.kind != 1 {
            continue;
        }
        let group_id = map[&group.id];
        let group_sid = if group.kind == 1 { sid } else { 0 };
        let org = if group.kind == 1 {
            template_id(tx, "groups_server", &group.name)?
        } else {
            None
        };
        tx.execute(
            "insert into groups_server (group_id, server_id, name, type, org_group_id) \
             values (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                group_id as i64,
                group_sid,
                group.name,
                group.kind as i64,
                org
            ],
        )?;
        for &(permid, value, negated, skip) in &group.permissions {
            let Some(name) = permission_name(permid) else {
                continue;
            };
            tx.execute(
                "insert into perm_server_group (server_id, id1, id2, perm_id, perm_value, perm_negated, perm_skip) \
                 values (?1, ?2, 0, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    group_sid,
                    // The mapped official id, not the internal one: the row has
                    // to point at the group this export just wrote, and the two
                    // differ whenever a group moved off a taken id. Writing the
                    // internal id left a re-import with no grants for that
                    // group.
                    group_id as i64,
                    name,
                    value,
                    if negated { 1 } else { 0 },
                    if skip { 1 } else { 0 },
                ],
            )?;
        }
    }
    Ok(())
}

fn write_channel_groups(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    server: &Stored,
    map: &HashMap<u64, u64>,
    instance: bool,
) -> Result<(), rusqlite::Error> {
    for group in &server.channel_groups {
        if !instance && group.kind != 1 {
            continue;
        }
        let group_id = map[&group.id];
        let group_sid = if group.kind == 1 { sid } else { 0 };
        let org = if group.kind == 1 {
            template_id(tx, "groups_channel", &group.name)?
        } else {
            None
        };
        tx.execute(
            "insert into groups_channel (group_id, server_id, name, type, org_group_id) \
             values (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                group_id as i64,
                group_sid,
                group.name,
                group.kind as i64,
                org
            ],
        )?;
        for &(permid, value, negated, skip) in &group.permissions {
            let Some(name) = permission_name(permid) else {
                continue;
            };
            tx.execute(
                "insert into perm_channel_groups (server_id, id1, id2, perm_id, perm_value, perm_negated, perm_skip) \
                 values (?1, ?2, 0, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    group_sid,
                    group_id as i64,
                    name,
                    value,
                    if negated { 1 } else { 0 },
                    if skip { 1 } else { 0 },
                ],
            )?;
        }
    }
    Ok(())
}

fn template_id(
    tx: &rusqlite::Transaction<'_>,
    table: &str,
    name: &str,
) -> Result<Option<i64>, rusqlite::Error> {
    let mut statement = tx.prepare(&format!(
        "select group_id from {table} where server_id = 0 and type = 0 and name = ?1 \
         order by group_id limit 1"
    ))?;
    let mut rows = statement.query_map([name], |row| row.get::<_, i64>(0))?;
    rows.next().transpose()
}

#[allow(clippy::too_many_arguments)]
fn write_clients(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    server: &Stored,
    channel_map: &HashMap<u64, u64>,
    server_group_map: &HashMap<u64, u64>,
    channel_group_map: &HashMap<u64, u64>,
    extras: &HashMap<i64, ClientExtras>,
    query_logins: &[crate::store::StoredQueryLogin],
) -> Result<(), rusqlite::Error> {
    let default_channel = server
        .channels
        .iter()
        .find(|channel| channel.is_default)
        .map(|channel| *channel_map.get(&channel.id).unwrap_or(&channel.id))
        .unwrap_or(1);
    for client in &server.clients {
        let keep = extras.get(&client.database_id).cloned().unwrap_or_default();
        let traffic = server
            .client_traffic
            .get(&client.database_id)
            .cloned()
            .unwrap_or_default();
        let login = query_logins
            .iter()
            .find(|login| login.database_id == client.database_id);
        let login_name = login.map(|login| login.name.clone());
        let login_password = login.map(|login| {
            if login.hashed {
                login.password.clone()
            } else {
                crate::store::password_hash(&login.password)
            }
        });
        tx.execute(
            "insert into clients (client_id, server_id, client_unique_id, client_nickname, \
             client_login_name, client_login_password, client_lastconnected, \
             client_totalconnections, client_month_upload, client_month_download, \
             client_total_upload, client_total_download, client_lastip, org_client_id) \
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            rusqlite::params![
                client.database_id,
                sid,
                client.uid,
                client.nickname,
                login_name,
                login_password,
                client.last_connected,
                client.total_connections as i64,
                traffic.month_upload,
                traffic.month_download,
                traffic.total_upload,
                traffic.total_download,
                keep.lastip,
                keep.org_client_id,
            ],
        )?;
        for (ident, value) in [
            ("client_description", client.description.clone()),
            ("client_icon_id", client.icon_id.to_string()),
            ("client_nickname_phonetic", client.name_phonetic.clone()),
            ("client_type", "0".to_string()),
        ] {
            set_client_property(tx, sid, client.database_id, ident, &value)?;
        }
        // The base is a custom property, not a stock column. An empty base is
        // written as removal so a rename that cleared it cannot leave the old
        // value behind for the next import.
        if client.base_nickname.is_empty() {
            delete_client_property(tx, sid, client.database_id, BASE_NICKNAME_PROPERTY)?;
        } else {
            set_client_property(
                tx,
                sid,
                client.database_id,
                BASE_NICKNAME_PROPERTY,
                &client.base_nickname,
            )?;
        }
        for group in &client.server_groups {
            tx.execute(
                "insert into group_server_to_client (group_id, server_id, id1, id2) values (?1, ?2, ?3, 0)",
                rusqlite::params![
                    *server_group_map.get(group).unwrap_or(group) as i64,
                    sid,
                    client.database_id
                ],
            )?;
        }
        if client.channel_group != 0 {
            tx.execute(
                "insert into group_channel_to_client (group_id, server_id, id1, id2) \
                 values (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    *channel_group_map
                        .get(&client.channel_group)
                        .unwrap_or(&client.channel_group) as i64,
                    sid,
                    client.database_id,
                    default_channel as i64,
                ],
            )?;
        }
        for &(permid, value, negated, skip) in &client.permissions {
            let Some(name) = permission_name(permid) else {
                continue;
            };
            tx.execute(
                "insert into perm_client (server_id, id1, id2, perm_id, perm_value, perm_negated, perm_skip) \
                 values (?1, ?2, 0, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    sid,
                    client.database_id,
                    name,
                    value,
                    if negated { 1 } else { 0 },
                    if skip { 1 } else { 0 },
                ],
            )?;
        }
    }
    let live: Vec<i64> = server
        .clients
        .iter()
        .map(|client| client.database_id)
        .collect();
    let mut statement =
        tx.prepare("select distinct id from client_properties where server_id = ?1")?;
    let rows = statement.query_map([sid], |row| row.get::<_, i64>(0))?;
    let mut orphans = Vec::new();
    for row in rows {
        let id = row?;
        if !live.contains(&id) {
            orphans.push(id);
        }
    }
    drop(statement);
    for id in orphans {
        tx.execute(
            "delete from client_properties where server_id = ?1 and id = ?2",
            rusqlite::params![sid, id],
        )?;
    }
    Ok(())
}

fn set_client_property(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    client: i64,
    ident: &str,
    value: &str,
) -> Result<(), rusqlite::Error> {
    tx.execute(
        "delete from client_properties where server_id = ?1 and id = ?2 and ident = ?3",
        rusqlite::params![sid, client, ident],
    )?;
    tx.execute(
        "insert into client_properties (server_id, id, ident, value) values (?1, ?2, ?3, ?4)",
        rusqlite::params![sid, client, ident, value],
    )?;
    Ok(())
}

fn delete_client_property(
    tx: &rusqlite::Transaction<'_>,
    sid: i64,
    client: i64,
    ident: &str,
) -> Result<(), rusqlite::Error> {
    tx.execute(
        "delete from client_properties where server_id = ?1 and id = ?2 and ident = ?3",
        rusqlite::params![sid, client, ident],
    )?;
    Ok(())
}

fn permission_name(permid: u32) -> Option<String> {
    if permid >= crate::world::GRANT_POWER_BASE {
        crate::world::grant_power_name(permid)
    } else {
        let name = crate::permissions::name(permid);
        if name == "unknown" {
            None
        } else {
            Some(name.to_string())
        }
    }
}

/// Point this server's id-based file tree at the official paths.
///
/// An official default channel is often not id 1; import remaps it to 1 so a
/// joining client lands there, but the files still live under the old
/// `channel_<id>` directory. A symlink makes both sides see the same tree; the
/// database keeps the original `channel_filepath`, so switching back to the
/// official server also keeps working.
pub fn reconcile_files(stored: &Stored, base: &Path) {
    #[cfg(unix)]
    for channel in &stored.channels {
        if channel.filepath.is_empty() {
            continue;
        }
        let relative = channel
            .filepath
            .strip_prefix("files/")
            .unwrap_or(&channel.filepath);
        let source = base.join(relative);
        let desired = base
            .join("virtualserver_1")
            .join(format!("channel_{}", channel.id));
        if source == desired || !source.exists() || desired.exists() {
            continue;
        }
        if let Some(parent) = desired.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::os::unix::fs::symlink(&source, &desired) {
            log::warn!(
                "could not link {} to {}: {error}",
                desired.display(),
                source.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exporting must keep the linked-list order, not renumber the channels
    /// by id. A migrated database that was sorted by id once already had its
    /// Docker order overwritten.
    #[test]
    fn exported_channel_orders_keep_the_previous_sibling_chain() {
        fn stored(id: u64, order: u64) -> crate::store::StoredChannel {
            let mut channel = crate::world::Channel::default_channel();
            channel.id = id;
            channel.parent = 0;
            channel.order = order;
            channel.is_default = false;
            crate::store::StoredChannel::from(&channel)
        }
        let mut server = Stored::fresh(0);
        server.channels = [
            stored(1, 53),
            stored(29, 1),
            stored(30, 29),
            stored(53, 65),
            stored(55, 60),
            stored(57, 30),
            stored(58, 59),
            stored(59, 61),
            stored(60, 57),
            stored(61, 55),
            stored(65, 0),
            stored(67, 58),
        ]
        .into_iter()
        .collect();
        let map: HashMap<u64, u64> = server.channels.iter().map(|c| (c.id, c.id)).collect();
        let orders = channel_orders(&server, &map);
        assert_eq!(orders[&65], 0);
        assert_eq!(orders[&53], 65);
        assert_eq!(orders[&1], 53);
        assert_eq!(orders[&29], 1);
        assert_eq!(orders[&67], 58);
    }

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
