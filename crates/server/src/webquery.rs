//! WebQuery: the ServerQuery command set over HTTP.
//!
//! The official server speaks the same commands over three transports (raw
//! TCP, SSH and HTTP). This module adds the HTTP one: one request per
//! connection, JSON in and JSON out, authenticated with an API key. It is a
//! transport, not a second command implementation — every command still goes
//! through [`Dispatcher::handle`] with client id 0, the server/query caller.
//!
//! # The wire
//!
//! `GET /version`, `GET /1/serverinfo`, `GET /byid/1/serverinfo` and
//! `GET /byport/9987/serverinfo` all address a virtual server; the bare form
//! uses the first one. Parameters are either a query string (`?-topic&-icon`,
//! `?msg=Hello+World`) or a JSON body (`{"clid":[1,2]}`). A JSON array of
//! objects is several commands, the raw wire's `|` separated parts.
//!
//! The answer is `{"body":[{ "field": "value" }, …], "status": { "code": 0,
//! "message": "ok" }}`. Every body value is a string because that is what the
//! query syntax carries; the status code is the numeric error id. An error
//! reply omits `body`.
//!
//! # Authentication and scope
//!
//! The key comes from an `X-API-KEY` header or an `api-key` query parameter,
//! never from the JSON body. The stored form is `base64(SHA-256(key))`, the
//! official database's spelling. The scope is the integer bitmask from
//! `StoredApiKey`: 1 read, 2 write, 4 manage, with manage implying both lower
//! scopes. A command outside the key's scope is refused before it reaches the
//! dispatcher.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use base64::prelude::{Engine, BASE64_STANDARD};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::OwnedReadHalf;
use tokio::net::{TcpListener, TcpStream};
use tsproto_packets::commands::{CommandItem, CommandParser};

use crate::commands::{Dispatcher, ERROR_COMMAND_NOT_FOUND};
use crate::query::{ConnectionLimiter, QueryConfig};
use crate::store::StoredApiKey;
use crate::world::World;

/// Read-only scope bit.
pub const SCOPE_READ: u32 = 1;
/// Write scope bit.
pub const SCOPE_WRITE: u32 = 2;
/// Manage scope bit.
pub const SCOPE_MANAGE: u32 = 4;

/// The official query status for a command an API key may not run.
const STATUS_COMMAND_NOT_IN_SCOPE: u32 = 5120;
/// The official query status for a wrong API key.
const STATUS_INVALID_API_KEY: u32 = 5122;
/// The official query status for specifying a key twice.
const STATUS_DUPLICATE_API_KEY: u32 = 5123;
/// The official query status for no API key at all.
const STATUS_MISSING_API_KEY: u32 = 5124;
/// The generic invalid-parameter status WebQuery uses for bad paths and JSON.
const STATUS_INVALID_PARAMETER: u32 = 1538;

/// The maximum request body accepted, to keep a malformed client from making
/// the process allocate without bound.
const MAX_BODY_BYTES: usize = 1 << 20;

/// Who presented a valid key, and what it may do.
#[derive(Debug, Clone, Copy)]
pub struct ApiKeyIdentity {
    /// The key owner's database id, which `whoami` reports and `apikeyadd`
    /// uses when the request names no owner.
    pub owner: i64,
    /// The scope as the official bitmask.
    pub scope_bits: u32,
}

impl ApiKeyIdentity {
    /// The scope with the official implication applied.
    ///
    /// The stored bit is only the strongest scope — a manage key is 4, not 7 —
    /// but manage may do everything write may, and write may read. Expanding
    /// here is what makes `(bits & required) != 0` mean what the documentation
    /// says.
    pub fn effective_bits(self) -> u32 {
        if self.scope_bits & SCOPE_MANAGE != 0 {
            SCOPE_READ | SCOPE_WRITE | SCOPE_MANAGE
        } else if self.scope_bits & SCOPE_WRITE != 0 {
            SCOPE_READ | SCOPE_WRITE
        } else {
            SCOPE_READ
        }
    }

    /// Whether this key may run a command needing `required`.
    pub fn allows(self, required: u32) -> bool {
        self.effective_bits() & required != 0
    }
}

/// `base64(SHA-256(key))`, the official stored form.
pub fn hash_api_key(key: &str) -> String {
    use sha2::{Digest, Sha256};
    BASE64_STANDARD.encode(Sha256::digest(key.as_bytes()))
}

