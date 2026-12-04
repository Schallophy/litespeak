//! ServerQuery: the text protocol administrators script against.
//!
//! A second TCP port speaks a line protocol, not the UDP packet format. A
//! command is a line ending in `\n`; the answer is the same command syntax the
//! UDP side uses (`clid=1 client_nickname=x|clid=2 …`), followed by
//! `error id=0 msg=ok`. Nothing is binary, and nothing is encrypted — which is
//! why the port is separate and meant for localhost or a trusted network.
//!
//! # What is served
//!
//! The read-only commands a script actually uses to inspect a server, plus the
//! session commands (`login`, `use`, `quit`). The dispatcher is shared with the
//! UDP side, so a query sees the same world a client does and the answers are
//! produced by the same code — the alternative, a second implementation of every
//! list, is how the two drift apart.
//!
//! # Authentication
//!
//! `login <name> <password>` is checked against the operator's configured
//! credentials. A connection that never logs in may still run the read-only
//! commands, which is what the official server allows for `serverquery` before
//! `login`. Everything that changes state requires a login.

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::commands::Dispatcher;
use crate::world::{EventCategory, PeerId, World};

/// The credentials a query client logs in with.
#[derive(Debug, Clone)]
pub struct QueryAccount {
    pub name: String,
    pub password: String,
}

impl Default for QueryAccount {
    fn default() -> Self {
        Self {
            name: "serveradmin".to_string(),
            // Empty means the login is disabled: a server with no configured
            // password must not accept any password, and must not accept none
            // either, or the port is wide open.
            password: String::new(),
        }
    }
}

/// One address or CIDR block in the official query allow/deny lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetRule {
    Ip(std::net::IpAddr),
    Cidr(std::net::IpAddr, u8),
}

impl NetRule {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Ok(ip) = text.parse() {
            return Some(Self::Ip(ip));
        }
        let (base, prefix) = text.split_once('/')?;
        let ip: std::net::IpAddr = base.parse().ok()?;
        let max = if ip.is_ipv4() { 32 } else { 128 };
        let prefix: u8 = prefix.parse().ok()?;
        if prefix > max {
            return None;
        }
        Some(Self::Cidr(ip, prefix))
    }

    pub fn matches(&self, ip: std::net::IpAddr) -> bool {
        match self {
            Self::Ip(expected) => expected == &ip,
            Self::Cidr(base, prefix) => match (base, ip) {
                (std::net::IpAddr::V4(base), std::net::IpAddr::V4(ip)) => {
                    let mask = if *prefix == 0 {
                        0
                    } else {
                        u32::MAX << (32 - *prefix)
                    };
                    (u32::from(*base) & mask) == (u32::from(ip) & mask)
                }
                (std::net::IpAddr::V6(base), std::net::IpAddr::V6(ip)) => {
                    let mask = if *prefix == 0 {
                        0
                    } else {
                        u128::MAX << (128 - *prefix)
                    };
                    (u128::from(*base) & mask) == (u128::from(ip) & mask)
                }
                _ => false,
            },
        }
    }
}

/// The official query access rules plus the connection's flood allowance.
#[derive(Debug, Clone)]
pub struct QueryConfig {
    pub allow: Vec<NetRule>,
    pub deny: Vec<NetRule>,
    /// Commands allowed per window; 0 disables the check. The official server
    /// defaults to 10 commands in 3 seconds; a fresh JSON server leaves it off.
    pub flood_commands: u32,
    pub flood_time: std::time::Duration,
    /// Concurrent query connections allowed from one address; 0 disables the
    /// cap. A stock database sets this to 5 in `instance_properties`.
    pub max_connections_per_ip: u32,
}

impl Default for QueryConfig {
    fn default() -> Self {
        Self {
            allow: Vec::new(),
            deny: Vec::new(),
            flood_commands: 0,
            flood_time: std::time::Duration::from_secs(3),
            max_connections_per_ip: 0,
        }
    }
}

impl QueryConfig {
    pub fn allows(&self, ip: std::net::IpAddr) -> bool {
        if self.deny.iter().any(|rule| rule.matches(ip)) {
            return false;
        }
        self.allow.is_empty() || self.allow.iter().any(|rule| rule.matches(ip))
    }

