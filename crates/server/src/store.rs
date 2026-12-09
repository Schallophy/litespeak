//! What the server remembers between restarts.
//!
//! Without this, a restart is a different server: every channel someone built is
//! gone, every identity the server saw is forgotten, and the server's own UID
//! changes. That is not a missing feature, it is a server that cannot be used for
//! real — so this is the first thing that had to exist.
//!
//! # What is stored
//!
//! Only what cannot be recreated: the server's identity, its settings, the
//! channel tree, and the client database (uid → database id, nickname, groups).
//! Live connections are *not* stored — a client is connected or it is not, and a
//! restart means everyone reconnects.
//!
//! # Format
//!
//! JSON, one file. A real TeamSpeak server uses SQLite, but nothing here needs
//! queries or concurrent writers, and a plain file can be read, diffed and
//! repaired by hand. `serde` is already a dependency of the workspace.
//!
//! Writes are whole-file and atomic (write to a temporary file, then rename), so
//! a crash mid-write leaves the previous state rather than a truncated one.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tsproto_types::crypto::EccKeyPrivP256;

use crate::world::{Channel, Group};

/// The on-disk form of a channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredChannel {
    pub id: u64,
    pub parent: u64,
    pub name: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub description: String,
    pub order: u64,
    #[serde(default = "default_codec")]
    pub codec: u32,
    #[serde(default = "default_codec_quality")]
    pub codec_quality: u32,
    /// Whether the channel asks for unencrypted voice in per-channel mode.
    #[serde(default = "yes")]
    pub is_unencrypted: bool,
    #[serde(default = "unlimited")]
    pub max_clients: i64,
    #[serde(default = "unlimited")]
    pub max_family_clients: i64,
    #[serde(default)]
    pub needed_talk_power: i32,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_private: bool,
    #[serde(default = "yes")]
    pub is_permanent: bool,
    /// The `channel_flag_semi_permanent` lifetime. Temporary channels have
    /// both this and `is_permanent` false.
    #[serde(default)]
    pub is_semi: bool,
    #[serde(default)]
    pub has_password: bool,
    /// The channel password, when one is set.
    ///
    /// Stored in the clear, like the server password: a TeamSpeak server has to
    /// compare what the client sends, and the protocol has no challenge for a
    /// channel. Keeping it here rather than in the live channel means a restart
    /// does not silently unlock every protected channel.
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub created_at: i64,
    /// How long a temporary channel survives after its last client leaves.
    #[serde(default)]
    pub delete_delay: u32,
    /// The phonetic spelling of the name, for screen readers.
    #[serde(default)]
    pub name_phonetic: String,
    /// The official `channel_filepath`, when the channel came from a database.
    /// The channel id may be remapped on import; keeping the original path is
    /// what lets the existing file tree keep working on both sides.
    #[serde(default)]
    pub filepath: String,
    /// The official `channel_unique_identifier`, when the channel came from a
    /// database.
    ///
    /// The desktop client keys its channel tree by this id. A made-up one makes
    /// the client order the tree by its own rules instead of the server's, so
    /// an imported channel keeps the identifier the official server gave it.
    #[serde(default)]
    pub unique_identifier: String,
    /// `permid -> (value, negated, skip)`.
    #[serde(default)]
    pub permissions: Vec<(u32, i32, bool, bool)>,
}

fn default_codec() -> u32 {
    5
}
fn default_codec_quality() -> u32 {
    10
}
fn unlimited() -> i64 {
    -1
}
fn yes() -> bool {
    true
}

impl From<&Channel> for StoredChannel {
    fn from(channel: &Channel) -> Self {
        Self {
            id: channel.id,
            parent: channel.parent,
            name: channel.name.clone(),
            topic: channel.topic.clone(),
            description: channel.description.clone(),
            order: channel.order,
            codec: channel.codec,
            codec_quality: channel.codec_quality,
            is_unencrypted: channel.is_unencrypted,
            max_clients: channel.max_clients,
            max_family_clients: channel.max_family_clients,
            needed_talk_power: channel.needed_talk_power,
            is_default: channel.is_default,
            is_private: channel.is_private,
            is_permanent: channel.is_permanent,
            is_semi: channel.is_semi,
            has_password: channel.has_password,
            password: channel.password.clone(),
            created_at: channel.created_at,
            delete_delay: channel.delete_delay,
            name_phonetic: channel.name_phonetic.clone(),
            filepath: String::new(),
            unique_identifier: channel.unique_identifier.clone(),
            permissions: channel
                .permissions
                .iter()
                .map(|(id, grant)| (*id, grant.value, grant.negated, grant.skip))
                .collect(),
        }
    }
}