/// Whether a stored hash matches the plaintext key.
///
/// A stock database stores the 32-byte SHA-256 digest. Some older exports used
/// the 28-character base64(SHA-1) spelling, so a key whose hash decodes to 20
/// bytes is still accepted; any other length is not a hash this server knows
/// and is skipped rather than compared loosely.
fn hash_matches(stored: &str, key: &str) -> bool {
    let Ok(bytes) = BASE64_STANDARD.decode(stored) else {
        return false;
    };
    match bytes.len() {
        32 => {
            use sha2::{Digest, Sha256};
            let digest = Sha256::digest(key.as_bytes());
            digest.as_slice() == bytes.as_slice()
        }
        20 => {
            use sha1::{Digest, Sha1};
            let digest = Sha1::digest(key.as_bytes());
            digest.as_slice() == bytes.as_slice()
        }
        _ => false,
    }
}

/// Finds the key in any of `worlds`, nearest first.
///
/// A virtual server's own keys are in its world. The bootstrap key printed at
/// first start is instance-wide in spirit, so the caller passes the default
/// world last and a key minted there still works on `/2/…`.
pub fn find_api_key(worlds: &[&World], presented: &str) -> Option<ApiKeyIdentity> {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    for world in worlds {
        let found = world.with_state(|state| {
            state.api_keys.iter().find_map(|key| {
                if key.expires_at > 0 && now >= key.expires_at {
                    return None;
                }
                hash_matches(&key.hash, presented).then_some(ApiKeyIdentity {
                    owner: key.owner,
                    scope_bits: key.scope_bits(),
                })
            })
        });
        if found.is_some() {
            return found;
        }
    }
    None
}

/// Mints the first-start `manage` key for owner database id 1.
///
/// The plaintext is returned once; only the hash is stored. Nothing is minted
/// when a key already exists, so a restart does not invalidate the operator's
/// key.
pub fn mint_bootstrap_key(world: &World) -> Option<String> {
    world.with_state(|state| {
        if !state.api_keys.is_empty() {
            return None;
        }
        let key = crate::commands::random_token();
        let hash = hash_api_key(&key);
        let id = state.next_api_key_id;
        state.next_api_key_id += 1;
        state.api_keys.push(StoredApiKey {
            id,
            owner: 1,
            scope: "manage".to_string(),
            scope_bits: SCOPE_MANAGE,
            hash,
            created_at: time::OffsetDateTime::now_utc().unix_timestamp(),
            expires_at: 0,
        });
        Some(key)
    })
}

/// A WebQuery listener around one instance's dispatcher.
pub struct WebQueryServer {
    /// The instance dispatcher; path-scoped requests clone it for the selected
    /// virtual server.
    pub dispatcher: Arc<Dispatcher>,
    /// The query access rules and connection cap, shared with ServerQuery.
    pub config: QueryConfig,
    /// The per-address connection cap. See `max_connections_per_ip`.
    pub limiter: Arc<ConnectionLimiter>,
}

impl WebQueryServer {
    /// Builds a server with a fresh limiter from `config`.
    pub fn new(dispatcher: Arc<Dispatcher>, config: QueryConfig) -> Self {
        let limiter = Arc::new(ConnectionLimiter::new(config.max_connections_per_ip));
        Self {
            dispatcher,
            config,
            limiter,
        }
    }

    /// Builds a server using an existing limiter, so a process can share one
    /// cap between its query transports.
    pub fn with_limiter(
        dispatcher: Arc<Dispatcher>,
        config: QueryConfig,
        limiter: Arc<ConnectionLimiter>,
    ) -> Self {
        Self {
            dispatcher,
            config,
            limiter,
        }
    }

    /// Binds `address` and serves until the listener fails.
    pub async fn run(self, address: SocketAddr) -> io::Result<()> {
        let listener = TcpListener::bind(address).await?;
        serve(listener, self.dispatcher, self.config, self.limiter).await
    }

    /// Binds `address`, returns the port actually bound, and serves in the
    /// background. With port 0 the OS chooses.
    pub async fn run_on(self, address: SocketAddr) -> io::Result<u16> {
        let listener = TcpListener::bind(address).await?;
        let port = listener.local_addr()?.port();
        let dispatcher = self.dispatcher;
        let config = self.config;
        let limiter = self.limiter;
        tokio::spawn(async move {
            if let Err(e) = serve(listener, dispatcher, config, limiter).await {
                log::error!("WebQuery listener stopped: {e}");
            }
        });
        Ok(port)
    }
}