    /// Read one official `query_ip_allowlist.txt`-style file.
    pub fn read_rules(path: &std::path::Path) -> std::io::Result<Vec<NetRule>> {
        let text = std::fs::read_to_string(path)?;
        Ok(text
            .lines()
            .map(|line| line.split(['#', ';']).next().unwrap_or("").trim())
            .filter(|line| !line.is_empty())
            .filter_map(NetRule::parse)
            .collect())
    }
}

#[derive(Debug)]
struct FloodGate {
    start: std::time::Instant,
    count: u32,
}

impl FloodGate {
    fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
            count: 0,
        }
    }

    fn allow(&mut self, config: &QueryConfig) -> bool {
        if config.flood_commands == 0 {
            return true;
        }
        let now = std::time::Instant::now();
        if now.duration_since(self.start) >= config.flood_time {
            self.start = now;
            self.count = 0;
        }
        self.count += 1;
        self.count <= config.flood_commands
    }
}

/// The state one query connection accumulates.
struct Session {
    /// The virtual server the connection selected with `use`. There is one
    /// server here, so it is only checked for validity.
    server: Option<u64>,
    logged_in: bool,
    /// Where the notifications this connection registered for are delivered.
    /// The pump task in [`handle`] owns the receiving end.
    notifications: tokio::sync::mpsc::UnboundedSender<tsproto_packets::packets::OutPacket>,
    /// The world this connection is registered with, and the handle to drop it
    /// again. `None` until `servernotifyregister`.
    registration: Option<(Arc<World>, PeerId)>,
    /// What was registered, kept so a second registration adds to the first
    /// rather than replacing it.
    events: Vec<EventCategory>,
    /// This connection's permission set — the Admin Server Query grants. The
    /// query verbs are checked against it rather than bypassed, so a query
    /// lacking a grant is refused like a client.
    grants: crate::perm::Grants,
    flood: FloodGate,
}

impl Session {
    /// Adds `events` to what this connection receives.
    ///
    /// Registrations accumulate: `servernotifyregister event=server` followed by
    /// `event=textserver` leaves the connection watching both. Only
    /// `servernotifyunregister` clears the set.
    fn subscribe(&mut self, world: Arc<World>, events: Vec<EventCategory>) {
        let same_world = self
            .registration
            .as_ref()
            .is_some_and(|(registered, _)| Arc::ptr_eq(registered, &world));
        if same_world {
            if let Some((_, peer)) = self.registration {
                let mut all = self.events.clone();
                for event in events {
                    if !all.contains(&event) {
                        all.push(event);
                    }
                }
                self.events = all.clone();
                world.set_subscriptions(peer, all);
            }
            return;
        }
        self.unsubscribe();
        let peer = world.register_query(self.notifications.clone());
        let mut all = self.events.clone();
        for event in events {
            if !all.contains(&event) {
                all.push(event);
            }
        }
        self.events = all.clone();
        world.set_subscriptions(peer, all);
        self.registration = Some((world, peer));
    }

    /// Stops all notifications.
    fn unsubscribe(&mut self) {
        if let Some((world, peer)) = self.registration.take() {
            world.unregister(peer);
        }
        self.events.clear();
    }
}

/// Serves ServerQuery connections until the listener fails.
pub async fn serve(
    listener: TcpListener,
    dispatcher: Arc<Dispatcher>,
    account: Arc<QueryAccount>,
    config: QueryConfig,
) -> std::io::Result<()> {
    // The official server limits how many query connections one address may
    // hold (`serverinstance_serverquery_max_connections_per_ip`, stock 5).
    // 0 disables the cap, which is what a JSON-only server uses.
    let limiter = std::sync::Arc::new(ConnectionLimiter::new(config.max_connections_per_ip));
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                log::warn!("query accept failed: {e}");
                continue;
            }
        };
        if !config.allows(peer.ip()) {
            log::warn!("query connection from {peer} refused by the IP allow/deny list");
            drop(stream);
            continue;
        }
        let Some(slot) = limiter.acquire(peer.ip()) else {
            log::warn!(
                "query connection from {peer} refused: {} connections from that address already open",
                config.max_connections_per_ip
            );
            drop(stream);
            continue;
        };
        let dispatcher = dispatcher.clone();
        let account = account.clone();
        let config = config.clone();
        tokio::spawn(async move {
            // Held for the connection's lifetime; dropping it releases the slot.
            let _slot = slot;
            if let Err(e) = handle(stream, &dispatcher, &account, &config).await {
                log::debug!("query connection from {peer} ended: {e}");
            }
        });
    }
}