impl From<StoredChannel> for Channel {
    fn from(stored: StoredChannel) -> Self {
        Self {
            id: stored.id,
            parent: stored.parent,
            name: stored.name,
            topic: stored.topic,
            description: stored.description,
            order: stored.order,
            codec: stored.codec,
            codec_quality: stored.codec_quality,
            is_unencrypted: stored.is_unencrypted,
            max_clients: stored.max_clients,
            max_family_clients: stored.max_family_clients,
            needed_talk_power: stored.needed_talk_power,
            is_default: stored.is_default,
            is_private: stored.is_private,
            is_permanent: stored.is_permanent,
            is_semi: stored.is_semi,
            has_password: stored.has_password,
            password: stored.password,
            created_at: stored.created_at,
            delete_delay: stored.delete_delay,
            name_phonetic: stored.name_phonetic,
            unique_identifier: stored.unique_identifier,
            forced_silence: false,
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

/// One row of the client database.
///
/// Keyed by uid: a client that reconnects is the same database row even though
/// its connection id is new. That is what makes groups and the nickname follow a
/// client across sessions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredClient {
    pub database_id: i64,
    pub uid: String,
    /// The name the server last assigned this account.
    ///
    /// A reconnect discovers itself by sending this value; a different request
    /// is a rename.
    pub nickname: String,
    /// The account's base name, from which every suffix is allocated.
    ///
    /// Separate from [`Self::nickname`]: the assigned name may be `Alice1`
    /// because another connection held `Alice`, but the base stays `Alice`.
    /// Reconnects prefer it, so the server never appends a suffix to an already
    /// suffixed name (`Alice11`). Empty on rows written before this field
    /// existed; those are treated as a rename/reconnect with the assigned name
    /// as the base until it is set explicitly.
    #[serde(default)]
    pub base_nickname: String,
    #[serde(default)]
    pub description: String,
    /// The client's icon id, or 0.
    #[serde(default)]
    pub icon_id: i64,
    /// The phonetic spelling of the nickname.
    #[serde(default)]
    pub name_phonetic: String,
    #[serde(default)]
    pub server_groups: Vec<u64>,
    #[serde(default)]
    pub channel_group: u64,
    #[serde(default)]
    pub first_connected: i64,
    #[serde(default)]
    pub last_connected: i64,
    #[serde(default)]
    pub total_connections: u64,
    /// Client-specific permissions, `permid -> (value, negated, skip)`.
    #[serde(default)]
    pub permissions: Vec<(u32, i32, bool, bool)>,
}

/// The on-disk form of a group.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredGroup {
    pub id: u64,
    pub name: String,
    pub kind: u32,
    #[serde(default)]
    pub icon_id: i64,
    /// `permid -> (value, negated, skip)`.
    #[serde(default)]
    pub permissions: Vec<(u32, i32, bool, bool)>,
}

impl From<&Group> for StoredGroup {
    fn from(group: &Group) -> Self {
        Self {
            id: group.id,
            name: group.name.to_string(),
            kind: group.kind,
            icon_id: group.icon_id,
            permissions: group
                .permissions
                .iter()
                .map(|(id, grant)| (*id, grant.value, grant.negated, grant.skip))
                .collect(),
        }
    }
}

/// An API key. The plaintext is returned once by `apikeyadd`; only the hash is
/// kept, matching the official database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredApiKey {
    pub id: u64,
    pub owner: i64,
    pub scope: String,
    /// The official `api_key_scope` bitmask: 1 read, 2 write, 4 manage. A stock
    /// database stores an integer here; the string is what the query protocol
    /// uses, so both are kept and either one can fill the other in.
    #[serde(default)]
    pub scope_bits: u32,
    pub hash: String,
    pub created_at: i64,
    /// 0 means no expiration.
    pub expires_at: i64,
}

impl StoredApiKey {
    /// The scope as the official integer, for the database column.
    pub fn scope_bits(&self) -> u32 {
        if self.scope_bits != 0 {
            self.scope_bits
        } else {
            scope_bits_for_name(&self.scope)
        }
    }
}

/// `read`, `write` and `manage` as the official bitmask.
pub fn scope_bits_for_name(name: &str) -> u32 {
    match name {
        "read" => 1,
        "write" => 2,
        "manage" => 4,
        _ => 0,
    }
}