/// Serves WebQuery connections until the listener fails.
pub async fn serve(
    listener: TcpListener,
    dispatcher: Arc<Dispatcher>,
    config: QueryConfig,
    limiter: Arc<ConnectionLimiter>,
) -> io::Result<()> {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                log::warn!("WebQuery accept failed: {e}");
                continue;
            }
        };
        if !config.allows(peer.ip()) {
            log::warn!("WebQuery connection from {peer} refused by the IP allow/deny list");
            drop(stream);
            continue;
        }
        let dispatcher = dispatcher.clone();
        let limiter = limiter.clone();
        tokio::spawn(async move {
            // The guard borrows the limiter, so it cannot be moved across a
            // spawn. Taking it inside the task gives it the task's own lifetime
            // and drops it when the connection ends, which is the same release
            // point.
            let Some(_slot) = limiter.acquire(peer.ip()) else {
                log::warn!(
                    "WebQuery connection from {peer} refused: {} concurrent connection(s) per address is the limit",
                    limiter.max()
                );
                return;
            };
            if let Err(e) = handle(stream, &dispatcher).await {
                log::debug!("WebQuery connection from {peer} ended: {e}");
            }
        });
    }
}

/// One HTTP request, already parsed enough to route and authenticate.
struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// A complete HTTP response.
struct Response {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: String,
}

impl Response {
    fn json(status: u16, reason: &'static str, body: String) -> Self {
        Self {
            status,
            reason,
            content_type: "application/json",
            body,
        }
    }

    fn text(status: u16, reason: &'static str, body: String) -> Self {
        Self {
            status,
            reason,
            content_type: "text/plain; charset=utf-8",
            body,
        }
    }

    fn write(&self) -> String {
        format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            self.status,
            self.reason,
            self.content_type,
            self.body.len(),
            self.body
        )
    }
}

async fn handle(stream: TcpStream, dispatcher: &Arc<Dispatcher>) -> io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let Some(request) = read_request(&mut reader).await? else {
        return Ok(());
    };
    let response = respond(&request, dispatcher);
    write_half.write_all(response.write().as_bytes()).await?;
    write_half.flush().await?;
    Ok(())
}

async fn read_request(reader: &mut BufReader<OwnedReadHalf>) -> io::Result<Option<Request>> {
    let mut line = String::new();
    if reader.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    let request_line = line.trim_end_matches(['\r', '\n']).to_string();
    let Some((method, rest)) = request_line.split_once(' ') else {
        return Ok(Some(Request {
            method: String::new(),
            target: String::new(),
            headers: Vec::new(),
            body: Vec::new(),
        }));
    };
    let Some((target, _version)) = rest.split_once(' ') else {
        return Ok(Some(Request {
            method: method.to_string(),
            target: String::new(),
            headers: Vec::new(),
            body: Vec::new(),
        }));
    };
    let method = method.to_string();
    let target = target.to_string();

    let mut headers = Vec::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            break;
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }

    let content_length = headers
        .iter()
        .rev()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "request body too large",
        ));
    }
    let mut body = vec![0; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).await?;
    }

    Ok(Some(Request {
        method: method.to_string(),
        target: target.to_string(),
        headers,
        body,
    }))
}

/// Answers one request. Everything the transport decides happens here; the
/// command handlers below know nothing about HTTP.
fn respond(request: &Request, dispatcher: &Arc<Dispatcher>) -> Response {
    if request.method != "GET" && request.method != "POST" {
        return Response::text(
            400,
            "Bad Request",
            "invalid verb, only GET and POST are allowed.".to_string(),
        );
    }

    let (path, params) = split_target(&request.target);
    let route = match Route::parse(&path) {
        Ok(route) => route,
        Err(message) => return invalid_parameter(format!("unknown path: {message}")),
    };
    let target = match select_dispatcher(dispatcher, &route) {
        Ok(target) => target,
        Err(message) => return invalid_parameter(message),
    };

    let auth = match authenticate(request, &params, &target, dispatcher) {
        Ok(auth) => auth,
        Err(response) => return response,
    };

    let command = route.command();
    if let Some(response) = unsupported(command) {
        return response;
    }
    let required = required_scope(command);
    if !auth.allows(required) {
        return api_error(
            403,
            STATUS_COMMAND_NOT_IN_SCOPE,
            "command not in api key scope",
            "command not in api key scope",
        );
    }

    let commands = match command_arguments(request, &params) {
        Ok(commands) => commands,
        Err(message) => return invalid_parameter(message),
    };

    let (rows, status) = dispatch(&target, command, &commands, auth);
    let http_status = if status.code == STATUS_INVALID_PARAMETER {
        400
    } else {
        200
    };
    let reason = if http_status == 400 {
        "Bad Request"
    } else {
        "OK"
    };
    Response::json(
        http_status,
        reason,
        answer_json(if status.code == 0 { Some(rows) } else { None }, status),
    )
}

