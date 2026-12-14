//! Many virtual servers on one process.
//!
//! A TeamSpeak process is an *instance*: it owns one UDP port, one file-transfer
//! port and one query port, and hosts any number of virtual servers behind them.
//! Each virtual server has its own identity, name, channels, clients and groups —
//! a client connects to one of them, and two clients on different virtual servers
//! never see each other.
//!
//! This module is the part that was missing: a table of servers keyed by id,
//! each holding its own [`World`]. Everything below it — the handshake, the
//! command handlers, the store — already worked on one world, so the registry is
//! a map plus the few operations that span servers (create, delete, start, stop,
//! list).
//!
//! # Why one process, not one process per server
//!
//! The ports are the scarce resource: a client finds a server by address, and a
//! real deployment multiplexes several servers on the same port by the id in the
//! handshake. Running a process per server would need a port per server, which is
//! exactly what the protocol's `virtualserver_id` exists to avoid.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::live::LiveClient;
use crate::store::Stored;
use crate::world::World;

/// One virtual server: its persisted shape and the live world built from it.
pub struct VirtualServer {
    /// The id a client and a query use to address it. Stable for its lifetime.
    pub id: u64,
    /// The stored shape, kept as the template a save writes back.
    ///
    /// The live world is authoritative while the server runs; this is the last
    /// saved copy, which is what `to_stored` fills in. Keeping it here rather
    /// than re-deriving it means a save does not need the config.
    pub stored: Stored,
    /// Whether the server accepts new connections.
    ///
    /// Atomic rather than plain so `serverstop` can flip it through the shared
    /// `Arc` without rebuilding the server: a rebuild from `stored` would throw
    /// away the live world — channels made since the last save, connected
    /// clients, a name changed by `serveredit`.
    running: std::sync::atomic::AtomicBool,
    /// Unix seconds when this server last started, for `virtualserver_uptime`.
    started_at: std::sync::atomic::AtomicI64,
    /// The instance ServerQuery flood settings (`instanceinfo` reports them).
    flood_commands: std::sync::atomic::AtomicU32,
    flood_time: std::sync::atomic::AtomicU64,
    flood_ban_time: std::sync::atomic::AtomicU64,
    query_max_connections: std::sync::atomic::AtomicU32,
    pub world: Arc<World>,
}

impl VirtualServer {
    /// Builds a live server from its stored shape.
    fn new(id: u64, stored: Stored) -> Self {
        let world = World::from_stored(&stored);
        Self {
            id,
            stored,
            running: std::sync::atomic::AtomicBool::new(true),
            started_at: std::sync::atomic::AtomicI64::new(
                time::OffsetDateTime::now_utc().unix_timestamp(),
            ),
            flood_commands: std::sync::atomic::AtomicU32::new(10),
            flood_time: std::sync::atomic::AtomicU64::new(3),
            flood_ban_time: std::sync::atomic::AtomicU64::new(600),
            query_max_connections: std::sync::atomic::AtomicU32::new(5),
            world,
        }
    }