/// The reverse, for a key imported from an official database.
pub fn scope_name_for_bits(bits: u32) -> &'static str {
    if bits & 4 != 0 {
        "manage"
    } else if bits & 2 != 0 {
        "write"
    } else {
        "read"
    }
}

/// Everything the server persists.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stored {
    /// Bumped when the shape changes, so an old file can be refused instead of
    /// half-read.
    pub format: u32,
    /// The server's identity, as the `to_ts` string the client also uses.
    pub identity: String,
    pub name: String,
    #[serde(default)]
    pub welcome_message: String,
    #[serde(default = "default_max_clients")]
    pub max_clients: u16,
    /// The server password, as the official schema stores it.
    ///
    /// Empty means no password. A non-empty value is
    /// `base64(SHA-1(base64(SHA-1(plaintext)) + keypair))` — the official
    /// salted form, so a stock server can be started on this database and the
    /// same password still works. A legacy JSON state wrote the plaintext
    /// here instead; `password_hashed` says which one this is.
    #[serde(default)]
    pub password: String,
    /// Whether `password` is already the official salted hash.
    ///
    /// `false` means a state written by an older build, which stored the
    /// plaintext; [`State::from_stored`] converts it once. The default is
    /// `false` because that is what such a file contains, while the official
    /// import and the snapshot deploy set it explicitly.
    #[serde(default)]
    pub password_hashed: bool,
    /// The instance-level file-transfer port, so a switch back to the official
    /// server advertises the port this one actually bound.
    #[serde(default = "default_ft_port")]
    pub filetransfer_port: u16,
    #[serde(default)]
    pub channels: Vec<StoredChannel>,
    #[serde(default)]
    pub clients: Vec<StoredClient>,
    #[serde(default)]
    pub server_groups: Vec<StoredGroup>,
    #[serde(default)]
    pub channel_groups: Vec<StoredGroup>,
    /// Privilege keys that have not been redeemed yet.
    #[serde(default)]
    pub tokens: Vec<StoredToken>,
    #[serde(default)]
    pub bans: Vec<StoredBan>,
    #[serde(default)]
    pub messages: Vec<StoredMessage>,
    #[serde(default)]
    pub complaints: Vec<StoredComplaint>,
    #[serde(default)]
    pub temp_passwords: Vec<StoredTempPassword>,
    #[serde(default = "one_u64")]
    pub next_message_id: u64,
    #[serde(default)]
    pub query_logins: Vec<StoredQueryLogin>,
    #[serde(default)]
    pub api_keys: Vec<StoredApiKey>,
    /// Arbitrary client custom fields: `cldbid -> ident -> value`.
    #[serde(default)]
    pub custom_fields: std::collections::BTreeMap<i64, std::collections::BTreeMap<String, String>>,
    /// Per-client traffic totals, keyed by client database id.
    #[serde(default)]
    pub client_traffic: std::collections::BTreeMap<i64, StoredTraffic>,
    #[serde(default = "one_u64")]
    pub next_api_key_id: u64,
    #[serde(default)]
    pub next_client_id: u16,
    #[serde(default = "one")]
    pub next_database_id: i64,
    #[serde(default = "two")]
    pub next_channel_id: u64,
    /// The rest of `serveredit`'s properties: host message, banner, flood
    /// limits, default groups. Kept as one object so a file written before a
    /// setting existed still loads, with that setting at its stock value.
    #[serde(default)]
    pub settings: crate::settings::ServerSettings,
    /// The other virtual servers on the instance.
    ///
    /// The file's own fields describe the *first* server, unchanged, so a build
    /// that only knows one server can still read a file this one wrote. The rest
    /// live here, each a complete server in the same shape.
    #[serde(default)]
    pub virtual_servers: Vec<StoredServer>,
}

/// One additional virtual server in a multi-server state file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredServer {
    pub id: u64,
    pub server: Stored,
}

fn default_max_clients() -> u16 {
    32
}
fn default_ft_port() -> u16 {
    30033
}
fn one() -> i64 {
    1
}
fn two() -> u64 {
    2
}
fn one_u64() -> u64 {
    1
}

/// A complaint one client filed against another.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredComplaint {
    pub target: i64,
    pub target_name: String,
    pub from: i64,
    pub from_name: String,
    pub message: String,
    pub timestamp: i64,
}