/// The route's command name and selected virtual server.
enum Route {
    Instance(String),
    Server(u64, String),
    Port(u16, String),
}

impl Route {
    fn parse(path: &str) -> Result<Self, String> {
        let decoded: Vec<String> = path
            .trim_start_matches('/')
            .split('/')
            .map(|segment| decode_component(segment, false))
            .collect();
        match decoded.as_slice() {
            [command] => {
                validate_command(command)?;
                Ok(Self::Instance(command.clone()))
            }
            [kind, id, command] if kind == "byid" => {
                let id = id
                    .parse::<u64>()
                    .map_err(|_| "invalid server id".to_string())?;
                validate_command(command)?;
                Ok(Self::Server(id, command.clone()))
            }
            [kind, port, command] if kind == "byport" => {
                let port = port
                    .parse::<u16>()
                    .map_err(|_| "invalid server port".to_string())?;
                validate_command(command)?;
                Ok(Self::Port(port, command.clone()))
            }
            [id, command] => {
                let id = id
                    .parse::<u64>()
                    .map_err(|_| "invalid server id".to_string())?;
                validate_command(command)?;
                Ok(Self::Server(id, command.clone()))
            }
            _ => Err(
                "expected /command, /sid/command, /byid/sid/command or /byport/port/command"
                    .to_string(),
            ),
        }
    }

    fn command(&self) -> &str {
        match self {
            Self::Instance(command) | Self::Server(_, command) | Self::Port(_, command) => command,
        }
    }
}

fn validate_command(command: &str) -> Result<(), String> {
    if command.is_empty()
        || !command
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err("invalid command name".to_string());
    }
    Ok(())
}

/// Splits a request target into a path and decoded query parameters.
fn split_target(target: &str) -> (String, Vec<(String, Option<String>)>) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let params = query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((name, value)) => (
                decode_component(name, true),
                Some(decode_component(value, true)),
            ),
            None => (decode_component(part, true), None),
        })
        .collect();
    (path.to_string(), params)
}

