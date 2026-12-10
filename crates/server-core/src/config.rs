//! The configuration one virtual server runs with.

use tsproto_types::crypto::EccKeyPrivP256;

use crate::settings::ServerSettings;
use crate::util::instance_started_at;

/// What the server calls itself.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub name: String,
    pub welcome_message: String,
    pub port: u16,
    pub max_clients: u16,
    /// The server's long-term identity, the key clients remember as its UID.
    ///
    /// Shared across connections on purpose: a fresh key per handshake makes the
    /// server a different server on every connect, and a client that pinned the
    /// UID then refuses it.
    pub identity: EccKeyPrivP256,
    /// The rest of `serveredit`'s properties. A session needs them because
    /// `initserver` carries the host message, the default groups and the banner,
    /// and a client that saw the stock values would show a stale banner until it
    /// asked for `serverinfo`.
    pub settings: ServerSettings,
    /// The instance ServerQuery flood settings, as `instanceinfo` reports them.
    /// A stock database stores these in `instance_properties`; the binary reads
    /// them and passes them here so the reply is the live value, not a literal.
    pub query_flood_commands: u32,
    pub query_flood_time: u64,
    pub query_flood_ban_time: u64,
    /// How many query connections one address may hold; 0 means unlimited.
    pub query_max_connections_per_ip: u32,
    /// Unix seconds when this virtual server last started. `virtualserver_uptime`
    /// is the distance from here; a server stop/start resets it.
    pub started_at: i64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: "litespeak".to_string(),
            welcome_message: String::new(),
            port: 9987,
            max_clients: 32,
            identity: EccKeyPrivP256::create(),
            settings: crate::settings::ServerSettings::default(),
            query_flood_commands: 10,
            query_flood_time: 3,
            query_flood_ban_time: 600,
            query_max_connections_per_ip: 5,
            started_at: instance_started_at(),
        }
    }
}