/// A temporary password with a validity window.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredTempPassword {
    pub password: String,
    pub description: String,
    pub channel: u64,
    pub start: i64,
    pub end: i64,
    /// The database id of whoever added it, so its author can delete it with
    /// `b_virtualserver_modify_temporary_passwords_own`. `0` for a query-added
    /// one, which has no database identity.
    #[serde(default)]
    pub creator: i64,
}

/// A privilege key (`token=…` on `clientinit`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredToken {
    pub token: String,
    pub description: String,
    /// The server group the token grants, or 0.
    pub group: u64,
    /// The channel group the token grants, or 0.
    pub channel_group: u64,
    /// The channel a channel-group token belongs to, or 0. The official
    /// database keeps this as `token_id2`; without it a channel-group token
    /// would round-trip into the wrong place.
    #[serde(default)]
    pub channel: u64,
    /// `tokentype`: 0 server group, 1 channel group.
    ///
    /// Kept rather than derived: a token that grants *both* ids is a channel
    /// token whose `group` is also set, and reporting it as a server token
    /// would point the client at the wrong list.
    #[serde(default)]
    pub token_type: u32,
    pub created_at: i64,
    /// 0 means unlimited.
    #[serde(default)]
    pub uses_left: u32,
}

/// Traffic accounting for one client database row.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredTraffic {
    #[serde(default)]
    pub month_upload: i64,
    #[serde(default)]
    pub month_download: i64,
    #[serde(default)]
    pub total_upload: i64,
    #[serde(default)]
    pub total_download: i64,
}

/// A ServerQuery login a client created for itself.
///
/// A regular client has no login name, so `clientsetserverquerylogin` mints one
/// and a password. Storing them here is what makes the login work on the query
/// port; without it the command would answer with a password that authenticates
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredQueryLogin {
    pub name: String,
    pub password: String,
    /// The client database id that owns it.
    pub database_id: i64,
    /// `password` is the official base64(SHA-1) hash rather than plaintext.
    /// Older JSON files can still carry plaintext, so both are accepted.
    #[serde(default)]
    pub hashed: bool,
}

/// An offline message, stored until its recipient connects.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMessage {
    pub id: u64,
    pub uid: String,
    pub subject: String,
    pub message: String,
    pub timestamp: i64,
    #[serde(default)]
    pub read: bool,
}

/// A ban entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredBan {
    pub id: u64,
    pub ip: String,
    pub uid: String,
    pub nickname: String,
    pub reason: String,
    pub created_at: i64,
    /// Unix seconds; 0 means permanent.
    pub expires_at: i64,
    /// The database id of whoever added the ban, so the author can lift it with
    /// `b_client_ban_delete_own` even without the broader delete power. `0` for
    /// a ban from a snapshot or the query, which has no database identity.
    #[serde(default)]
    pub creator: i64,
}

/// The default format version this build writes.
pub const FORMAT: u32 = 1;

impl Stored {
    /// A fresh server: one default channel, the stock groups, a new identity.
    pub fn fresh(port: u16) -> Self {
        let channel = Channel::default_channel();
        Self {
            format: FORMAT,
            identity: EccKeyPrivP256::create().to_ts(),
            name: "litespeak".to_string(),
            welcome_message:
                "Welcome to TeamSpeak, check [URL]www.teamspeak.com[/URL] for latest information"
                    .to_string(),
            max_clients: 32,
            password: String::new(),
            password_hashed: true,
            filetransfer_port: default_ft_port(),
            channels: vec![StoredChannel::from(&channel)],
            clients: Vec::new(),
            server_groups: crate::world::default_server_groups()
                .iter()
                .map(StoredGroup::from)
                .collect(),
            channel_groups: crate::world::default_channel_groups()
                .iter()
                .map(StoredGroup::from)
                .collect(),
            tokens: Vec::new(),
            bans: Vec::new(),
            messages: Vec::new(),
            complaints: Vec::new(),
            temp_passwords: Vec::new(),
            next_message_id: 1,
            query_logins: Vec::new(),
            api_keys: Vec::new(),
            custom_fields: std::collections::BTreeMap::new(),
            client_traffic: std::collections::BTreeMap::new(),
            next_api_key_id: 1,
            next_client_id: 1,
            next_database_id: 1,
            next_channel_id: 2,
            settings: crate::settings::ServerSettings::default(),
            virtual_servers: Vec::new(),
        }
        .with_port(port)
    }

    /// Keeps the port out of the file: a server moved to another port is the
    /// same server, and the port it listens on is a launch argument.
    fn with_port(self, _port: u16) -> Self {
        self
    }