async fn handle(
    stream: TcpStream,
    dispatcher: &Dispatcher,
    account: &QueryAccount,
    config: &QueryConfig,
) -> std::io::Result<()> {
    // Notifications arrive on their own schedule, not as answers to a line, so
    // they need a writer that does not wait for the read loop. Splitting the
    // socket gives each direction one owner: the read loop answers commands, the
    // pump task writes whatever the world hands it.
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let (notification_tx, mut notification_rx) =
        tokio::sync::mpsc::unbounded_channel::<tsproto_packets::packets::OutPacket>();

    let writer = tokio::spawn(async move {
        while let Some(bytes) = out_rx.recv().await {
            if write_half.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });

    // The greeting the official server sends, and that clients wait for before
    // sending anything.
    out_tx
        .send(b"TS3\n\rWelcome to the TeamSpeak 3 ServerQuery interface.\n\r".to_vec())
        .ok();

    let mut session = Session {
        server: None,
        logged_in: false,
        notifications: notification_tx,
        registration: None,
        events: Vec::new(),
        grants: crate::perm::admin_server_query_grants(),
        flood: FloodGate::new(),
    };

    let mut buffer = String::new();
    let result = loop {
        buffer.clear();
        tokio::select! {
            // A line from the operator.
            read = reader.read_line(&mut buffer) => {
                match read {
                    Ok(0) => break Ok(()),
                    Ok(_) => {}
                    Err(e) => break Err(e),
                }
                let line = buffer.trim_end_matches(['\r', '\n']);
                if line.is_empty() {
                    continue;
                }
                if !session.flood.allow(config) {
                    out_tx
                        .send(b"error id=524 msg=client is flooding\n\r".to_vec())
                        .ok();
                    break Ok(());
                }
                let (reply, keep_open) = dispatch(line, &mut session, dispatcher, account);
                if out_tx.send(reply.into_bytes()).is_err() {
                    break Ok(());
                }
                if !keep_open {
                    break Ok(());
                }
            }
            // A notification this connection registered for.
            packet = notification_rx.recv() => {
                let Some(packet) = packet else {
                    break Ok(());
                };
                let mut body = packet.content().to_vec();
                body.extend_from_slice(b"\n\r");
                if out_tx.send(body).is_err() {
                    break Ok(());
                }
            }
        }
    };

    session.unsubscribe();
    drop(out_tx);
    let _ = writer.await;
    result
}

/// Answers one query line. The second value is whether to keep the connection.
fn dispatch(
    line: &str,
    session: &mut Session,
    dispatcher: &Dispatcher,
    account: &QueryAccount,
) -> (String, bool) {
    let (name, rest) = match line.split_once(' ') {
        Some((name, rest)) => (name, rest),
        None => (line, ""),
    };

    // Query-only verbs are gated on this connection's Admin Server Query grants.
    // `quit` and `logout` are not — they end the session, like a handshake verb.
    if let Some(permid) = query_verb_permission(name) {
        if !session_allows(session, permid) {
            return (
                "error id=2568 msg=insufficient\\sclient\\spermissions\n\r".to_string(),
                true,
            );
        }
    }

    match name {
        "quit" => ("error id=0 msg=ok\n\r".to_string(), false),
        "login" => {
            // `login name password`; a password with spaces is not supported,
            // which matches the protocol.
            let mut parts = rest.splitn(2, ' ');
            let user = parts.next().unwrap_or("");
            let password = parts.next().unwrap_or("");
            // The operator's account, or a login a client minted for itself
            // with `clientsetserverquerylogin`. The client logins live in the
            // world, so they survive a restart with the rest of the state.
            let operator = !account.password.is_empty()
                && user == account.name
                && password == account.password;
            let client_login = dispatcher
                .world
                .with_state(|state| state.query_login_matches(user, password));
            if operator || client_login {
                session.logged_in = true;
                ("error id=0 msg=ok\n\r".to_string(), true)
            } else {
                (
                    "error id=1538 msg=invalid\\sloginname\\sor\\spassword\n\r".to_string(),
                    true,
                )
            }
        }
        "logout" => {
            session.logged_in = false;
            ("error id=0 msg=ok\n\r".to_string(), true)
        }
        "use" => {
            // `use sid=1` or `use port=9987`. With a registry, any server it
            // knows can be selected; without one, only the single server.
            let requested = rest
                .split_whitespace()
                .find_map(|part| part.strip_prefix("sid="))
                .and_then(|id| id.parse::<u64>().ok());
            let known = match (&dispatcher.registry, requested) {
                (Some(registry), Some(id)) => registry.get(id).is_some(),
                (Some(_), None) => true,
                (None, Some(id)) => id == dispatcher.server_id,
                (None, None) => true,
            };
            if known {
                session.server = requested.or(Some(dispatcher.server_id));
                ("error id=0 msg=ok\n\r".to_string(), true)
            } else {
                ("error id=768 msg=invalid\\sserverID\n\r".to_string(), true)
            }
        }
        "serverlist" => {
            // The same answer the dispatcher produces, so a script sees every
            // virtual server rather than a hard-coded one.
            let body = run_through_dispatcher(dispatcher, "serverlist");
            (body, true)
        }
        "help" => ("error id=0 msg=ok\n\r".to_string(), true),
        "servernotifyregister" => {
            if !session.logged_in {
                return (
                    "error id=2568 msg=insufficient\\sclient\\spermissions\n\r".to_string(),
                    true,
                );
            }
            let args = parse_args(rest);
            let Some(event) = args.iter().find(|(k, _)| *k == "event").map(|(_, v)| *v) else {
                return (
                    "error id=1538 msg=invalid\\sparameter\n\r".to_string(),
                    true,
                );
            };
            let id = args
                .iter()
                .find(|(k, _)| *k == "id")
                .and_then(|(_, v)| v.parse::<u64>().ok());
            // A channel-scoped registration for a channel that does not exist
            // would deliver nothing forever; refuse it now.
            if let Some(id) = id {
                let exists = selected_world(dispatcher, session.server)
                    .with_state(|state| state.channels.contains_key(&id));
                if !exists {
                    return ("error id=768 msg=invalid\\schannelID\n\r".to_string(), true);
                }
            }
            let category = match (event, id) {
                ("server", _) => EventCategory::Server,
                ("channel", Some(id)) => EventCategory::Channel(id),
                ("channel", None) => EventCategory::Channels,
                ("textserver", _) => EventCategory::TextServer,
                ("textchannel", Some(id)) => EventCategory::TextChannel(id),
                ("textchannel", None) => {
                    // `textchannel` names the channel to watch; without one
                    // there is nothing to watch, and accepting it would
                    // silently deliver nothing.
                    return (
                        "error id=1538 msg=invalid\\sparameter\n\r".to_string(),
                        true,
                    );
                }
                ("textprivate", _) => EventCategory::TextPrivate,
                _ => {
                    return (
                        "error id=1538 msg=invalid\\sparameter\n\r".to_string(),
                        true,
                    );
                }
            };
            // Register against the server this connection selected with `use`,
            // so a query watching server 2 does not hear server 1's events.
            let world = selected_world(dispatcher, session.server);
            session.subscribe(world, vec![category]);
            ("error id=0 msg=ok\n\r".to_string(), true)
        }
        "servernotifyunregister" => {
            if !session.logged_in {
                return (
                    "error id=2568 msg=insufficient\\sclient\\spermissions\n\r".to_string(),
                    true,
                );
            }
            session.unsubscribe();
            ("error id=0 msg=ok\n\r".to_string(), true)
        }
        _ => {
            // Everything else goes through the same dispatcher the UDP clients
            // use, with the query's own client id. A read-only command works
            // without a login; anything that changes state needs one.
            if requires_login(name) && !session.logged_in {
                return (
                    "error id=2568 msg=insufficient\\sclient\\spermissions\n\r".to_string(),
                    true,
                );
            }
            // Run against the server this connection selected with `use sid=`.
            // A connection that never selected one runs against the default.
            let selected = match session.server {
                Some(id) => dispatcher.select(id),
                None => None,
            };
            let reply = match selected.as_ref() {
                Some(selected) => run_through_dispatcher(selected, line),
                None => run_through_dispatcher(dispatcher, line),
            };
            (reply, true)
        }
    }
}

/// Splits `name=value` pairs out of a query argument list.
fn parse_args(rest: &str) -> Vec<(&str, &str)> {
    rest.split_whitespace()
        .filter_map(|part| part.split_once('='))
        .collect()
}

/// The world a query connection should register with.
fn selected_world(dispatcher: &Dispatcher, server: Option<u64>) -> Arc<World> {
    server
        .and_then(|id| dispatcher.registry.as_ref()?.get(id))
        .map(|server| server.world.clone())
        .unwrap_or_else(|| dispatcher.world.clone())
}

/// The permission a *query-only* verb needs, or `None` when it is ungated.
///
/// These are the instance verbs the query interface speaks and an ordinary voice
/// client never calls. A query connection checks them against its
/// [`Session::grants`] rather than relying on the client-0 bypass, so the grant
/// is real: a query stripped of it is refused exactly like a client would be.
fn query_verb_permission(name: &str) -> Option<u32> {
    use crate::perm::known;
    Some(match name {
        "login" => known::b_serverquery_login(),
        "help" => known::b_serverinstance_help_view(),
        "version" => known::b_serverinstance_version_view(),
        "serverlist" => known::b_serverinstance_virtualserver_list(),
        "logview" => known::b_serverinstance_log_view(),
        "logadd" => known::b_serverinstance_log_add(),
        "serverstart" => known::b_virtualserver_start(),
        "serverstop" => known::b_virtualserver_stop(),
        _ => return None,
    })
}

/// Whether this connection's grants include `permid`.
fn session_allows(session: &Session, permid: u32) -> bool {
    crate::perm::resolve(&[&session.grants], permid) >= 1
}

/// Whether a command needs a logged-in session.
fn requires_login(name: &str) -> bool {
    matches!(
        name,
        "serveredit"
            | "channelcreate"
            | "channeledit"
            | "channeldelete"
            | "channelmove"
            | "clientkick"
            | "banadd"
            | "banclient"
            | "bandel"
            | "bandelall"
            | "servergroupaddperm"
            | "servergroupdelperm"
            | "channelgroupaddperm"
            | "channelgroupdelperm"
            | "channeladdperm"
            | "channeldelperm"
            | "clientaddperm"
            | "clientdelperm"
            | "privilegekeyadd"
            | "privilegekeydelete"
            | "tokenadd"
            | "tokendelete"
            | "setclientchannelgroup"
            | "clientdbedit"
            | "sendtextmessage"
            | "clientpoke"
    )
}

/// Runs one query command through the shared dispatcher and renders the reply.
///
/// The dispatcher produces packets; a query wants the same bodies as text. The
/// `error` packet becomes the query's `error` line, and every other packet
/// becomes a row.
fn run_through_dispatcher(dispatcher: &Dispatcher, line: &str) -> String {
    // A query has no connected client; id 0 is the server itself, which is what
    // the official server uses for query-originated changes.
    let packets = dispatcher.handle(0, line.as_bytes());
    let mut rows = Vec::new();
    let mut error = "error id=0 msg=ok".to_string();

    for packet in &packets {
        let content = String::from_utf8_lossy(packet.content()).into_owned();
        let trimmed = content.trim_start();
        if let Some(rest) = trimmed.strip_prefix("error ") {
            error = format!("error {rest}");
        } else if !trimmed.is_empty() {
            rows.push(trimmed.to_string());
        }
    }

    let mut reply = String::new();
    if !rows.is_empty() {
        reply.push_str(&rows.join("|"));
        reply.push('\n');
    }
    reply.push_str(&error);
    reply.push_str("\n\r");
    reply
}

/// A dispatcher wrapper that the query server shares.
pub struct QueryServer {
    pub dispatcher: Arc<Dispatcher>,
    pub account: Arc<QueryAccount>,
    /// Query IP allow/deny rules from the official configuration.
    pub config: QueryConfig,
}

impl QueryServer {
    /// Binds `address` and serves until the listener fails.
    pub async fn run(self, address: SocketAddr) -> std::io::Result<()> {
        let listener = TcpListener::bind(address).await?;
        serve(listener, self.dispatcher, self.account, self.config).await
    }

    /// Binds `address` and returns the port actually bound, then serves.
    ///
    /// With port `0` the OS chooses; a caller that printed the requested port
    /// would tell its supervisor to connect to nothing.
    pub async fn run_on(self, address: SocketAddr) -> std::io::Result<u16> {
        let listener = TcpListener::bind(address).await?;
        let port = listener.local_addr()?.port();
        let dispatcher = self.dispatcher;
        let account = self.account;
        let config = self.config;
        tokio::spawn(async move {
            if let Err(e) = serve(listener, dispatcher, account, config).await {
                log::error!("ServerQuery listener stopped: {e}");
            }
        });
        Ok(port)
    }
}

/// Escapes a query argument the way the protocol does.
///
/// The query syntax escapes space, `|`, `\` and the control characters; a
/// command parsed by the UDP parser expects the same escaping, so the shared
/// dispatcher sees a body it understands.
pub fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            ' ' => out.push_str("\\s"),
            '|' => out.push_str("\\p"),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

/// Parses a query command line into the `name arg=value …` body the dispatcher
/// takes. The query syntax is already that shape, so this only unescapes.
///
/// Every escape `escape` writes has to be undone here, or a value with a `/` in
/// it — a generated password almost always has one — arrives escaped and matches
/// nothing.
pub fn to_command_body(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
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

/// Caps how many ServerQuery connections one address may hold open.
///
/// The official server reads the limit from
/// `serverinstance_serverquery_max_connections_per_ip` (stock value 5); 0 means
/// unlimited. The guard releases its slot on drop, so a closed connection or a
/// failed handshake does not leak a place.
pub struct ConnectionLimiter {
    max: u32,
    active: std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, u32>>,
}

impl ConnectionLimiter {
    pub fn new(max: u32) -> Self {
        Self {
            max,
            active: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// The configured limit; 0 means unlimited.
    pub fn max(&self) -> u32 {
        self.max
    }

    /// Takes a slot for `ip`, or `None` when the address is already at its cap.
    ///
    /// The guard owns its share of the limiter so it can be moved into the task
    /// that serves the connection and release the slot when that task ends.
    pub fn acquire(self: &std::sync::Arc<Self>, ip: std::net::IpAddr) -> Option<ConnectionSlot> {
        if self.max == 0 {
            return Some(ConnectionSlot {
                limiter: std::sync::Arc::clone(self),
                ip,
                counted: false,
            });
        }
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let count = active.entry(ip).or_insert(0);
        if *count >= self.max {
            return None;
        }
        *count += 1;
        Some(ConnectionSlot {
            limiter: std::sync::Arc::clone(self),
            ip,
            counted: true,
        })
    }
}

/// One counted connection. Dropping it frees the address's slot.
pub struct ConnectionSlot {
    limiter: std::sync::Arc<ConnectionLimiter>,
    ip: std::net::IpAddr,
    counted: bool,
}

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        if !self.counted {
            return;
        }
        let mut active = self
            .limiter
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(count) = active.get_mut(&self.ip) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                active.remove(&self.ip);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::ServerConfig;
    use crate::world::World;

    fn dispatcher() -> Arc<Dispatcher> {
        let world = World::new();
        world.with_state(|state| {
            state.add_client(
                "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
                "probe".into(),
                String::new(),
                String::new(),
            );
        });
        Arc::new(Dispatcher::new(world, ServerConfig::default()))
    }

    fn session() -> Session {
        let (notifications, _rx) = tokio::sync::mpsc::unbounded_channel();
        Session {
            server: None,
            logged_in: false,
            notifications,
            registration: None,
            events: Vec::new(),
            grants: crate::perm::admin_server_query_grants(),
            flood: FloodGate::new(),
        }
    }

    fn account() -> QueryAccount {
        QueryAccount {
            name: "admin".into(),
            password: "secret".into(),
        }
    }

    #[test]
    fn an_unauthenticated_write_is_refused() {
        let dispatcher = dispatcher();
        let mut session = session();
        let (reply, _) = dispatch(
            "channelcreate channel_name=x",
            &mut session,
            &dispatcher,
            &account(),
        );
        assert!(reply.contains("error id=2568"), "{reply}");
    }

    #[test]
    fn a_login_then_a_write_is_allowed() {
        let dispatcher = dispatcher();
        let mut session = session();
        let (reply, _) = dispatch("login admin secret", &mut session, &dispatcher, &account());
        assert!(reply.contains("error id=0"), "{reply}");
        let (reply, _) = dispatch(
            "channelcreate channel_name=Query",
            &mut session,
            &dispatcher,
            &account(),
        );
        assert!(reply.contains("error id=0"), "{reply}");
    }

    #[test]
    fn a_wrong_password_is_refused() {
        let dispatcher = dispatcher();
        let mut session = session();
        let (reply, _) = dispatch("login admin wrong", &mut session, &dispatcher, &account());
        assert!(reply.contains("error id=1538"), "{reply}");
        assert!(!session.logged_in);
    }

    #[test]
    fn a_query_verb_without_its_grant_is_refused() {
        let dispatcher = dispatcher();
        let mut session = session();
        // Strip `b_serverinstance_help_view` and confirm `help` is refused,
        // then put it back and confirm it passes. This is the gate, not the
        // client-0 bypass.
        session.grants.remove(&crate::perm::known::b_serverinstance_help_view());
        let (reply, _) = dispatch("help", &mut session, &dispatcher, &account());
        assert!(reply.contains("error id=2568"), "{reply}");
        session.grants = crate::perm::admin_server_query_grants();
        let (reply, _) = dispatch("help", &mut session, &dispatcher, &account());
        assert!(reply.contains("error id=0"), "{reply}");
    }

    #[test]
    fn logview_needs_the_instance_log_view_grant() {
        let dispatcher = dispatcher();
        let mut session = session();
        session.grants.remove(&crate::perm::known::b_serverinstance_log_view());
        let (reply, _) = dispatch("logview", &mut session, &dispatcher, &account());
        assert!(reply.contains("error id=2568"), "{reply}");
    }

    #[test]
    fn every_query_verb_is_gated_on_its_grant() {
        use crate::perm::known;
        let dispatcher = dispatcher();
        // (verb, permission) for every verb the query gates.
        for (verb, perm) in [
            ("login admin secret", known::b_serverquery_login()),
            ("help", known::b_serverinstance_help_view()),
            ("version", known::b_serverinstance_version_view()),
            ("serverlist", known::b_serverinstance_virtualserver_list()),
            ("logview", known::b_serverinstance_log_view()),
            ("logadd", known::b_serverinstance_log_add()),
            ("serverstart sid=1", known::b_virtualserver_start()),
            ("serverstop sid=1", known::b_virtualserver_stop()),
        ] {
            let mut session = session();
            session.grants.remove(&perm);
            let (reply, _) = dispatch(verb, &mut session, &dispatcher, &account());
            assert!(
                reply.contains("error id=2568"),
                "`{verb}` was not gated on {perm}: {reply}"
            );
            // Restored, the gate no longer refuses it. Some verbs can still fail
            // for their own reasons (no registry, an unknown id); what matters
            // is that the *permission* check passed.
            session.grants = crate::perm::admin_server_query_grants();
            let (reply, _) = dispatch(verb, &mut session, &dispatcher, &account());
            assert!(
                !reply.contains("error id=2568"),
                "`{verb}` was refused even with {perm}: {reply}"
            );
        }
    }

    #[test]
    fn an_empty_configured_password_disables_login() {
        let dispatcher = dispatcher();
        let mut session = session();
        let account = QueryAccount::default();
        let (reply, _) = dispatch("login serveradmin ", &mut session, &dispatcher, &account);
        assert!(reply.contains("error id=1538"), "{reply}");
        assert!(!session.logged_in);
    }

    #[test]
    fn a_read_only_command_needs_no_login() {
        let dispatcher = dispatcher();
        let mut session = session();
        let (reply, _) = dispatch("clientlist", &mut session, &dispatcher, &account());
        assert!(reply.contains("client_nickname=probe"), "{reply}");
        assert!(reply.contains("error id=0"), "{reply}");
    }

    #[test]
    fn use_accepts_the_one_server() {
        let dispatcher = dispatcher();
        let mut session = session();
        let (reply, _) = dispatch("use sid=1", &mut session, &dispatcher, &account());
        assert!(reply.contains("error id=0"), "{reply}");
        assert_eq!(session.server, Some(1));

        let (reply, _) = dispatch("use sid=2", &mut session, &dispatcher, &account());
        assert!(reply.contains("error id=768"), "{reply}");
    }

    #[test]
    fn quit_closes_the_connection() {
        let dispatcher = dispatcher();
        let mut session = session();
        let (_, keep_open) = dispatch("quit", &mut session, &dispatcher, &account());
        assert!(!keep_open);
    }

    #[test]
    fn escaping_round_trips() {
        assert_eq!(escape("a b|c/d"), "a\\sb\\pc\\/d");
        assert_eq!(to_command_body(&escape("a b")), "a b");
    }

    #[test]
    fn the_flood_gate_allows_the_configured_burst() {
        let config = QueryConfig {
            flood_commands: 2,
            flood_time: std::time::Duration::from_secs(3600),
            ..Default::default()
        };
        let mut gate = FloodGate::new();
        assert!(gate.allow(&config));
        assert!(gate.allow(&config));
        assert!(!gate.allow(&config));
        assert!(FloodGate::new().allow(&QueryConfig::default()));
    }

    #[test]
    fn query_ip_rules_match_exact_and_cidr() {
        use std::net::IpAddr;
        let rule = NetRule::parse("127.0.0.0/8").expect("cidr");
        assert!(rule.matches("127.0.0.1".parse().unwrap()));
        assert!(!rule.matches("10.0.0.1".parse().unwrap()));
        let rule = NetRule::parse("10.1.2.3").expect("ip");
        assert!(rule.matches("10.1.2.3".parse().unwrap()));
        assert!(!rule.matches("10.1.2.4".parse().unwrap()));
        assert!(NetRule::parse("10.0.0.0/33").is_none());

        let config = QueryConfig {
            allow: vec![NetRule::parse("127.0.0.0/8").unwrap()],
            deny: vec![NetRule::parse("127.0.0.2").unwrap()],
            ..Default::default()
        };
        assert!(config.allows("127.0.0.1".parse::<IpAddr>().unwrap()));
        assert!(!config.allows("127.0.0.2".parse::<IpAddr>().unwrap()));
        assert!(!config.allows("10.0.0.1".parse::<IpAddr>().unwrap()));
        assert!(QueryConfig::default().allows("10.0.0.1".parse::<IpAddr>().unwrap()));
    }

    /// The per-address connection cap is shared by every accepted connection,
    /// and a dropped connection returns its slot.
    #[test]
    fn the_connection_limit_is_per_address_and_released() {
        use std::net::{IpAddr, Ipv4Addr};
        let here = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
        let elsewhere = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));

        let limiter = std::sync::Arc::new(ConnectionLimiter::new(1));
        let first = limiter.acquire(here).expect("the first connection fits");
        assert!(
            limiter.acquire(here).is_none(),
            "a second connection from the same address was allowed"
        );
        assert!(
            limiter.acquire(elsewhere).is_some(),
            "the cap applied across addresses"
        );
        drop(first);
        assert!(
            limiter.acquire(here).is_some(),
            "the slot was not released on close"
        );

        // 0 is the stock "unlimited" value.
        let unlimited = std::sync::Arc::new(ConnectionLimiter::new(0));
        assert!(unlimited.acquire(here).is_some());
        assert!(unlimited.acquire(here).is_some());
    }
}