/// Percent-decodes one path or query component. `+` is a space only in the
/// query string, not in a path segment.
fn decode_component(input: &str, plus_is_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' if plus_is_space => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let high = hex(bytes[index + 1]);
                let low = hex(bytes[index + 2]);
                if let (Some(high), Some(low)) = (high, low) {
                    out.push(high << 4 | low);
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn select_dispatcher(root: &Arc<Dispatcher>, route: &Route) -> Result<Arc<Dispatcher>, String> {
    match route {
        Route::Instance(_) => Ok(root.clone()),
        Route::Server(id, _) => match root.select(*id) {
            Some(selected) => Ok(Arc::new(selected)),
            None => Err(format!("no virtual server with id {id}")),
        },
        Route::Port(port, _) => {
            let Some(registry) = root.registry.as_ref() else {
                return if root.config.port == *port {
                    Ok(root.clone())
                } else {
                    Err(format!("no virtual server on port {port}"))
                };
            };
            let matches: Vec<_> = registry
                .list()
                .into_iter()
                .filter(|server| server.config(root.config.port).port == *port)
                .collect();
            match matches.as_slice() {
                [] => Err(format!("no virtual server on port {port}")),
                [only] => Ok(Arc::new(Dispatcher::for_server(
                    registry.clone(),
                    only.id,
                    only.world.clone(),
                    only.config(root.config.port),
                    root.files_dir.clone(),
                    root.transfers.clone(),
                ))),
                _ => Err(format!(
                    "more than one virtual server is advertised on port {port}"
                )),
            }
        }
    }
}

/// Extracts the key from the header/query only, and checks it against the
/// selected server's world plus the instance's default world.
fn authenticate(
    request: &Request,
    params: &[(String, Option<String>)],
    target: &Dispatcher,
    root: &Dispatcher,
) -> Result<ApiKeyIdentity, Response> {
    let header_keys: Vec<&str> = request
        .headers
        .iter()
        .filter(|(name, _)| name == "x-api-key")
        .map(|(_, value)| value.as_str())
        .collect();
    let query_keys: Vec<&str> = params
        .iter()
        .filter(|(name, _)| name == "api-key")
        .map(|(_, value)| value.as_deref().unwrap_or(""))
        .collect();

    if header_keys.len() + query_keys.len() > 1 {
        return Err(api_error(
            400,
            STATUS_DUPLICATE_API_KEY,
            "api key has been specified more then once",
            "api key has been specified more then once",
        ));
    }
    let presented = header_keys
        .first()
        .copied()
        .or_else(|| query_keys.first().copied())
        .unwrap_or("")
        .trim();
    if presented.is_empty() {
        return Err(api_error(
            401,
            STATUS_MISSING_API_KEY,
            "missing apikey",
            "api key missing",
        ));
    }

    let worlds = [target.world.as_ref(), root.world.as_ref()];
    match find_api_key(&worlds, presented) {
        Some(identity) => Ok(identity),
        None => Err(api_error(
            401,
            STATUS_INVALID_API_KEY,
            "invalid api key",
            "invalid apikey",
        )),
    }
}

fn api_error(status: u16, code: u32, message: &str, extra: &str) -> Response {
    let reason = match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        _ => "Error",
    };
    Response::json(
        status,
        reason,
        answer_json(
            None,
            Status {
                code,
                message: message.to_string(),
                extra_message: Some(extra.to_string()),
            },
        ),
    )
}

fn invalid_parameter(extra: String) -> Response {
    Response::json(
        400,
        "Bad Request",
        answer_json(
            None,
            Status {
                code: STATUS_INVALID_PARAMETER,
                message: "invalid parameter".to_string(),
                extra_message: Some(extra),
            },
        ),
    )
}

/// The commands the HTTP transport does not carry, and how the official server
/// words the refusal.
fn unsupported(command: &str) -> Option<Response> {
    if command.starts_with("ft") {
        return Some(invalid_parameter(
            "file transfer commands are not available over WebQuery".to_string(),
        ));
    }
    match command {
        "help" | "use" => Some(api_error(
            403,
            STATUS_COMMAND_NOT_IN_SCOPE,
            "command not in api key scope",
            "command not in api key scope",
        )),
        "login" | "logout" | "quit" | "servernotifyregister" | "servernotifyunregister" => Some(
            invalid_parameter(format!("`{command}` is not available over WebQuery")),
        ),
        _ => None,
    }
}

/// The scope a command needs.
///
/// This follows the official WebQuery scope table for the command families it
/// names, with two deliberate practical choices: `serverinfo` and `serverlist`
/// are readable with a read key, because a monitoring key is expected to see
/// them. Group and permission-editing commands stay manage-only.
fn required_scope(command: &str) -> u32 {
    if command.starts_with("apikey")
        || command.starts_with("servergroup")
        || command.starts_with("channelgroup")
        || command.contains("perm")
        || matches!(
            command,
            "instanceedit"
                | "servercreate"
                | "serverdelete"
                | "serverstart"
                | "serverstop"
                | "serverprocessstop"
                | "serveridgetbyport"
                | "gm"
                | "serversnapshotcreate"
                | "serversnapshotdeploy"
                | "servertemppasswordadd"
                | "servertemppassworddel"
                | "setclientchannelgroup"
        )
    {
        return SCOPE_MANAGE;
    }

    if matches!(
        command,
        "serverinfo"
            | "serverlist"
            | "version"
            | "whoami"
            | "hostinfo"
            | "instanceinfo"
            | "bindinglist"
            | "serverrequestconnectioninfo"
            | "getconnectioninfo"
            | "servervariables"
            | "servergetvariables"
    ) || command.ends_with("list")
        || command.ends_with("info")
        || command.ends_with("find")
        || command.ends_with("search")
        || command.starts_with("clientget")
        || command.starts_with("permget")
    {
        return SCOPE_READ;
    }

    if command.ends_with("add")
        || command.ends_with("del")
        || command.ends_with("delete")
        || command.ends_with("edit")
        || command.ends_with("create")
        || command.ends_with("kick")
        || command.ends_with("poke")
        || command.ends_with("move")
        || command.ends_with("set")
        || command.ends_with("send")
        || command.ends_with("use")
        || command.starts_with("ban")
        || command.starts_with("complain")
        || command.starts_with("message")
        || command.starts_with("token")
        || command.starts_with("privilegekey")
        || command.starts_with("querylogin")
        || command.starts_with("log")
        || command.starts_with("custom")
        || command.starts_with("clientdb")
        || command.starts_with("clientupdate")
        || command.starts_with("clientsetserverquerylogin")
        || command.starts_with("sendtext")
    {
        return SCOPE_WRITE;
    }

    // An unknown but accepted command is treated as a write rather than as
    // readable: a new mutating command must not become open to a read key by
    // being absent from this table.
    SCOPE_WRITE
}

/// One command argument. A flag is written as a bare name; ordinary values are
/// written once per value so an array becomes the wire's repeated argument.
#[derive(Clone)]
struct Argument {
    name: String,
    values: Vec<String>,
    flag: bool,
}

/// Builds the command arguments from the query string and the JSON body.
fn command_arguments(
    request: &Request,
    params: &[(String, Option<String>)],
) -> Result<Vec<Vec<Argument>>, String> {
    let mut from_query = Vec::new();
    for (name, value) in params {
        if name == "api-key" {
            continue;
        }
        from_query.push(argument(name, value.clone()));
    }

    if request.body.is_empty() || request.body.iter().all(u8::is_ascii_whitespace) {
        return Ok(vec![from_query]);
    }
    let value: Value = serde_json::from_slice(&request.body)
        .map_err(|error| format!("invalid JSON body: {error}"))?;
    let commands = match value {
        Value::Object(object) => vec![args_from_object(&object)?],
        Value::Array(items) => {
            let mut commands = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::Object(object) => commands.push(args_from_object(&object)?),
                    _ => return Err("a JSON body array must contain objects".to_string()),
                }
            }
            commands
        }
        _ => return Err("a JSON body must be an object or an array of objects".to_string()),
    };

    // Query parameters are command arguments too. The body wins where it names
    // the same argument; otherwise the query string is added to every command.
    if commands.is_empty() {
        return Ok(vec![from_query]);
    }
    let mut commands = commands;
    for command in &mut commands {
        for query in &from_query {
            if !command.iter().any(|argument| argument.name == query.name) {
                command.push(query.clone());
            }
        }
    }
    Ok(commands)
}