    /// Whether this server accepts new joins.
    pub fn is_running(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Marks the server started or stopped.
    ///
    /// A start resets the uptime clock; a stock server counts from the moment it
    /// was started, not from the moment the process loaded the database.
    fn set_running(&self, running: bool) {
        self.running
            .store(running, std::sync::atomic::Ordering::Release);
        if running {
            self.started_at.store(
                time::OffsetDateTime::now_utc().unix_timestamp(),
                std::sync::atomic::Ordering::Release,
            );
        }
    }

    fn uptime_started_at(&self) -> i64 {
        self.started_at.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Seconds since this server last started, for `serverlist`.
    pub fn uptime(&self) -> i64 {
        (time::OffsetDateTime::now_utc().unix_timestamp() - self.uptime_started_at()).max(0)
    }

    /// The stored shape with the live world folded in.
    pub fn snapshot(&self) -> Stored {
        self.world.with_state(|state| state.to_stored(&self.stored))
    }

    /// The live shape for a replacement process, never for the disk store.
    fn snapshot_for_handover(&self) -> (Stored, Vec<LiveClient>) {
        self.world.with_state(|state| {
            let snapshot = state.to_handover(&self.stored);
            // Take channels and their inhabitants under the same lock.
            // Query sessions have their own sockets and are not handed over.
            let members = state
                .clients
                .values()
                .filter(|client| client.client_type == 0)
                .map(LiveClient::from_client)
                .collect();
            (snapshot, members)
        })
    }

    /// The config a session or dispatcher on this server needs.
    ///
    /// The name, welcome message and limit are read from the *live* world: a
    /// `serveredit` changes them, and a session that used the stored template
    /// would hand the next client a name the server no longer has.
    pub fn config(&self, port: u16) -> crate::ServerConfig {
        let (name, welcome_message, max_clients, settings) = self.world.with_state(|state| {
            (
                state.name.clone(),
                state.welcome_message.clone(),
                state.max_clients.min(u32::from(u16::MAX)) as u16,
                state.settings.clone(),
            )
        });
        crate::ServerConfig {
            name,
            welcome_message,
            port,
            max_clients,
            identity: self.stored.identity_key(),
            settings,
            query_flood_commands: self
                .flood_commands
                .load(std::sync::atomic::Ordering::Acquire),
            query_flood_time: self.flood_time.load(std::sync::atomic::Ordering::Acquire),
            query_flood_ban_time: self
                .flood_ban_time
                .load(std::sync::atomic::Ordering::Acquire),
            query_max_connections_per_ip: self
                .query_max_connections
                .load(std::sync::atomic::Ordering::Acquire),
            started_at: self.uptime_started_at(),
        }
    }
}

/// Every virtual server this process hosts.
///
/// The map is behind a mutex because create and delete are rare and the world is
/// already shared this way; a reader that needs one server clones the `Arc` and
/// drops the lock, so a slow command never blocks a create.
pub struct Registry {
    servers: std::sync::Mutex<BTreeMap<u64, Arc<VirtualServer>>>,
    /// The next id to hand out. Ids are never reused, so a client that
    /// remembered one does not find a different server in its place.
    next_id: std::sync::atomic::AtomicU64,
}

impl Registry {
    /// A registry holding one server, the one the process started with.
    pub fn with_initial(stored: Stored) -> Arc<Self> {
        let id = 1;
        let mut servers = BTreeMap::new();
        servers.insert(id, Arc::new(VirtualServer::new(id, stored)));
        Arc::new(Self {
            servers: std::sync::Mutex::new(servers),
            next_id: std::sync::atomic::AtomicU64::new(id + 1),
        })
    }

    /// Applies the instance ServerQuery flood settings to every live server.
    pub fn set_query_flood(&self, commands: u32, time: u64, ban_time: u64, max_connections: u32) {
        for server in self.lock().values() {
            server
                .flood_commands
                .store(commands, std::sync::atomic::Ordering::Release);
            server
                .flood_time
                .store(time, std::sync::atomic::Ordering::Release);
            server
                .flood_ban_time
                .store(ban_time, std::sync::atomic::Ordering::Release);
            server
                .query_max_connections
                .store(max_connections, std::sync::atomic::Ordering::Release);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, Arc<VirtualServer>>> {
        match self.servers.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// A registry restored from a file: the first server from the file's own
    /// fields, the rest from `virtual_servers`.
    pub fn from_stored(stored: &Stored) -> Arc<Self> {
        let registry = Self::with_initial(stored.clone());
        let mut highest = 1;
        for extra in &stored.virtual_servers {
            registry.lock().insert(
                extra.id,
                Arc::new(VirtualServer::new(extra.id, extra.server.clone())),
            );
            highest = highest.max(extra.id);
        }
        registry
            .next_id
            .store(highest + 1, std::sync::atomic::Ordering::Release);
        registry
    }

    /// The first (usually only) server, which is what a client lands on.
    ///
    /// The handshake has no server id in `Init0`; a client that wants a specific
    /// one names it in `clientinit` (`client_default_channel` is per-server, and
    /// the query picks with `use sid=`). Until the handshake carries an id, the
    /// first server is the default.
    pub fn default_server(&self) -> Option<Arc<VirtualServer>> {
        self.lock().values().next().cloned()
    }

    /// The first server that accepts joins, falling back to the first one.
    ///
    /// This is where a client lands: the handshake carries no server id, so the
    /// instance picks. A stopped server is skipped — that is what `serverstop`
    /// means — and an instance whose servers are all stopped still answers with
    /// the first, which will refuse the join rather than the socket going silent.
    pub fn first_running(&self) -> Option<Arc<VirtualServer>> {
        let servers = self.lock();
        servers
            .values()
            .find(|server| server.is_running())
            .or_else(|| servers.values().next())
            .cloned()
    }

    /// One server by id.
    pub fn get(&self, id: u64) -> Option<Arc<VirtualServer>> {
        self.lock().get(&id).cloned()
    }

    /// Every server, in id order.
    pub fn list(&self) -> Vec<Arc<VirtualServer>> {
        self.lock().values().cloned().collect()
    }

    /// How many servers exist.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether no server exists. A registry always has at least one, so this is
    /// false in practice; it exists because `len` without it is a lint.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Adds a server with a fresh identity and one default channel.
    ///
    /// The id is allocated here, so two creates racing cannot collide: the
    /// counter is atomic and the insert holds the lock.
    pub fn create(&self, name: &str, port: u16) -> Arc<VirtualServer> {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let mut stored = Stored::fresh(port);
        stored.name = name.to_string();
        let server = Arc::new(VirtualServer::new(id, stored));
        self.lock().insert(id, server.clone());
        server
    }

    /// Removes a server, returning it. The last server cannot be removed: an
    /// instance with none has nothing to connect to.
    pub fn delete(&self, id: u64) -> Option<Arc<VirtualServer>> {
        let mut servers = self.lock();
        if servers.len() <= 1 {
            return None;
        }
        servers.remove(&id)
    }

    /// Marks a server stopped or started.
    pub fn set_running(&self, id: u64, running: bool) -> bool {
        // The flag is atomic, so the shared `Arc` is updated in place. The live
        // world stays with it: replacing the entry would drop every channel and
        // client that was not in the last saved copy.
        let servers = self.lock();
        let Some(server) = servers.get(&id) else {
            return false;
        };
        server.set_running(running);
        true
    }

    /// Every server's stored shape, for a save.
    pub fn snapshot_all(&self) -> Vec<(u64, Stored)> {
        self.list()
            .into_iter()
            .map(|server| (server.id, server.snapshot()))
            .collect()
    }

    /// Every server's live shape, including temporary and semi-permanent rooms.
    pub fn snapshot_all_for_handover(&self) -> (Vec<(u64, Stored)>, Vec<LiveClient>) {
        let mut worlds = Vec::new();
        let mut members = Vec::new();
        for server in self.list() {
            let (world, clients) = server.snapshot_for_handover();
            worlds.push((server.id, world));
            members.extend(clients);
        }
        (worlds, members)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> Arc<Registry> {
        Registry::with_initial(Stored::fresh(9987))
    }

    #[test]
    fn a_fresh_registry_has_one_server() {
        let registry = registry();
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.default_server().expect("one").id, 1);
    }

    #[test]
    fn registry_keeps_transient_rooms_only_in_handover_snapshots() {
        let registry = registry();
        let second = registry.create("second", 9987);
        let room = second.world.with_state(|state| {
            let id = state.next_channel_id();
            state.channels.insert(
                id,
                crate::world::Channel {
                    id,
                    is_default: false,
                    is_permanent: false,
                    is_semi: true,
                    ..crate::world::Channel::default_channel()
                },
            );
            id
        });
        let persisted = registry.snapshot_all();
        let (handover, _) = registry.snapshot_all_for_handover();
        let includes = |snapshots: &[(u64, Stored)]| {
            snapshots
                .iter()
                .any(|(id, state)| *id == second.id && state.channels.iter().any(|c| c.id == room))
        };
        assert!(!includes(&persisted));
        assert!(includes(&handover));
    }

    #[test]
    fn create_gives_each_server_its_own_world() {
        let registry = registry();
        let created = registry.create("second", 9987);
        assert_ne!(created.id, 1);
        assert_eq!(registry.len(), 2);
        // The new server has its own channel set and no clients.
        created.world.with_state(|state| {
            assert_eq!(state.channels.len(), 1);
            assert!(state.clients.is_empty());
        });
    }

    #[test]
    fn delete_removes_a_server_but_not_the_last_one() {
        let registry = registry();
        let second = registry.create("second", 9987);
        assert!(registry.delete(second.id).is_some());
        assert_eq!(registry.len(), 1);
        // The last server cannot be deleted: there would be nothing to connect
        // to.
        assert!(registry.delete(1).is_none());
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn ids_are_not_reused() {
        let registry = registry();
        let first = registry.create("a", 9987);
        registry.delete(first.id);
        let second = registry.create("b", 9987);
        assert_ne!(
            second.id, first.id,
            "a reused id would point a client at a different server"
        );
    }

    #[test]
    fn stop_and_start_flip_the_flag() {
        let registry = registry();
        let server = registry.create("second", 9987);
        assert!(registry.set_running(server.id, false));
        assert!(!registry.get(server.id).expect("server").is_running());
        assert!(registry.set_running(server.id, true));
        assert!(registry.get(server.id).expect("server").is_running());
    }

    /// Stopping and starting must not rebuild the server from its last saved
    /// copy: everything created since that save — a channel, a renamed server, a
    /// connected client — lives only in the world.
    #[test]
    fn stop_and_start_keep_the_live_world() {
        let registry = registry();
        let server = registry.create("second", 9987);
        server.world.with_state(|state| {
            state.name = "Renamed".to_string();
            state
                .channels
                .insert(42, crate::world::Channel::default_channel());
        });

        assert!(registry.set_running(server.id, false));
        assert!(registry.set_running(server.id, true));

        let after = registry.get(server.id).expect("server");
        assert!(
            after.world.with_state(|state| state.name.clone()) == "Renamed",
            "a rename was lost when the server was stopped"
        );
        assert!(
            after
                .world
                .with_state(|state| state.channels.contains_key(&42)),
            "a channel was lost when the server was stopped"
        );
    }

    /// The config a session reads comes from the live world, so a client joining
    /// after a rename is told the new name.
    #[test]
    fn the_config_follows_the_live_world() {
        let registry = registry();
        let server = registry.create("second", 9987);
        server.world.with_state(|state| {
            state.name = "Renamed".to_string();
            state.max_clients = 64;
        });
        let config = server.config(9987);
        assert_eq!(config.name, "Renamed");
        assert_eq!(config.max_clients, 64);
    }

    /// A stopped server is skipped when a client lands, so `serverstop` really
    /// stops new joins.
    #[test]
    fn a_stopped_server_is_not_the_landing_server() {
        let registry = registry();
        let second = registry.create("second", 9987);
        // The first server keeps the landing spot.
        assert_eq!(registry.first_running().expect("a server").id, 1);
        assert!(registry.set_running(1, false));
        assert_eq!(registry.first_running().expect("a server").id, second.id);
        // With every server stopped there is still one to answer with; it will
        // refuse the join rather than the socket going silent.
        assert!(registry.set_running(second.id, false));
        assert!(registry.first_running().is_some());
    }

    #[test]
    fn a_created_server_keeps_its_name() {
        let registry = registry();
        let server = registry.create("Gaming", 9987);
        assert_eq!(server.stored.name, "Gaming");
        assert_eq!(server.snapshot().name, "Gaming");
    }
}