    /// Parses the identity, or makes a new one when the stored string is
    /// unreadable.
    ///
    /// A corrupt identity must not stop the server from starting: the cost is a
    /// new UID, which is visible and repairable, while refusing to start is not.
    pub fn identity_key(&self) -> EccKeyPrivP256 {
        EccKeyPrivP256::from_ts(&self.identity).unwrap_or_else(|e| {
            log::warn!("stored identity is unreadable ({e}); generating a new one");
            EccKeyPrivP256::create()
        })
    }
}

/// The official query-login password hash: base64(SHA-1).
pub fn password_hash(text: &str) -> String {
    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;
    use sha1::{Digest, Sha1};
    BASE64_STANDARD.encode(Sha1::digest(text.as_bytes()))
}

/// The official salted server/channel password hash.
///
/// The stock server stores `base64(SHA-1(base64(SHA-1(plaintext)) + keypair))`,
/// where the keypair is the server's `virtualserver_keypair`. A client sends the
/// inner `base64(SHA-1(plaintext))` in `client_server_password`, so the check
/// appends the keypair and hashes once more; it never sees the plaintext.
pub fn salted_password_hash(inner: &str, keypair: &str) -> String {
    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;
    use sha1::{Digest, Sha1};
    let mut data = Vec::with_capacity(inner.len() + keypair.len());
    data.extend_from_slice(inner.as_bytes());
    data.extend_from_slice(keypair.as_bytes());
    BASE64_STANDARD.encode(Sha1::digest(&data))
}

/// Reads and writes the state.
///
/// The default backend is this server's JSON file. With `--config`, the official
/// `ts3server.sqlitedb` is the backend instead: every start reads it and every
/// save writes it back, so the official server can be run on the same database
/// after this one stops and sees the changes. The two are never used at the same
/// time.
pub struct Store {
    path: PathBuf,
    official: Option<PathBuf>,
}

/// Fails when `path` cannot be opened for writing.
///
/// Used for the official database at startup: serving changes in memory after
/// every save has failed would tell clients an edit succeeded that disappears
/// on restart. Refusing to start is the safer failure.
pub fn check_writable(path: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new().write(true).open(path)?;
    Ok(())
}