fn argument(name: &str, value: Option<String>) -> Argument {
    if let Some(flag) = name.strip_prefix('-') {
        return Argument {
            name: flag.to_string(),
            values: Vec::new(),
            flag: true,
        };
    }
    match value {
        Some(value) => Argument {
            name: name.to_string(),
            values: vec![value],
            flag: false,
        },
        None => Argument {
            name: name.to_string(),
            values: Vec::new(),
            flag: true,
        },
    }
}

fn args_from_object(object: &Map<String, Value>) -> Result<Vec<Argument>, String> {
    let mut args = Vec::new();
    for (name, value) in object {
        if name == "api-key" {
            continue;
        }
        if let Some(flag) = name.strip_prefix('-') {
            args.push(Argument {
                name: flag.to_string(),
                values: Vec::new(),
                flag: true,
            });
            continue;
        }
        let values = match value {
            Value::Array(items) => items
                .iter()
                .map(json_scalar)
                .collect::<Result<Vec<_>, _>>()?,
            other => vec![json_scalar(other)?],
        };
        args.push(Argument {
            name: name.clone(),
            values,
            flag: false,
        });
    }
    Ok(args)
}

fn json_scalar(value: &Value) -> Result<String, String> {
    Ok(match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(true) => "1".to_string(),
        Value::Bool(false) => "0".to_string(),
        Value::Null => String::new(),
        Value::Array(_) | Value::Object(_) => {
            return Err("an array value may contain only strings and scalars".to_string())
        }
    })
}

fn command_body(name: &str, args: &[Argument], owner: i64) -> String {
    let mut args = args.to_vec();
    if matches!(name, "apikeyadd" | "apikeylist")
        && !args.iter().any(|argument| argument.name == "cldbid")
    {
        args.push(Argument {
            name: "cldbid".to_string(),
            values: vec![owner.to_string()],
            flag: false,
        });
    }

    let mut line = name.to_string();
    for argument in &args {
        if argument.name.is_empty() {
            continue;
        }
        if argument.flag {
            line.push(' ');
            line.push_str(&argument.name);
        } else if argument.values.is_empty() {
            line.push(' ');
            line.push_str(&argument.name);
            line.push('=');
        } else {
            for value in &argument.values {
                line.push(' ');
                line.push_str(&argument.name);
                line.push('=');
                line.push_str(&crate::query::escape(value));
            }
        }
    }
    line
}

/// The status carried by an `error` packet, or the synthetic success status.
struct Status {
    code: u32,
    message: String,
    extra_message: Option<String>,
}

impl Status {
    fn ok() -> Self {
        Self {
            code: 0,
            message: "ok".to_string(),
            extra_message: None,
        }
    }
}

fn dispatch(
    target: &Dispatcher,
    command: &str,
    commands: &[Vec<Argument>],
    auth: ApiKeyIdentity,
) -> (Vec<Map<String, Value>>, Status) {
    let mut rows = Vec::new();
    for arguments in commands {
        if command == "whoami" {
            rows.push(whoami_row(target, auth.owner));
            continue;
        }
        let body = command_body(command, arguments, auth.owner);
        let packets = target.handle(0, body.as_bytes());
        let (mut command_rows, status) = parse_packets(&packets);
        if status.code != 0 {
            let status = if status.code == ERROR_COMMAND_NOT_FOUND {
                Status {
                    code: STATUS_INVALID_PARAMETER,
                    message: "invalid parameter".to_string(),
                    extra_message: Some("command not found".to_string()),
                }
            } else {
                status
            };
            return (Vec::new(), status);
        }
        rows.append(&mut command_rows);
    }
    (rows, Status::ok())
}

fn whoami_row(dispatcher: &Dispatcher, owner: i64) -> Map<String, Value> {
    let channel = dispatcher.world.with_state(|state| state.default_channel());
    let uid = dispatcher.config.identity.to_pub().get_uid();
    let mut row = Map::new();
    row.insert("client_id".to_string(), Value::String("0".to_string()));
    row.insert(
        "client_channel_id".to_string(),
        Value::String(channel.to_string()),
    );
    row.insert(
        "client_nickname".to_string(),
        Value::String(if owner == 1 { "serveradmin" } else { "" }.to_string()),
    );
    row.insert(
        "client_database_id".to_string(),
        Value::String(owner.to_string()),
    );
    row.insert(
        "client_login_name".to_string(),
        Value::String("<internal>".to_string()),
    );
    row.insert(
        "client_origin_server_id".to_string(),
        Value::String("0".to_string()),
    );
    row.insert(
        "virtualserver_id".to_string(),
        Value::String(dispatcher.server_id.to_string()),
    );
    row.insert(
        "virtualserver_unique_identifier".to_string(),
        Value::String(uid),
    );
    row.insert(
        "virtualserver_port".to_string(),
        Value::String(dispatcher.config.port.to_string()),
    );
    row.insert(
        "virtualserver_status".to_string(),
        Value::String("online".to_string()),
    );
    row.insert(
        "client_unique_identifier".to_string(),
        Value::String(if owner == 1 { "serveradmin" } else { "" }.to_string()),
    );
    row.insert("client_type".to_string(), Value::String("1".to_string()));
    row
}

/// Turns the dispatcher's packets into JSON rows and the final error status.
fn parse_packets(
    packets: &[tsproto_packets::packets::OutPacket],
) -> (Vec<Map<String, Value>>, Status) {
    let mut rows = Vec::new();
    let mut status = Status::ok();
    for packet in packets {
        let content = packet.content();
        let (name, parser) = CommandParser::new(content);
        if name == b"error" {
            status = error_status(parser);
            continue;
        }
        let mut row = Map::new();
        for item in parser {
            match item {
                CommandItem::Argument(argument) => {
                    let field = String::from_utf8_lossy(argument.name()).into_owned();
                    let value = String::from_utf8_lossy(&argument.value().get()).into_owned();
                    row.insert(field, Value::String(value));
                }
                CommandItem::NextCommand => {
                    if !row.is_empty() {
                        rows.push(std::mem::take(&mut row));
                    }
                }
            }
        }
        if !row.is_empty() {
            rows.push(row);
        }
    }
    (rows, status)
}

fn error_status(parser: CommandParser<'_>) -> Status {
    let mut code = 0;
    let mut message = "ok".to_string();
    let mut extra_message = None;
    for item in parser {
        let CommandItem::Argument(argument) = item else {
            continue;
        };
        let name = String::from_utf8_lossy(argument.name());
        let value = String::from_utf8_lossy(&argument.value().get()).into_owned();
        match name.as_ref() {
            "id" => code = value.parse().unwrap_or(0),
            "msg" => message = value,
            "extra_message" => extra_message = Some(value),
            _ => {}
        }
    }
    Status {
        code,
        message,
        extra_message,
    }
}