impl Store {
    /// A store at `path`. The file is not read here; [`Self::load`] does that.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            official: None,
        }
    }

    /// A store whose live state is an official SQLite database.
    pub fn official(database: impl Into<PathBuf>, json_backup: impl Into<PathBuf>) -> Self {
        Self {
            path: json_backup.into(),
            official: Some(database.into()),
        }
    }

    /// The path to report in logs: the database when one is in use.
    pub fn path(&self) -> &Path {
        self.official.as_deref().unwrap_or(&self.path)
    }

    /// Reads the current state, or returns `None` when there is none yet.
    ///
    /// A file that exists but cannot be parsed is an error: silently starting
    /// fresh would throw away every channel the user built, and the only sign
    /// would be that they are gone.
    pub fn load(&self) -> std::io::Result<Option<Stored>> {
        if let Some(database) = &self.official {
            if !database.exists() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!(
                        "official database {} does not exist; refusing to start with an empty world",
                        database.display()
                    ),
                ));
            }
            let stored = crate::official::import(database)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            return Ok(Some(stored));
        }
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let stored: Stored = serde_json::from_str(&text).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} is not valid server state: {e}", self.path.display()),
            )
        })?;
        if stored.format > FORMAT {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "{} was written by a newer server (format {}, this build reads {FORMAT})",
                    self.path.display(),
                    stored.format
                ),
            ));
        }
        Ok(Some(stored))
    }

    /// Writes the file atomically.
    ///
    /// A crash mid-write must not leave a truncated file, because the next start
    /// would then refuse to run. Writing a sibling and renaming it is the
    /// portable way to make the replacement all-or-nothing.
    pub fn save(&self, stored: &Stored) -> std::io::Result<()> {
        if let Some(database) = &self.official {
            return crate::official::export(stored, database)
                .map_err(|error| std::io::Error::other(error.to_string()));
        }
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(stored)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

        // A unique sibling name so two saves (a timer and shutdown, say)
        // cannot overwrite each other's temporary file. The bytes are synced
        // before the rename, and on Unix the directory is synced after it, so
        // the rename itself survives a power loss.
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let temporary = self
            .path
            .with_extension(format!("tmp.{}.{}", std::process::id(), unique));
        let result = (|| -> std::io::Result<()> {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, &self.path)?;
            #[cfg(unix)]
            {
                if let Some(parent) = self.path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::File::open(parent)?.sync_all()?;
                }
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "litespeak-store-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn a_fresh_state_has_one_channel_and_a_usable_identity() {
        let stored = Stored::fresh(9987);
        assert_eq!(stored.channels.len(), 1);
        assert!(stored.channels[0].is_default);
        // The identity has to parse, or every restart changes the server UID.
        let key = stored.identity_key();
        assert!(!key.to_pub().get_uid().is_empty());
        assert_eq!(
            key.to_pub().get_uid(),
            stored.identity_key().to_pub().get_uid()
        );
    }

    /// Every generated identity has to survive `to_ts` -> `from_ts`.
    ///
    /// DER prefixes a coordinate or scalar with 0x00 when its high bit is set.
    /// The vendored parser used to reject that 33-byte shape, so a random key
    /// could fail to load and the server silently generated a new one on the
    /// next restart, changing the UID. Random keys make this test cover both
    /// shapes quickly.
    #[test]
    fn identities_round_trip_over_many_keys() {
        for _ in 0..128 {
            let key = EccKeyPrivP256::create();
            let text = key.to_ts();
            let parsed = EccKeyPrivP256::from_ts(&text).expect("the identity parses");
            assert_eq!(key.to_pub().get_uid(), parsed.to_pub().get_uid());
        }
    }

    #[test]
    fn a_saved_state_reads_back_unchanged() {
        let dir = temp_dir();
        let store = Store::new(dir.join("server.json"));
        let mut stored = Stored::fresh(9987);
        stored.name = "test server".into();
        stored.channels.push(StoredChannel {
            id: 2,
            parent: 1,
            name: "Lobby".into(),
            topic: "hi".into(),
            description: String::new(),
            order: 1,
            codec: 5,
            codec_quality: 10,
            is_unencrypted: true,
            max_clients: -1,
            max_family_clients: -1,
            needed_talk_power: 0,
            is_default: false,
            is_private: false,
            is_permanent: true,
            is_semi: false,
            has_password: false,
            password: String::new(),
            created_at: 1,
            delete_delay: 0,
            name_phonetic: String::new(),
            filepath: String::new(),
            unique_identifier: String::new(),
            permissions: Vec::new(),
        });

        store.save(&stored).expect("save");
        let read = store.load().expect("load").expect("a file");
        assert_eq!(read.name, "test server");
        assert_eq!(read.channels.len(), 2);
        assert_eq!(read.channels[1].name, "Lobby");
        assert_eq!(read.identity, stored.identity);
    }

    #[test]
    fn a_missing_file_is_not_an_error() {
        let dir = temp_dir();
        let store = Store::new(dir.join("nothing.json"));
        assert!(store.load().expect("no error").is_none());
    }

    /// A corrupt file is refused rather than replaced.
    ///
    /// Starting fresh would silently delete every channel, and the user's only
    /// clue would be that they are gone.
    #[test]
    fn a_corrupt_file_is_an_error() {
        let dir = temp_dir();
        let path = dir.join("broken.json");
        std::fs::write(&path, b"{ not json").expect("write");
        let store = Store::new(&path);
        assert!(store.load().is_err());
    }

    #[test]
    fn a_newer_format_is_refused() {
        let dir = temp_dir();
        let path = dir.join("future.json");
        let mut stored = Stored::fresh(9987);
        stored.format = FORMAT + 1;
        std::fs::write(&path, serde_json::to_vec(&stored).expect("json")).expect("write");
        let store = Store::new(&path);
        let err = store.load().expect_err("a newer format is refused");
        assert!(err.to_string().contains("newer server"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_database_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir();
        let path = dir.join("readonly.sqlitedb");
        std::fs::write(&path, b"x").expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).expect("chmod");
        let error = check_writable(&path).expect_err("a read-only file must be refused");
        assert!(
            error.kind() == std::io::ErrorKind::PermissionDenied,
            "{error}"
        );
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A save replaces the previous file atomically and leaves no temporary.    /// A save replaces the previous file atomically and leaves no temporary.
    #[test]
    fn saving_leaves_no_temporary_file() {
        let dir = temp_dir();
        let store = Store::new(dir.join("state.json"));
        store.save(&Stored::fresh(9987)).expect("save");
        store.save(&Stored::fresh(9987)).expect("save again");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(leftovers, vec!["state.json".to_string()], "{leftovers:?}");
    }
}