fn answer_json(rows: Option<Vec<Map<String, Value>>>, status: Status) -> String {
    let mut answer = Map::new();
    if let Some(rows) = rows {
        if !rows.is_empty() {
            answer.insert(
                "body".to_string(),
                Value::Array(rows.into_iter().map(Value::Object).collect()),
            );
        }
    }
    let mut status_object = Map::new();
    status_object.insert("code".to_string(), Value::Number(status.code.into()));
    status_object.insert("message".to_string(), Value::String(status.message));
    if let Some(extra) = status.extra_message {
        status_object.insert("extra_message".to_string(), Value::String(extra));
    }
    answer.insert("status".to_string(), Value::Object(status_object));
    Value::Object(answer).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_hash_is_the_official_sha256_base64() {
        // The empty string, whose SHA-256 digest is well known.
        assert_eq!(
            hash_api_key(""),
            "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="
        );
        assert_eq!(hash_api_key("abc").len(), 44);
    }

    #[test]
    fn manage_expands_to_read_and_write() {
        let manage = ApiKeyIdentity {
            owner: 1,
            scope_bits: SCOPE_MANAGE,
        };
        assert!(manage.allows(SCOPE_READ));
        assert!(manage.allows(SCOPE_WRITE));
        assert!(manage.allows(SCOPE_MANAGE));
        let write = ApiKeyIdentity {
            owner: 1,
            scope_bits: SCOPE_WRITE,
        };
        assert!(write.allows(SCOPE_READ));
        assert!(write.allows(SCOPE_WRITE));
        assert!(!write.allows(SCOPE_MANAGE));
        let read = ApiKeyIdentity {
            owner: 1,
            scope_bits: SCOPE_READ,
        };
        assert!(read.allows(SCOPE_READ));
        assert!(!read.allows(SCOPE_WRITE));
    }

    #[test]
    fn flags_are_bare_names_and_arrays_repeat_the_argument() {
        let args = vec![
            Argument {
                name: "topic".to_string(),
                values: Vec::new(),
                flag: true,
            },
            Argument {
                name: "clid".to_string(),
                values: vec!["1".to_string(), "2".to_string()],
                flag: false,
            },
        ];
        assert_eq!(
            command_body("channellist", &args, 1),
            "channellist topic clid=1 clid=2"
        );
    }

    #[test]
    fn query_parameters_keep_escaped_values_out_of_the_body() {
        let (_, params) = split_target("/1/channellist?-topic&-icon&msg=Hello+World");
        let arguments = command_arguments(
            &Request {
                method: "GET".to_string(),
                target: "/1/channellist".to_string(),
                headers: Vec::new(),
                body: Vec::new(),
            },
            &params,
        )
        .expect("arguments");
        assert_eq!(arguments.len(), 1);
        assert_eq!(
            command_body("channellist", &arguments[0], 1),
            "channellist topic icon msg=Hello\\sWorld"
        );
    }

    /// Two virtual servers can share one advertised voice port in this
    /// registry. `/byport/port/…` must not guess which world was meant; the
    /// transport answers invalid parameter (1538) with the ambiguity in
    /// `extra_message`.
    #[test]
    fn an_ambiguous_port_is_refused_rather_than_guessed() {
        use crate::registry::Registry;
        use crate::store::Stored;
        use crate::transfer::Transfers;

        let registry = Registry::with_initial(Stored::fresh(9987));
        registry.create("second", 9987);
        let server = registry.default_server().expect("one server");
        let root = Arc::new(Dispatcher::for_server(
            registry.clone(),
            server.id,
            server.world.clone(),
            server.config(9987),
            std::path::PathBuf::from("files"),
            Transfers::new(30033, std::path::PathBuf::from("files")),
        ));
        let error = match select_dispatcher(&root, &Route::Port(9987, "serverinfo".to_string())) {
            Ok(_) => panic!("two servers on one port must not be guessed"),
            Err(error) => error,
        };
        assert!(error.contains("more than one"), "got {error}");
    }

    #[test]
    fn a_json_array_of_objects_is_several_commands() {
        let body = br#"[{"cid":"1"},{"cid":"2"}]"#;
        let commands = command_arguments(
            &Request {
                method: "POST".to_string(),
                target: "/1/channelinfo".to_string(),
                headers: Vec::new(),
                body: body.to_vec(),
            },
            &[],
        )
        .expect("commands");
        assert_eq!(commands.len(), 2);
        assert_eq!(
            command_body("channelinfo", &commands[0], 1),
            "channelinfo cid=1"
        );
        assert_eq!(
            command_body("channelinfo", &commands[1], 1),
            "channelinfo cid=2"
        );
    }
}
