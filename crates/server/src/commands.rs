//! Turning the commands a client sends into replies and broadcasts.
//!
//! Every command gets an `error` packet at the end, carrying the `return_code`
//! the client wrote. That is not politeness: `tsclientlib` pairs a reply with its
//! request by that code, so a command answered without one leaves the caller
//! waiting until its timeout and looks like a dropped packet.
//!
//! # Ordering
//!
//! A reply that carries data goes out *before* the `error` packet, because the
//! client stops reading a response at the error. A broadcast goes to the other
//! sessions, never to the one that caused it — except where the protocol says
//! otherwise (`notifycliententerview` for the joining client itself), which each
//! handler decides explicitly.
//!
//! # What is implemented
//!
//! The commands a client needs to become usable: the lists it asks for on
//! connect, moves, nickname and mute changes, channel create/edit/delete. Anything
//! else is answered with `command not found` rather than silence, so a shell
//! shows an error instead of a spinner.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use tsproto_packets::commands::{CommandItem, CommandParser};
use tsproto_packets::packets::{OutCommand, OutPacket};
use tsproto_types::crypto::EccKeyPrivP256;

use crate::permissions;
use crate::wire::{WriteArg, command as new_command, nameless};
use crate::world::{Channel, Client, EventCategory, Group, State, World};

/// `client_idle_time` in milliseconds, or zero before the first command.
///
/// A live client starts with `last_activity == 0`; subtracting it from the
/// current epoch printed the epoch itself as an "idle time" of decades. Zero is
/// the honest value until the server has seen a command from that client.
fn client_idle_ms(last_activity: i64, now: i64) -> i64 {
    if last_activity > 0 {
        now.saturating_sub(last_activity).max(0) * 1000
    } else {
        0
    }
}

/// What the server calls itself.
/// Unix seconds when this process started, for `instance_uptime`.
///
/// The binary marks it at startup; a test or embedder that never marks it gets
/// "now" on the first read, which is still a truthful lower bound.
static INSTANCE_STARTED: std::sync::OnceLock<i64> = std::sync::OnceLock::new();

/// How a stock server names its host OS in `virtualserver_platform`.
///
/// Rust says `macos`, `linux` and `windows`; the 3.x servers say `OS X`,
/// `Linux` and `Windows`. A client shows this string verbatim.
pub fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "OS X",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    }
}

pub fn mark_instance_start() {
    let _ = INSTANCE_STARTED.set(time::OffsetDateTime::now_utc().unix_timestamp());
}

pub fn instance_started_at() -> i64 {
    *INSTANCE_STARTED.get_or_init(|| time::OffsetDateTime::now_utc().unix_timestamp())
}

/// What the server calls itself.
/// The wire value for an unlimited bandwidth or quota setting.
///
/// The server keeps `0` for "no limit" internally (the transfer code treats it
/// that way); a stock server reports `u64::MAX` in `serverinfo`. The client
/// displays that as unlimited, while a literal 0 reads as a zero allowance.
fn unlimited(value: u64) -> u64 {
    if value == 0 { u64::MAX } else { value }
}

/// Average packet loss and ping over the voice clients of one server.
///
/// The protocol reports one number per class for the whole virtual server. Each
/// client contributes the mean of both directions, because the server measures
/// client→server itself while the client reports server→client. ServerQuery
/// connections are left out: they have no voice transport to measure.
#[derive(Clone, Copy, Default)]
struct VoiceAverages {
    speech: f32,
    keepalive: f32,
    control: f32,
    total: f32,
    ping: f32,
}

fn voice_averages(world: &World) -> VoiceAverages {
    let (clients, speech, keepalive, control, total, ping) = world.with_state(|state| {
        let mut clients = 0u32;
        let (mut speech, mut keepalive, mut control, mut total, mut ping) =
            (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for client in state.clients.values().filter(|c| c.client_type == 0) {
            let stats = &client.connection;
            clients += 1;
            speech += (stats.packetloss_s2c_speech + stats.packetloss_c2s_speech) / 2.0;
            keepalive += (stats.packetloss_s2c_keepalive + stats.packetloss_c2s_keepalive) / 2.0;
            control += (stats.packetloss_s2c_control + stats.packetloss_c2s_control) / 2.0;
            total += (stats.packetloss_s2c_total + stats.packetloss_c2s_total) / 2.0;
            ping += stats.ping;
        }
        (clients, speech, keepalive, control, total, ping)
    });
    if clients == 0 {
        return VoiceAverages::default();
    }
    let count = clients as f32;
    VoiceAverages {
        speech: speech / count,
        keepalive: keepalive / count,
        control: control / count,
        total: total / count,
        ping: ping / count,
    }
}

/// The connection counters `serverrequestconnectioninfo` sums over the instance.
#[derive(Clone, Copy, Default)]
struct ConnectionTotals {
    packets_sent: u64,
    bytes_sent: u64,
    packets_received: u64,
    bytes_received: u64,
    bandwidth_sent_second: u64,
    bandwidth_sent_minute: u64,
    bandwidth_received_second: u64,
    bandwidth_received_minute: u64,
    filetransfer_bytes_sent: u64,
    filetransfer_bytes_received: u64,
}

fn connection_totals(world: &World) -> ConnectionTotals {
    world.with_state(|state| {
        let mut totals = ConnectionTotals {
            // File transfers are counted by the transfer code; from the
            // server's side an upload arrives and a download is sent.
            filetransfer_bytes_sent: state.bytes_downloaded,
            filetransfer_bytes_received: state.bytes_uploaded,
            ..ConnectionTotals::default()
        };
        for client in state.clients.values() {
            let stats = &client.connection;
            totals.packets_sent += stats.packets_sent_speech
                + stats.packets_sent_keepalive
                + stats.packets_sent_control;
            totals.bytes_sent +=
                stats.bytes_sent_speech + stats.bytes_sent_keepalive + stats.bytes_sent_control;
            totals.packets_received += stats.packets_received_speech
                + stats.packets_received_keepalive
                + stats.packets_received_control;
            totals.bytes_received += stats.bytes_received_speech
                + stats.bytes_received_keepalive
                + stats.bytes_received_control;
            totals.bandwidth_sent_second += stats.bandwidth_sent_second_speech
                + stats.bandwidth_sent_second_keepalive
                + stats.bandwidth_sent_second_control;
            totals.bandwidth_sent_minute += stats.bandwidth_sent_minute_speech
                + stats.bandwidth_sent_minute_keepalive
                + stats.bandwidth_sent_minute_control;
            totals.bandwidth_received_second += stats.bandwidth_received_second_speech
                + stats.bandwidth_received_second_keepalive
                + stats.bandwidth_received_second_control;
            totals.bandwidth_received_minute += stats.bandwidth_received_minute_speech
                + stats.bandwidth_received_minute_keepalive
                + stats.bandwidth_received_minute_control;
        }
        totals
    })
}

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
    pub settings: crate::settings::ServerSettings,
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

/// Handles commands for one server instance.
pub struct Dispatcher {
    pub world: Arc<World>,
    pub config: ServerConfig,
    /// Where channel file trees live on disk.
    pub files_dir: std::path::PathBuf,
    /// The pending TCP transfers and the port they listen on.
    pub transfers: Arc<crate::transfer::Transfers>,
    /// The lines `logview` reads, and the switches that decide what is recorded.
    pub log: Arc<crate::log::Log>,
    /// Set by `serverprocessstop`, so the process can shut down.
    ///
    /// A dispatcher cannot end its own process — it is called from inside a
    /// session — so it raises a flag the binary watches. A test dispatcher leaves
    /// it unset and ignores it.
    pub shutdown: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// The virtual server this dispatcher serves, and every other server on the
    /// instance. A dispatcher without a registry serves one world and cannot
    /// create or delete servers — the tests and a single-server embedder use it.
    pub registry: Option<Arc<crate::registry::Registry>>,
    /// This server's id, when it came from a registry.
    pub server_id: u64,
    /// Rebinds the live voice UDP socket, when the process wired one up.
    ///
    /// `serveredit virtualserver_port` calls this to start listening on a new
    /// port; tests and the query dispatcher leave it `None`, in which case the
    /// value is stored and reported but the socket does not move.
    pub voice_bind: Option<Arc<dyn Fn(u16) -> std::io::Result<u16> + Send + Sync>>,
}

/// A command body, split into its name and its arguments.
///
/// Values are stored **unescaped**. The wire escapes `\s`, `\/`, `\p` and the
/// rest, and a handler that saw the raw bytes would compare a channel path
/// against `\/` and never match. `get` is therefore the unescaped value;
/// `get_raw` is the escape-preserving form for the rare caller that needs the
/// exact bytes.
pub struct Command<'a> {
    pub name: &'a [u8],
    /// Unescaped `(name, value)` pairs, for every handler that wants the value.
    pub args: Vec<(&'a [u8], Vec<u8>)>,
    /// The `|`-separated parts of a command, in order. A plain command has
    /// exactly one. Later parts routinely omit the fields the first part
    /// carries (`cgid`, `continueonerror`), so [`CommandPart`] falls back to
    /// the first part for anything a later part does not name itself.
    pub parts: Vec<Vec<(&'a [u8], Vec<u8>)>>,
}

/// A field readable from either a whole command or one `|`-separated part.
trait Fields {
    fn field(&self, name: &str) -> Option<&[u8]>;

    /// An argument as text, empty when absent.
    fn text(&self, name: &str) -> String {
        self.field(name)
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .unwrap_or_default()
    }

    /// A numeric argument.
    fn number<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.field(name)
            .and_then(|v| std::str::from_utf8(v).ok())
            .and_then(|v| v.parse().ok())
    }

    /// A boolean argument, which TeamSpeak writes as `0` or `1`.
    ///
    /// A bare flag with no value means "true", which is how options like
    /// `-voice` are sent; the parser turns `-voice` into an argument named
    /// `voice` with an empty value.
    fn flag(&self, name: &str) -> Option<bool> {
        let value = self.field(name)?;
        Some(match value {
            b"" => true,
            b"0" => false,
            _ => true,
        })
    }
}

impl Fields for Command<'_> {
    fn field(&self, name: &str) -> Option<&[u8]> {
        self.get(name)
    }
}

impl Fields for CommandPart<'_, '_> {
    fn field(&self, name: &str) -> Option<&[u8]> {
        self.get(name)
    }
}

impl<'a> Command<'a> {
    pub fn parse(content: &'a [u8]) -> Self {
        let (name, mut items) = CommandParser::new(content);
        let mut args = Vec::new();
        let mut parts: Vec<Vec<(&'a [u8], Vec<u8>)>> = Vec::new();
        let mut current = Vec::new();
        for item in &mut items {
            match item {
                CommandItem::Argument(arg) => {
                    let key = arg.name();
                    let value = arg.value().get().into_owned();
                    args.push((key, value.clone()));
                    current.push((key, value));
                }
                CommandItem::NextCommand => {
                    parts.push(std::mem::take(&mut current));
                }
            }
        }
        parts.push(current);
        Self { name, args, parts }
    }

    /// An argument's unescaped bytes.
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.args
            .iter()
            .find(|(k, _)| *k == name.as_bytes())
            .map(|(_, v)| v.as_slice())
    }

    /// An argument as text, empty when absent.
    pub fn text(&self, name: &str) -> String {
        self.get(name)
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .unwrap_or_default()
    }

    /// A numeric argument.
    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.get(name)
            .and_then(|v| std::str::from_utf8(v).ok())
            .and_then(|v| v.parse().ok())
    }

    /// A boolean argument, which TeamSpeak writes as `0` or `1`.
    ///
    /// A bare flag with no value means "true", which is how options like
    /// `-voice` are sent; the parser turns `-voice` into an argument named
    /// `voice` with an empty value.
    pub fn flag(&self, name: &str) -> Option<bool> {
        let value = self.get(name)?;
        Some(match value {
            b"" => true,
            b"0" => false,
            _ => true,
        })
    }

    /// One `|`-separated part, with the first part as the fallback for the
    /// fields the sender only wrote once (`cgid`, `continueonerror`).
    pub fn part(&self, index: usize) -> CommandPart<'a, '_> {
        let base = self
            .parts
            .first()
            .map(|part| part.as_slice())
            .unwrap_or(&[]);
        let own = self
            .parts
            .get(index)
            .map(|part| part.as_slice())
            .unwrap_or(&[]);
        CommandPart {
            name: self.name,
            base,
            own,
        }
    }

    /// Every part, in the order the sender wrote them.
    pub fn part_iter(&self) -> impl Iterator<Item = CommandPart<'a, '_>> {
        let base = self
            .parts
            .first()
            .map(|part| part.as_slice())
            .unwrap_or(&[]);
        self.parts.iter().map(move |own| CommandPart {
            name: self.name,
            base,
            own: own.as_slice(),
        })
    }
}

/// One `|`-separated part of a command.
///
/// A later part may name only the field that differs (`permid=148`) and rely
/// on the first part for the rest (`cgid=7`, `continueonerror`). That is how
/// the stock client batches permission edits, and reading each part through
/// this view is what makes all of them land instead of only the first.
#[derive(Clone, Copy)]
pub struct CommandPart<'a, 'b> {
    pub name: &'a [u8],
    base: &'b [(&'a [u8], Vec<u8>)],
    own: &'b [(&'a [u8], Vec<u8>)],
}

impl<'a, 'b> CommandPart<'a, 'b> {
    fn get(&self, name: &str) -> Option<&[u8]> {
        self.own
            .iter()
            .chain(self.base.iter())
            .find(|(k, _)| *k == name.as_bytes())
            .map(|(_, v)| v.as_slice())
    }
}

impl Dispatcher {
    /// A dispatcher with the default file root and a transfer table.
    pub fn new(world: Arc<World>, config: ServerConfig) -> Self {
        let files_dir = std::path::PathBuf::from("files");
        let transfers = crate::transfer::Transfers::new(30033, files_dir.clone());
        Self {
            world,
            config,
            files_dir,
            transfers,
            log: crate::log::Log::new(),
            shutdown: None,
            registry: None,
            server_id: 1,
            voice_bind: None,
        }
    }

    /// A dispatcher for one server in a registry.
    pub fn for_server(
        registry: Arc<crate::registry::Registry>,
        server_id: u64,
        world: Arc<World>,
        config: ServerConfig,
        files_dir: std::path::PathBuf,
        transfers: Arc<crate::transfer::Transfers>,
    ) -> Self {
        Self {
            world,
            config,
            files_dir,
            transfers,
            log: crate::log::Log::new(),
            shutdown: None,
            registry: Some(registry),
            server_id,
            voice_bind: None,
        }
    }

    /// A dispatcher with explicit file settings.
    pub fn with_files(
        world: Arc<World>,
        config: ServerConfig,
        files_dir: std::path::PathBuf,
        transfers: Arc<crate::transfer::Transfers>,
    ) -> Self {
        Self {
            world,
            config,
            files_dir,
            transfers,
            log: crate::log::Log::new(),
            shutdown: None,
            registry: None,
            server_id: 1,
            voice_bind: None,
        }
    }

    /// A dispatcher bound to one virtual server, or `None` when this instance
    /// has no registry or no such server.
    ///
    /// A query connection selects a server with `use sid=`; every command after
    /// that has to run against *that* server's world, not the first one. Cloning
    /// the shared parts and swapping the world is how a single dispatcher serves
    /// any server on the instance.
    pub fn select(&self, server_id: u64) -> Option<Dispatcher> {
        let registry = self.registry.as_ref()?;
        let server = registry.get(server_id)?;
        let mut selected = Dispatcher::for_server(
            registry.clone(),
            server.id,
            server.world.clone(),
            server.config(self.config.port),
            self.files_dir.clone(),
            self.transfers.clone(),
        );
        selected.shutdown = self.shutdown.clone();
        selected.voice_bind = self.voice_bind.clone();
        Some(selected)
    }

    /// Installs the voice-port rebind hook (see [`Dispatcher::voice_bind`]).
    pub fn set_voice_bind(&mut self, bind: Arc<dyn Fn(u16) -> std::io::Result<u16> + Send + Sync>) {
        self.voice_bind = Some(bind);
    }

    /// Asks the process to stop, if this dispatcher has a shutdown flag.
    pub fn request_shutdown(&self) {
        if let Some(flag) = &self.shutdown {
            flag.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    /// Handles one command and returns the packets to send back to its sender.
    ///
    /// Broadcasts are sent from here through the world; the returned packets are
    /// only for the client that asked.
    pub fn handle(&self, client_id: u16, content: &[u8]) -> Vec<OutPacket> {
        let command = Command::parse(content);
        let return_code = command.text("return_code");

        let mut out = Vec::new();
        // Antiflood runs before anything else. A caller over the threshold is
        // refused with `client is flooding` unless it holds
        // `b_client_ignore_antiflood`, which is how an operator's script is
        // exempted from a limit meant for misbehaving clients. Client 0 (the
        // query) is skipped here too.
        if client_id != 0 {
            let exempt = self.world.with_state(|state| {
                state.client_allows(client_id, crate::perm::known::b_client_ignore_antiflood())
            });
            if !exempt && self.world.antiflood_blocks(client_id) {
                out.push(error_packet(ERROR_CLIENT_IS_FLOODING, &return_code));
                return out;
            }
        }
        // The permission check runs before the handler, so a refused command
        // never touches the world. Client 0 is the server/query itself, which
        // bypasses the check — a query connection has already logged in.
        let result = if client_id != 0 {
            // The command's own permission, when it has one.
            if let Some(permid) = self.required_permission(client_id, &command) {
                let allowed = self
                    .world
                    .with_state(|state| state.client_allows(client_id, permid));
                if !allowed {
                    log::debug!(
                        "client {client_id} lacks {} for {}",
                        permissions::name(permid),
                        String::from_utf8_lossy(command.name)
                    );
                    out.push(missing_permission_packet(permid, &return_code));
                    return out;
                }
            }
            // A command with many optional fields has one permission per field.
            // This runs even when the command itself needs nothing: `clientmove`
            // of yourself and a top-level `channelcreate` are allowed without a
            // command permission, but the fields they carry still have theirs.
            if let Some((permid, field)) = self.field_refusal(client_id, &command) {
                log::debug!(
                    "client {client_id} lacks {} for {}={}",
                    permissions::name(permid),
                    String::from_utf8_lossy(command.name),
                    field
                );
                out.push(missing_permission_packet(permid, &return_code));
                return out;
            }
            self.dispatch(client_id, &command, &mut out)
        } else {
            self.dispatch(client_id, &command, &mut out)
        };

        if result == ERROR_INSUFFICIENT_PERMISSIONS && !out.is_empty() {
            // A permission refusal pushes its own packet, which already carries
            // the code and the permission; a trailing `error` would be a second,
            // emptier answer. The `!out.is_empty()` matters: the talk-power
            // error shares the numeric value (0x0a08) but is a *channel* refusal
            // that pushes nothing itself, so it must fall through to the normal
            // `error` packet or the client gets no answer at all.
            //
            // The handler pushes its refusal and returns immediately, so it is
            // the last packet here. Echo the request's `return_code` on it: a
            // handler does not have the request's code, and a client that sent
            // one cannot attribute an uncorrelated `error id=2568` — it reports
            // the command as unanswered instead of refused. Doing it here fixes
            // every handler at once rather than threading the code through each
            // refusal.
            if !return_code.is_empty()
                && let Some(packet) = out.last_mut()
            {
                let needs_echo = packet.content().starts_with(b"error")
                    && !packet.content().windows(12).any(|w| w == b"return_code=");
                if needs_echo {
                    packet.data_mut().extend_from_slice(b" return_code=");
                    packet.data_mut().extend_from_slice(return_code.as_bytes());
                }
            }
            return out;
        }
        // A nameless reply (`response=true`, no `notify`) is matched to its
        // request by the `return_code` the request wrote. Without echoing it on
        // the body, a multi-part answer like `clientinfo` cannot be tied to the
        // ids that were asked for, and the client drops the correlation.
        if !return_code.is_empty() {
            for packet in &mut out {
                let is_nameless = !packet.content().starts_with(b"notify")
                    && !packet.content().starts_with(b"error");
                if is_nameless && !packet.content().windows(12).any(|w| w == b"return_code=") {
                    let mut patched = packet.clone();
                    patched.data_mut().extend_from_slice(b" return_code=");
                    patched.data_mut().extend_from_slice(return_code.as_bytes());
                    *packet = patched;
                }
            }
        }
        out.push(error_packet(result, &return_code));
        out
    }

    /// The permission a command needs, or `None` when anyone may run it.
    ///
    /// Only the commands that change something are listed. Everything read-only
    /// is open to any connected client, which is what a stock server allows for
    /// the lists a client asks for on connect.
    /// The permission a `serveredit` field needs, or `None` for one with no
    /// dedicated permission (the caller's own name/welcome message are gated by
    /// `b_virtualserver_modify_name`, which `required_permission` already asks).
    ///
    /// Each field maps to the permission the official table gives it, so changing
    /// the server password does not ride on the right to rename the server.
    fn server_edit_permission(name: &[u8]) -> Option<u32> {
        use crate::perm::known;
        Some(match name {
            b"virtualserver_name" | b"virtualserver_name_phonetic" => {
                known::b_virtualserver_modify_name()
            }
            b"virtualserver_welcomemessage" => known::b_virtualserver_modify_welcomemessage(),
            b"virtualserver_maxclients" => known::b_virtualserver_modify_maxclients(),
            b"virtualserver_password" => known::b_virtualserver_modify_password(),
            b"virtualserver_hostmessage" | b"virtualserver_hostmessage_mode" => {
                known::b_virtualserver_modify_hostmessage()
            }
            b"virtualserver_hostbanner_url"
            | b"virtualserver_hostbanner_gfx_url"
            | b"virtualserver_hostbanner_gfx_interval"
            | b"virtualserver_hostbanner_mode" => known::b_virtualserver_modify_hostbanner(),
            b"virtualserver_hostbutton_tooltip"
            | b"virtualserver_hostbutton_url"
            | b"virtualserver_hostbutton_gfx_url" => known::b_virtualserver_modify_hostbutton(),
            // Assigning an icon is two rights: the server icon field needs
            // `b_virtualserver_modify_icon_id`, and the icon itself has to be
            // one this server stores, which is what `b_icon_manage` governs.
            b"virtualserver_icon_id" => known::b_virtualserver_modify_icon_id(),
            b"virtualserver_nickname" => known::b_virtualserver_modify_nickname(),
            b"virtualserver_weblist_enabled" => known::b_virtualserver_modify_weblist(),
            b"virtualserver_autostart" => known::b_virtualserver_modify_autostart(),
            b"virtualserver_min_client_version" => {
                known::b_virtualserver_modify_min_client_version()
            }
            b"virtualserver_priority_speaker_dimm_modificator" => {
                known::b_virtualserver_modify_priority_speaker_dimm_modificator()
            }
            b"virtualserver_min_clients_in_channel_before_forced_silence" => {
                known::b_virtualserver_modify_channel_forced_silence()
            }
            b"virtualserver_channel_temp_delete_delay_default" => {
                known::b_virtualserver_modify_channel_temp_delete_delay_default()
            }
            b"virtualserver_complain_autoban_count"
            | b"virtualserver_complain_autoban_time"
            | b"virtualserver_complain_remove_time" => known::b_virtualserver_modify_complain(),
            b"virtualserver_default_server_group" => {
                known::b_virtualserver_modify_default_servergroup()
            }
            b"virtualserver_default_channel_group" => {
                known::b_virtualserver_modify_default_channelgroup()
            }
            b"virtualserver_default_channel_admin_group" => {
                known::b_virtualserver_modify_default_channeladmingroup()
            }
            b"virtualserver_log_client"
            | b"virtualserver_log_query"
            | b"virtualserver_log_channel"
            | b"virtualserver_log_permissions"
            | b"virtualserver_log_server"
            | b"virtualserver_log_filetransfer" => known::b_virtualserver_modify_log_settings(),
            b"virtualserver_reserved_slots" => known::b_virtualserver_modify_reserved_slots(),
            b"virtualserver_needed_identity_security_level" => {
                known::b_virtualserver_modify_needed_identity_security_level()
            }
            b"virtualserver_antiflood_points_tick_reduce"
            | b"virtualserver_antiflood_points_needed_command_block"
            | b"virtualserver_antiflood_points_needed_ip_block" => {
                known::b_virtualserver_modify_antiflood()
            }
            // The two quotas are `_ft_quotas`; the two bandwidth caps are
            // `_ft_settings` — a different permission, and they were gated on
            // the quota one before, which let a client that could change the
            // quota also change the bandwidth.
            b"virtualserver_upload_quota" | b"virtualserver_download_quota" => {
                known::b_virtualserver_modify_ft_quotas()
            }
            b"virtualserver_max_upload_total_bandwidth"
            | b"virtualserver_max_download_total_bandwidth" => {
                known::b_virtualserver_modify_ft_settings()
            }
            b"virtualserver_port" => known::b_virtualserver_modify_port(),
            b"virtualserver_machine_id" => known::b_virtualserver_change_machine_id(),
            b"virtualserver_integrations" => known::b_virtualserver_modify_integrations(),
            b"virtualserver_template_id" => known::b_virtualserver_change_template(),
            b"virtualserver_codec_encryption_mode" => {
                known::b_virtualserver_modify_codec_encryption_mode()
            }
            _ => return None,
        })
    }

    /// The `b_channel_create_modify_with_codec_*` permission for a codec.
    ///
    /// The wire codec numbers are the order in `CodecType`: 0 Speex narrowband,
    /// 1 Speex wideband, 2 Speex ultrawideband, 3 CELT mono, 4 Opus voice,
    /// 5 Opus music. A stock Guest holds only the Opus-voice one, so creating a
    /// channel with a codec the caller has no right to is what this refuses.
    fn codec_create_permission(codec: u32) -> Option<u32> {
        use crate::perm::known;
        Some(match codec {
            0 => known::b_channel_create_modify_with_codec_speex8(),
            1 => known::b_channel_create_modify_with_codec_speex16(),
            2 => known::b_channel_create_modify_with_codec_speex32(),
            3 => known::b_channel_create_modify_with_codec_celtmono48(),
            4 => known::b_channel_create_modify_with_codec_opusvoice(),
            5 => known::b_channel_create_modify_with_codec_opusmusic(),
            _ => return None,
        })
    }

    /// The permission a `channelcreate` field needs.
    ///
    /// Creating a channel carries its own set of `b_channel_create_with_*`
    /// permissions, which are distinct from the `b_channel_modify_*` ones that
    /// edit the same attribute afterwards. A stock Guest holds several of the
    /// create ones (topic, password, maxclients) but none of the modify ones, so
    /// mapping create onto modify would refuse a guest a channel it is allowed
    /// to make.
    fn channel_create_permission(name: &[u8]) -> Option<u32> {
        use crate::perm::known;
        Some(match name {
            b"channel_topic" => known::b_channel_create_with_topic(),
            b"channel_description" => known::b_channel_create_with_description(),
            b"channel_password" | b"channel_flag_password" => {
                known::b_channel_create_with_password()
            }
            b"channel_order" => known::b_channel_create_with_sortorder(),
            b"channel_maxclients" => known::b_channel_create_with_maxclients(),
            b"channel_maxfamilyclients" => known::b_channel_create_with_maxfamilyclients(),
            b"channel_needed_talk_power" => known::b_channel_create_with_needed_talk_power(),
            b"channel_flag_default" => known::b_channel_create_with_default(),
            b"channel_flag_private" => known::b_channel_create_private(),
            // The lifetime of the new channel.
            b"channel_flag_permanent" => known::b_channel_create_permanent(),
            b"channel_flag_semi_permanent" => known::b_channel_create_semi_permanent(),
            b"channel_flag_temporary" => known::b_channel_create_temporary(),
            _ => return None,
        })
    }

    /// The permission a `channeledit` / `channelcreate` field needs.
    fn channel_field_permission(name: &[u8]) -> Option<u32> {
        use crate::perm::known;
        Some(match name {
            b"channel_name" | b"channel_name_phonetic" => known::b_channel_modify_name(),
            b"channel_topic" => known::b_channel_modify_topic(),
            b"channel_description" => known::b_channel_modify_description(),
            b"channel_password" | b"channel_flag_password" => known::b_channel_modify_password(),
            b"channel_order" => known::b_channel_modify_sortorder(),
            b"channel_maxclients" => known::b_channel_modify_maxclients(),
            b"channel_maxfamilyclients" => known::b_channel_modify_maxfamilyclients(),
            b"channel_codec" => known::b_channel_modify_codec(),
            b"channel_codec_quality" => known::b_channel_modify_codec_quality(),
            b"channel_codec_latency_factor" => known::b_channel_modify_codec_latency_factor(),
            b"channel_delete_delay" => known::b_channel_modify_temp_delete_delay(),
            b"channel_flag_default" => known::b_channel_modify_make_default(),
            b"channel_needed_talk_power" => known::b_channel_modify_needed_talk_power(),
            b"cpid" => known::b_channel_modify_parent(),
            b"channel_flag_permanent" => known::b_channel_modify_make_permanent(),
            b"channel_flag_semi_permanent" => known::b_channel_modify_make_semi_permanent(),
            _ => return None,
        })
    }

    /// The permission a `clientedit` / `clientdbedit` field needs.
    ///
    /// A description is the one field with a self-service split: editing your
    /// own needs `b_client_modify_own_description`, editing someone else's needs
    /// `b_client_modify_description`. That cannot be decided from the field name
    /// alone, so `field_refusal` handles it separately; this map covers the
    /// fields that are the same permission whoever they are aimed at.
    fn client_field_permission(name: &[u8]) -> Option<u32> {
        use crate::perm::known;
        Some(match name {
            b"client_nickname" | b"client_nickname_phonetic" | b"client_icon_id" => {
                known::b_client_modify_dbproperties()
            }
            b"client_is_talker" => known::i_client_talk_power(),
            _ => return None,
        })
    }

    /// Every field of a command that needs a permission, and the permission.
    ///
    /// Used by the handlers that accept many optional fields, so a check is
    /// driven by what was actually sent rather than a single blanket permission.
    /// Whether a `channelcreate` field asks for anything its permission gates.
    ///
    /// The create dialog submits its whole form: an empty password, the
    /// unchosen lifetime flags, and the default limits. Requiring a right for
    /// those made a plain "name only" create need nearly every `b_channel_*`
    /// create permission, which a stock Guest and Normal do not have.
    fn create_field_matters(command: &Command, name: &str) -> bool {
        match name {
            "channel_password"
            | "channel_topic"
            | "channel_description"
            | "channel_name_phonetic" => command.get(name).map(|v| !v.is_empty()).unwrap_or(false),
            "channel_flag_permanent"
            | "channel_flag_semi_permanent"
            | "channel_flag_default"
            | "channel_flag_private" => command.flag(name).unwrap_or(false),
            "channel_maxclients" | "channel_maxfamilyclients" => command
                .number::<i64>(name)
                .map(|v| v != -1)
                .unwrap_or(false),
            "channel_needed_talk_power" => {
                command.number::<i32>(name).map(|v| v > 0).unwrap_or(false)
            }
            "channel_order" => command.number::<u64>(name).is_some(),
            _ => true,
        }
    }

    fn field_permissions(
        command: &Command,
        field: impl Fn(&[u8]) -> Option<u32>,
    ) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        for (name, _) in &command.args {
            if let Some(permid) = field(name) {
                out.push((permid, String::from_utf8_lossy(name).into_owned()));
            }
        }
        out
    }

    /// The first field permission the caller lacks, if any.
    ///
    /// Only the commands whose fields map to distinct permissions are inspected;
    /// for everything else there is nothing to check beyond
    /// `required_permission`.
    fn field_refusal(&self, client_id: u16, command: &Command) -> Option<(u32, String)> {
        let field: fn(&[u8]) -> Option<u32> = match command.name {
            b"serveredit" => Self::server_edit_permission,
            b"channeledit" => Self::channel_field_permission,
            b"channelcreate" => Self::channel_create_permission,
            b"clientedit" | b"clientdbedit" => Self::client_field_permission,
            _ => return None,
        };
        let candidates: Vec<(u32, String)> = Self::field_permissions(command, field)
            .into_iter()
            .filter(|(_, name)| {
                command.name != b"channelcreate" || Self::create_field_matters(command, name)
            })
            .collect();
        let refused = self.world.with_state(|state| {
            candidates
                .into_iter()
                .find(|(permid, _)| !state.client_allows(client_id, *permid))
        });
        if refused.is_some() {
            return refused;
        }
        // A description is the one field whose permission depends on *whose*
        // description it is, so it cannot live in the name-keyed map.
        //
        // `clientedit` is the exception the official server makes: it names
        // `b_client_modify_own_description` (229) for a peer's description too,
        // not just the caller's own. `clientdbedit` keeps the own-vs-any split
        // (and is gated on `b_client_modify_dbproperties` before this runs).
        if command.get("client_description").is_some() {
            let permid = if command.name == b"clientedit" {
                crate::perm::known::b_client_modify_own_description()
            } else {
                let own = self
                    .world
                    .with_state(|state| Self::targets_self(state, client_id, command));
                if own {
                    crate::perm::known::b_client_modify_own_description()
                } else {
                    crate::perm::known::b_client_modify_description()
                }
            };
            let allowed = self
                .world
                .with_state(|state| state.client_allows(client_id, permid));
            if !allowed {
                return Some((permid, "client_description".to_string()));
            }
        }
        None
    }

    /// Whether `client_id` holds `permid`, treating client 0 as the query.
    ///
    /// `handle` lets client 0 (the server/query itself) past the command-level
    /// gate; the in-handler checks have to do the same, or a query command that
    /// the dispatcher allowed would be refused one layer down.
    /// The server's live `virtualserver_codec_encryption_mode`.
    ///
    /// A `Dispatcher` holds a `ServerConfig` snapshot taken when the session
    /// was created; a `serveredit` after that would leave replies and
    /// notifications stale, so this reads the world instead.
    fn codec_encryption_mode(&self) -> u32 {
        self.world
            .with_state(|state| state.settings.codec_encryption_mode)
    }

    /// Seconds this virtual server has been running, as `virtualserver_uptime`.
    fn uptime(&self) -> i64 {
        (time::OffsetDateTime::now_utc().unix_timestamp() - self.config.started_at).max(0)
    }

    fn permits(&self, client_id: u16, permid: u32) -> bool {
        client_id == 0
            || self
                .world
                .with_state(|state| state.client_allows(client_id, permid))
    }

    /// The tier check for editing a channel's permissions.
    ///
    /// `permissiondoc.txt` Tier 3: the caller's `i_channel_permission_modify_power`
    /// must meet the channel's `i_channel_needed_permission_modify_power`.
    fn channel_perm_tier_refusal(
        &self,
        client_id: u16,
        channel: u64,
        out: &mut Vec<OutPacket>,
    ) -> Option<u32> {
        let (own, needed) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(
                        client_id,
                        crate::perm::known::i_channel_permission_modify_power(),
                    )
                    .unwrap_or(0),
                state
                    .channels
                    .get(&channel)
                    .and_then(|c| {
                        c.permissions
                            .get(&crate::perm::known::i_channel_needed_permission_modify_power())
                    })
                    .map(|g| g.value)
                    .unwrap_or(0),
            )
        });
        if own < needed {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_permission_modify_power(),
                "",
            ));
            return Some(ERROR_INSUFFICIENT_PERMISSIONS);
        }
        None
    }

    /// The membership check for adding a client to a group or removing it.
    ///
    /// `permissiondoc.txt`: adding needs `i_group_member_add_power` at least the
    /// group's `i_group_needed_member_add_power`; removing needs the remove pair.
    /// Either way the caller's `i_client_permission_modify_power` must also meet
    /// the target client's `i_client_needed_permission_modify_power`, or a weak
    /// client could put someone above their own tier into a group.
    fn membership_refusal(
        &self,
        client_id: u16,
        group: u64,
        database_id: i64,
        adding: bool,
        out: &mut Vec<OutPacket>,
    ) -> Option<u32> {
        let (power, needed) = self.world.with_state(|state| {
            let (power_permid, needed_permid) = if adding {
                (
                    crate::perm::known::i_group_member_add_power(),
                    crate::perm::known::i_group_needed_member_add_power(),
                )
            } else {
                (
                    crate::perm::known::i_group_member_remove_power(),
                    crate::perm::known::i_group_needed_member_remove_power(),
                )
            };
            (
                state
                    .effective_permission(client_id, power_permid)
                    .unwrap_or(0),
                state.group_needed_power(group, needed_permid),
            )
        });
        if power < needed {
            out.push(missing_permission_packet(
                if adding {
                    crate::perm::known::i_group_member_add_power()
                } else {
                    crate::perm::known::i_group_member_remove_power()
                },
                "",
            ));
            return Some(ERROR_INSUFFICIENT_PERMISSIONS);
        }
        let (own, target_needed) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(
                        client_id,
                        crate::perm::known::i_client_permission_modify_power(),
                    )
                    .unwrap_or(0),
                state.permission(
                    database_id,
                    state.default_channel(),
                    crate::perm::known::i_client_needed_permission_modify_power(),
                ),
            )
        });
        if own < target_needed {
            out.push(missing_permission_packet(
                crate::perm::known::i_client_permission_modify_power(),
                "",
            ));
            return Some(ERROR_INSUFFICIENT_PERMISSIONS);
        }
        None
    }

    /// The grant-power check for adding, removing or editing a permission.
    ///
    /// This is the escalation vector the permission system exists to close. The
    /// rules are the five numbered questions in the server's own
    /// `doc/permissiondoc.txt`:
    ///
    /// 1. The caller must hold the permission's Grant-Power
    ///    (`i_needed_modify_power_<name>`) at a non-zero value.
    /// 2. Its `i_permission_modify_power` must be at least that Grant-Power.
    /// 3. Editing `i_group_modify_power` must not raise it above the caller's own.
    /// 4. Editing `i_permission_modify_power` likewise.
    /// 5. Editing a Grant-Power must not raise it above the caller's Grant-Power
    ///    for that permission.
    ///
    /// Plus the tier check: the caller's `i_group_modify_power` must meet the
    /// edited group's `i_group_needed_modify_power`.
    ///
    /// The Grant-Power family (`i_needed_modify_power_*`) is not in the vendored
    /// `Permissions.csv`, so it cannot be stored or resolved by `permid`. It is
    /// derived from the name instead: a Grant-Power of 0 means "may not grant
    /// this at all", which is the safe default, and the admin group is given a
    /// Grant-Power for every permission it may hand out.
    fn grant_refusal(
        &self,
        client_id: u16,
        permid: u32,
        new_value: i32,
        out: &mut Vec<OutPacket>,
    ) -> Option<u32> {
        // Client 0 is the server/query itself and bypasses the permission layer,
        // the same as `handle` and `permits` do.
        if client_id == 0 {
            return None;
        }
        // `i_group_auto_update_type` is capped by the caller's
        // `i_group_auto_update_max_value`, and that maximum cannot itself be
        // raised above the cap. This is checked *before* the ignore override
        // because the override does not lift it.
        let auto_update_cap = self.world.with_state(|state| {
            state
                .highest_permission(
                    client_id,
                    crate::perm::known::i_group_auto_update_max_value(),
                )
                .unwrap_or(0)
        });
        if new_value > auto_update_cap
            && (permid == crate::perm::known::i_group_auto_update_type()
                || permid == crate::perm::known::i_group_auto_update_max_value())
        {
            out.push(missing_permission_packet(
                crate::perm::known::i_group_auto_update_max_value(),
                "",
            ));
            return Some(ERROR_INSUFFICIENT_PERMISSIONS);
        }
        // `b_permission_modify_power_ignore` is a full override: a caller holding
        // it may set any permission to any value without the Grant-Power ceiling.
        // It is the "root" escape hatch, and it is checked before any of the five
        // rules rather than after, because those rules are the thing it ignores.
        if self.world.with_state(|state| {
            state.client_allows(
                client_id,
                crate::perm::known::b_permission_modify_power_ignore(),
            )
        }) {
            return None;
        }
        let name = permissions::name(permid);
        let (grant_power, permission_power, own_group_power, own_permission_power) =
            self.world.with_state(|state| {
                (
                    state.grant_power(client_id, name),
                    state
                        .effective_permission(
                            client_id,
                            crate::perm::known::i_permission_modify_power(),
                        )
                        .unwrap_or(0),
                    state
                        .effective_permission(client_id, crate::perm::known::i_group_modify_power())
                        .unwrap_or(0),
                    state
                        .effective_permission(
                            client_id,
                            crate::perm::known::i_permission_modify_power(),
                        )
                        .unwrap_or(0),
                )
            });

        // 1. Holding the Grant-Power at all.
        if grant_power <= 0 {
            out.push(missing_permission_packet(
                crate::perm::known::i_permission_modify_power(),
                "",
            ));
            return Some(ERROR_INSUFFICIENT_PERMISSIONS);
        }
        // 2. The permission-edit power must reach the Grant-Power.
        if permission_power < grant_power {
            out.push(missing_permission_packet(
                crate::perm::known::i_permission_modify_power(),
                "",
            ));
            return Some(ERROR_INSUFFICIENT_PERMISSIONS);
        }
        // 3 and 4. Raising a group's or the permission-edit power above your own.
        if permid == crate::perm::known::i_group_modify_power() && new_value > own_group_power {
            out.push(missing_permission_packet(
                crate::perm::known::i_group_modify_power(),
                "",
            ));
            return Some(ERROR_INSUFFICIENT_PERMISSIONS);
        }
        if permid == crate::perm::known::i_permission_modify_power()
            && new_value > own_permission_power
        {
            out.push(missing_permission_packet(
                crate::perm::known::i_permission_modify_power(),
                "",
            ));
            return Some(ERROR_INSUFFICIENT_PERMISSIONS);
        }
        // 5. Raising a Grant-Power above your own Grant-Power for it.
        {
            let edited = grant_power_name(name);
            let own = self
                .world
                .with_state(|state| state.grant_power(client_id, &edited));
            if new_value > own {
                out.push(missing_permission_packet(
                    crate::perm::known::i_permission_modify_power(),
                    "",
                ));
                return Some(ERROR_INSUFFICIENT_PERMISSIONS);
            }
        }
        None
    }

    /// The tier check: may `client_id` edit `group`'s permissions?
    ///
    /// `i_group_modify_power` must meet the group's `i_group_needed_modify_power`.
    /// Returns the code to answer with, or `None` when the edit is allowed.
    fn group_edit_refusal(
        &self,
        client_id: u16,
        group_id: u64,
        out: &mut Vec<OutPacket>,
    ) -> Option<u32> {
        let needed = self
            .world
            .with_state(|state| state.group_needed_modify_power(group_id));
        self.group_tier_refusal(client_id, needed, out)
    }

    /// The same tier check for a channel group, whose ids are a separate space.
    fn channel_group_edit_refusal(
        &self,
        client_id: u16,
        group_id: u64,
        out: &mut Vec<OutPacket>,
    ) -> Option<u32> {
        let needed = self
            .world
            .with_state(|state| state.channel_group_needed_modify_power(group_id));
        self.group_tier_refusal(client_id, needed, out)
    }

    fn group_tier_refusal(
        &self,
        client_id: u16,
        needed: i32,
        out: &mut Vec<OutPacket>,
    ) -> Option<u32> {
        let own = self.world.with_state(|state| {
            state
                .effective_permission(client_id, crate::perm::known::i_group_modify_power())
                .unwrap_or(0)
        });
        if own < needed {
            out.push(missing_permission_packet(
                crate::perm::known::i_group_modify_power(),
                "",
            ));
            return Some(ERROR_INSUFFICIENT_PERMISSIONS);
        }
        None
    }

    /// The `i_ft_*_power` comparison for a file command.
    ///
    /// `power` is the caller's own power and `needed` is the target's threshold,
    /// compared the same way as the client powers: against the *file server's*
    /// needed power, which is a virtual-server permission rather than a
    /// per-client one. A caller whose power does not reach it is refused with
    /// the *needed* permission, which is the one the comparison failed on and
    /// the one a stock 3.13.9 names (`i_ft_needed_directory_create_power` 246
    /// for `ftcreatedir`, `i_ft_needed_file_delete_power` 240 for `ftdeletefile`).
    ///
    /// `presence` decides whether the power must also be *granted*, not merely
    /// reach the threshold. It is not one rule for every verb: a stock 3.13.9
    /// allows a Guest to upload even though the Guest group holds no
    /// `i_ft_file_upload_power` and the needed power is 0, so upload compares
    /// the values only. It still refuses a Guest `ftcreatedir` and
    /// `ftdeletefile`, so those keep the presence rule.
    fn ft_gate(
        &self,
        client_id: u16,
        power: u32,
        needed: u32,
        presence: bool,
        out: &mut Vec<OutPacket>,
    ) -> bool {
        // Client 0 is the server/query itself and bypasses the permission layer,
        // the same as `handle` does for every other command.
        if client_id == 0 {
            return true;
        }
        let (caller, threshold) = self.world.with_state(|state| {
            (
                state.effective_permission(client_id, power).unwrap_or(0),
                state.permission(0, state.default_channel(), needed),
            )
        });
        if caller >= threshold && (!presence || caller >= 1) {
            return true;
        }
        out.push(missing_permission_packet(needed, ""));
        false
    }

    /// Whether the caller may touch the file repository of `channel`.
    ///
    /// A file command on a password-protected channel needs the right `cpw`,
    /// unless the caller holds `b_ft_ignore_password` — a real 3.13.9 refuses
    /// `ftgetfileinfo` on a locked channel without it. The check is separate
    /// from the power gates because it depends on which channel the command
    /// names, not on who the caller is.
    fn ft_channel_open(&self, client_id: u16, channel: u64, given: &str) -> bool {
        if client_id == 0 {
            return true;
        }
        self.world.with_state(|state| {
            let Some(ch) = state.channels.get(&channel) else {
                return true;
            };
            if !ch.has_password || given == ch.password {
                return true;
            }
            state.client_allows(client_id, crate::perm::known::b_ft_ignore_password())
        })
    }

    /// Whether a `clientedit` / `clientdbedit` names the caller's own client.
    ///
    /// `clientedit` names a live `clid`; `clientdbedit` names a `cldbid`. Both
    /// are checked, so the self-service split works on either command.
    fn targets_self(state: &crate::world::State, client_id: u16, command: &Command) -> bool {
        if let Some(target) = command.number::<u16>("clid") {
            return target == client_id;
        }
        if let Some(database_id) = command.number::<i64>("cldbid") {
            return state
                .clients
                .get(&client_id)
                .map(|c| c.database_id == database_id)
                .unwrap_or(false);
        }
        false
    }

    fn required_permission(&self, client_id: u16, command: &Command) -> Option<u32> {
        use crate::perm::known;
        Some(match command.name {
            // ---- Channel creation and editing ----
            // A channel *under* another channel needs the child right; a
            // top-level channel does not (a stock Guest can create a temporary
            // channel without holding it). The lifetime permission is checked
            // in the handler, because only it knows which flag was chosen; the
            // attributes each have their own permission, checked by field.
            b"channelcreate" => {
                if command.number::<u64>("cpid").unwrap_or(0) != 0 {
                    known::b_channel_create_child()
                } else {
                    return None;
                }
            }
            // `channeledit` has no command-level permission of its own. A stock
            // 3.13.9 names the *field's* right (112 name, 113 topic, 114
            // description, 115 password) rather than `i_channel_modify_power`
            // (124); the field check below runs before the handler, and the
            // handler keeps the separate tier rule (`i_channel_modify_power`
            // against the channel's `i_channel_needed_modify_power`).
            b"channeldelete" => known::b_channel_delete_permanent(),
            // `channelmove` is refused on the parent side: `b_channel_modify_parent`
            // (107) when the new parent is the root and the target parent's
            // `b_channel_create_child` (88) when it is another channel. That
            // right is resolved in the parent's context, which this table has no
            // channel for, so the handler decides.
            b"channelgetdescription" => known::i_channel_description_view_power(),
            b"clientmove" => {
                // The handler compares the target: moving yourself is never
                // gated, while moving someone else needs the move power and the
                // needed-power comparison. The stock client names its own clid
                // even when joining a channel, so a presence check here refused
                // every self-move a Normal client made.
                return None;
            }

            // ---- Clients ----
            // `clientkick` and `clientpoke` are not gated here: their
            // permissions are *powers*, compared against the target's needed
            // power rather than against 1. The handlers do that comparison with
            // `can_act_on`, which a `>= 1` check here would pre-empt and get
            // wrong.
            // `clientedit` is not gated here. A stock 3.13.9 names
            // `b_client_modify_own_description` (229) for a description change
            // whether it is the caller's own row or a peer's — the
            // `field_refusal` branch below names that right unconditionally.
            // `clientdbedit` is the verb that keeps the
            // `b_client_modify_dbproperties` (230) gate.
            b"clientdbedit" => known::b_client_modify_dbproperties(),
            b"clientdbdelete" => known::b_client_delete_dbproperties(),
            // Moving a client between channel groups is a membership change:
            // the official server names `i_group_member_remove_power` (168) for
            // it, not `i_client_permission_modify_power` (174).
            b"setclientchannelgroup" => known::i_group_member_remove_power(),
            b"clientsetserverquerylogin" => known::b_client_create_modify_serverquery_login(),
            b"apikeyadd" => known::b_virtualserver_apikey_add(),
            b"apikeydel" | b"apikeylist" => known::b_virtualserver_apikey_add(),
            b"queryloginadd" => known::b_serverquery_login_create(),
            b"querylogindel" => known::b_serverquery_login_delete(),
            b"queryloginlist" => known::b_serverquery_login_list(),
            b"clientaddservergroup" => known::i_group_member_add_power(),
            b"clientdelservergroup" => known::i_group_member_remove_power(),

            // ---- Bans ----
            // `banclient` is a power comparison in the handler; `banadd` is a
            // plain permission on the server's ban list.
            b"banadd" => known::b_client_ban_create(),
            b"banclient" => known::i_client_ban_power(),
            // `bandel` splits own-vs-any in the handler; `bandelall` is always
            // the broader power.
            b"bandelall" => known::b_client_ban_delete(),
            b"banlist" => known::b_client_ban_list(),

            // ---- Complaints ----
            // `complainadd` is not gated here: `i_client_complain_power` is a
            // *power*, compared in `complain_add` against the target's
            // `i_client_needed_complain_power`. A stock Guest (0) may complain
            // about another Guest, and a weak client is still refused a
            // stronger target by that comparison; a `>= 1` gate here would
            // pre-empt it and refuse the Guest-to-Guest case the official
            // server allows.
            // `complaindel` splits own-vs-any in the handler.
            b"complaindelall" => known::b_client_complain_delete(),
            b"complainlist" => known::b_client_complain_list(),

            // ---- Messages ----
            b"sendtextmessage" => {
                // The target decides the permission: server-wide chat, channel
                // chat, or a private message each have their own. A direct
                // message is a *power*, compared in `send_text` against the
                // recipient's `i_client_needed_private_textmessage_power`; a
                // stock Guest (0) may message another Guest, so a `>= 1` gate
                // here would pre-empt the comparison and refuse it.
                match command.number::<u32>("targetmode") {
                    Some(3) => known::b_client_server_textmessage_send(),
                    Some(1) => return None,
                    _ => known::b_client_channel_textmessage_send(),
                }
            }
            b"gm" => known::b_serverinstance_textmessage_send(),

            // ---- Server settings and instance ----
            b"serveredit" => known::b_virtualserver_modify_name(),
            b"instanceedit" => known::b_serverinstance_modify_settings(),
            b"serverprocessstop" => known::b_serverinstance_stop(),
            b"permreset" => known::b_virtualserver_permission_reset(),
            b"servercreate" => known::b_virtualserver_create(),
            b"serverdelete" => known::b_virtualserver_delete(),
            b"serverstart" => known::b_virtualserver_start_any(),
            b"serverstop" => known::b_virtualserver_stop_any(),
            // `serverlist` lists the instance's virtual servers. A stock 3.13.9
            // gates it on `b_serverinstance_virtualserver_list` (3), which lives
            // in Admin Server Query; the operator overlay carries it so the
            // voice admin (and the desktop client's server list) still works.
            b"serverlist" => known::b_serverinstance_virtualserver_list(),
            b"use" => known::b_virtualserver_select(),
            b"logview" => known::b_virtualserver_log_view(),
            b"logadd" => known::b_virtualserver_log_add(),
            b"bindinglist" => known::b_serverinstance_binding_list(),
            // `version` is not gated: a real 3.13.9 answers it for an anonymous
            // client, while `hostinfo` and `instanceinfo` below are refused with
            // `b_serverinstance_info_view` (`probe_guest_reads.rs` records both).
            b"hostinfo" => known::b_serverinstance_info_view(),
            b"instanceinfo" => known::b_serverinstance_info_view(),
            // `permissionlist` is a ServerQuery verb, and
            // `b_serverinstance_permission_list` is the right that gates it.
            // A voice client asking for it is answered with the client's own
            // permission table (`notifypermissionlist`) instead — the handler
            // below already does that, and a stock server sends it. Refusing
            // the request left the official client showing "invalid
            // permission 0x5" on every connect. The check itself only runs
            // for a voice client, so the ServerQuery path is unaffected.
            // `permissionlist` is a ServerQuery verb, and
            // `b_serverinstance_permission_list` is the right that gates it.
            // A voice client asking for it is answered with the client's own
            // permission table (`notifypermissionlist`) instead — the handler
            // below already does that, and a stock server sends it. Refusing
            // the request left the official client showing "invalid
            // permission 0x5" on every connect.
            b"permissionlist" => {
                if client_id == 0 {
                    known::b_serverinstance_permission_list()
                } else {
                    return None;
                }
            }
            // The official server gates the name lookup on the permission-list
            // right (5), not `b_serverinstance_permission_find` (6): it answers
            // from the same table `permissionlist` renders.
            b"permidgetbyname" | b"permidbyname" => known::b_serverinstance_permission_list(),
            b"permfind" => known::b_virtualserver_permission_find(),
            // `permget` has no `cldbid`: it answers the caller's own effective
            // value, so the self-service right `b_client_permissionoverview_own`
            // (193) is what the official server names for it.
            b"permget" => known::b_client_permissionoverview_own(),
            // Only the instance-wide counters need this right. A stock 3.13.9
            // answers the per-client `getconnectioninfo` to a Guest, even for a
            // peer; gating it here refused the "connection" panel a fresh client
            // opens on connect.
            b"serverrequestconnectioninfo" => known::b_virtualserver_connectioninfo_view(),
            b"getconnectioninfo" => return None,

            // ---- Lists ----
            //
            // Each of these names its own permission, exactly as a stock 3.13.9
            // does. A fresh Guest holds none of them, and the real server refuses
            // every one with `insufficient client permissions` — verified against
            // a 3.13.9 whose default group is Guest, not Server Admin (the
            // earlier probe ran against an admin default and so recorded the
            // wrong answer). A client still gets its tree: it subscribes, and
            // `channelsubscribe` pushes a `notifychannelcreated` per channel,
            // which is how the real server delivers the tree to a guest.
            //
            // `servergrouplist` and `channelgrouplist` are the exception: a
            // stock 3.13.9 answers both to a Guest even though its Guest group
            // (213) holds neither `b_virtualserver_servergroup_list` nor
            // `b_virtualserver_channelgroup_list`. Measured on a 3.13.9 with the
            // stock Guest default: `channellist` and `clientlist` come back
            // `2568` naming perms 27/29, while the two group lists succeed. So
            // the verbs are effectively ungated for a voice client, and they are
            // left out of this match rather than granted to Guest — granting
            // would make `notifyclientneededpermissions` advertise two rights
            // the official group does not hold.
            b"channellist" => known::b_virtualserver_channel_list(),
            b"clientlist" => known::b_virtualserver_client_list(),
            b"serverinfo" => known::b_virtualserver_info_view(),
            b"clientdblist" => known::b_virtualserver_client_dblist(),
            b"clientdbinfo" => known::b_virtualserver_client_dbinfo(),
            b"channelfind" => known::b_virtualserver_channel_search(),
            b"clientfind" => known::b_virtualserver_client_search(),
            b"clientdbfind" => known::b_virtualserver_client_dbsearch(),
            b"customsearch" => known::b_virtualserver_custom_search(),
            // Reading a client's custom fields is its own view right; the search
            // verb above finds them, this one reads them.
            b"custominfo" => known::b_client_custom_info_view(),
            // Writing them changes the client's database row, which is what
            // `b_client_modify_dbproperties` (230) governs; the official server
            // refuses a Guest `customset` with that id.
            b"customset" => known::b_client_modify_dbproperties(),
            b"servergroupclientlist" => known::b_virtualserver_servergroup_client_list(),
            b"channelgroupclientlist" => known::b_virtualserver_channelgroup_client_list(),
            b"channelinfo" => known::b_channel_info_view(),
            b"clientinfo" => known::b_client_info_view(),
            //
            // `client_info` additionally hides a peer's address from a caller
            // without `b_client_remoteaddress_view`, which is a field rule the
            // handler applies on top of the list permission above.

            // ---- Permission lists ----
            // `servergrouppermlist` lists a group's grants and is gated on the
            // server-group permission-list right.
            b"servergrouppermlist" => known::b_virtualserver_servergroup_permission_list(),
            // The batch auto-update verbs are a permission *write* across a
            // group class. A stock 3.13.9 names `b_permission_modify_power_ignore`
            // (171) for them — measured, and it is the same "root" right that
            // bypasses the Grant-Power ceiling in `grant_refusal`. It lives in
            // Admin Server Query on the official server, so the operator overlay
            // carries it or the voice admin could not use the verb.
            b"servergroupautoaddperm" | b"servergroupautodelperm" => {
                known::b_permission_modify_power_ignore()
            }
            b"channelgrouppermlist" => known::b_virtualserver_channelgroup_permission_list(),
            b"channelpermlist" => known::b_virtualserver_channel_permission_list(),
            b"clientpermlist" => known::b_virtualserver_client_permission_list(),
            b"channelclientpermlist" => known::b_virtualserver_channelclient_permission_list(),

            // ---- Permission writes ----
            b"servergroupaddperm"
            | b"servergroupdelperm"
            | b"channelgroupaddperm"
            | b"channelgroupdelperm" => known::i_client_permission_modify_power(),
            b"channeladdperm" | b"channeldelperm" => known::i_channel_permission_modify_power(),
            b"clientaddperm" | b"clientdelperm" => known::i_client_permission_modify_power(),
            b"channelclientaddperm" | b"channelclientdelperm" => {
                known::i_channel_permission_modify_power()
            }

            // ---- Group management ----
            b"servergroupadd" | b"servergroupcopy" | b"servergrouprename" => {
                known::b_virtualserver_servergroup_create()
            }
            b"servergroupdel" => known::b_virtualserver_servergroup_delete(),
            b"channelgroupadd" | b"channelgroupcopy" | b"channelgrouprename" => {
                known::b_virtualserver_channelgroup_create()
            }
            b"channelgroupdel" => known::b_virtualserver_channelgroup_delete(),
            // Adding and removing are different powers; using the add power for
            // both let a client that could add someone also strip them.
            b"servergroupaddclient" => known::i_group_member_add_power(),
            b"servergroupdelclient" => known::i_group_member_remove_power(),

            // ---- Tokens ----
            b"privilegekeyadd" | b"tokenadd" => known::b_virtualserver_token_add(),
            b"privilegekeylist" | b"tokenlist" => known::b_virtualserver_token_list(),
            b"privilegekeydelete" | b"tokendelete" => known::b_virtualserver_token_delete(),
            b"privilegekeyuse" | b"tokenuse" => known::b_virtualserver_token_use(),

            // ---- Temporary passwords ----
            // Temp-passwords split own-vs-any in the handlers: the broader
            // `b_virtualserver_modify_temporary_passwords` covers anyone's, the
            // `_own` variant only the caller's own. Each handler decides which.

            // ---- Offline messages ----
            b"messageadd" | b"messagedel" | b"messageget" | b"messagelist"
            | b"messageupdateflag" => known::b_client_offline_textmessage_send(),

            // ---- Files ----
            //
            // The `i_ft_*_power` checks are *powers*, compared against the
            // target's `i_ft_needed_*_power` in the handlers (`ft_gate`), not a
            // `>= 1` check here. A stock Guest holds 25 and every needed power
            // defaults to 0, so the comparison passes it — but a server that
            // raises a needed power must be able to shut it out.
            b"ftlist" => known::b_ft_transfer_list(),

            // ---- Snapshots ----
            b"serversnapshotcreate" => known::b_virtualserver_snapshot_create(),
            b"serversnapshotdeploy" => known::b_virtualserver_snapshot_deploy(),

            // ---- Query notifications ----
            b"servernotifyregister" => known::b_virtualserver_notify_register(),
            b"servernotifyunregister" => known::b_virtualserver_notify_unregister(),

            // ---- Everything else is open ----
            // Commands that only affect the caller (whoami, subscribe,
            // clientupdate, plugin commands, chat-closed relays) and the
            // handshake verbs. A check here would be a check on the caller's
            // own connection, which needs no permission.
            _ => return None,
        })
    }

    /// Returns the error code the command ended with, `0` meaning success.
    fn dispatch(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        match command.name {
            // `clientinit` and `clientinitiv` are consumed by the handshake in
            // `session.rs`, which has the client's key and answers with
            // `initserver` or a refusal. A dispatcher only ever sees them if
            // something routed a handshake packet here, which would be a bug —
            // so treat them as handled rather than "command not found".
            b"clientinit" | b"clientinitiv" => 0,
            b"whoami" => self.whoami(client_id, out),
            b"clientlist" => self.client_list(client_id, command, out),
            b"channellist" => self.channel_list(client_id, command, out),
            b"channelinfo" => self.channel_info(client_id, command, out),
            b"clientinfo" => self.client_info(client_id, command, out),
            b"serverinfo" => self.server_info(client_id, out),
            // `servervariables` and `servergetvariables` ask for the subset the
            // `notifyserverupdated` notification carries, not the full
            // `serverinfo` reply. A client that parses the answer with the
            // notification's shape drops a `serverinfo` reply as a bad packet.
            // The stock client sends this without registering a correlated
            // response and only has a handler for `notifyserverupdated`; a
            // nameless `serverinfo` answer is logged as "Received unknown
            // packet". A real server answers with the named delta plus the
            // `error` packet the dispatcher appends.
            b"servervariables" | b"servergetvariables" => self.server_updated(out),
            // The client uploads its myTeamSpeak badges and certificate here.
            // The badge UUIDs are extracted from `myts_signed_badge` and sent
            // back as `client_signed_badges` / `client_badges`; the certificate
            // itself is not validated (see `update_myts_data`).
            b"updatemytsdata" => self.update_myts_data(client_id, command),
            // The stock client reports its measured server-to-client loss once
            // a minute; store it like `setconnectioninfo`. Answering `ok` but
            // ignoring the body discarded the client's measurement, so the
            // connection pane's incoming loss stayed at the server's copy
            // instead of what the client saw.
            b"connectioninfoautoupdate" => self.set_connection_info(client_id, command),
            b"servergrouplist" => self.server_group_list(client_id == 0, out),
            b"channelgrouplist" => self.channel_group_list(client_id == 0, out),
            b"clientupdate" => self.client_update(client_id, command, out),
            b"clientmove" => self.client_move(client_id, command, out),
            b"channelcreate" => self.channel_create(client_id, command, out),
            b"channeledit" => self.channel_edit(client_id, command, out),
            b"channeldelete" => self.channel_delete(client_id, command, out),
            b"channelsubscribe" | b"channelsubscribeall" => self.subscribe(client_id, command, out),
            b"channelunsubscribe" | b"channelunsubscribeall" => self.unsubscribe(command, out),
            b"clientdbinfo" => self.client_db_info(client_id, command, out),
            b"clientgetdbidfromuid" => self.client_db_id_from_uid(client_id, command, out),
            b"clientgetids" => self.client_ids_from_uid(command, out),
            b"clientgetnamefromdbid" => self.client_name_from_db_id(client_id, command, out),
            b"serverlist" => self.server_list(command, out),
            b"sendtextmessage" => self.send_text(client_id, command, out),
            b"permget" => self.perm_get(client_id, command, out),
            b"permidbyname" => self.perm_id_by_name(command, out),
            b"servergrouppermlist" => self.server_group_perm_list(client_id, command, out),
            b"channelgrouppermlist" => self.channel_group_perm_list(client_id, command, out),
            b"channelpermlist" => self.channel_perm_list(client_id, command, out),
            b"clientpermlist" => self.client_perm_list(client_id, command, out),
            b"channelclientpermlist" => self.channel_client_perm_list(client_id, command, out),
            b"permoverview" => self.perm_overview(client_id, command, out),
            b"servergroupaddperm" => self.server_group_add_perm(client_id, command, out),
            b"servergroupdelperm" => self.server_group_del_perm(client_id, command, out),
            b"channelgroupaddperm" => self.channel_group_add_perm(client_id, command, out),
            b"channelgroupdelperm" => self.channel_group_del_perm(client_id, command, out),
            b"channeladdperm" => self.channel_add_perm(client_id, command, out),
            b"channeldelperm" => self.channel_del_perm(client_id, command, out),
            b"clientaddperm" => self.client_add_perm(client_id, command, out),
            b"clientdelperm" => self.client_del_perm(client_id, command, out),
            b"channelclientaddperm" => self.channel_client_add_perm(client_id, command, out),
            b"channelclientdelperm" => self.channel_client_del_perm(client_id, command, out),
            b"banlist" => self.ban_list(client_id, out),
            b"banadd" => self.ban_add(client_id, command, out),
            b"bandel" => self.ban_del(client_id, command, out),
            b"bandelall" => self.ban_del_all(),
            b"banclient" => self.ban_client(client_id, command, out),
            b"privilegekeyadd" | b"tokenadd" => self.token_add(client_id, command, out),
            b"privilegekeylist" | b"tokenlist" => self.token_list(client_id, out),
            b"privilegekeydelete" | b"tokendelete" => self.token_delete(command),
            b"privilegekeyuse" | b"tokenuse" => self.token_use(client_id, command, out),
            b"clientkick" => self.client_kick(client_id, command, out),
            b"clientpoke" => self.client_poke(client_id, command, out),
            b"setclientchannelgroup" => self.set_channel_group(command, out),
            b"serveredit" => self.server_edit(client_id, command, out),
            b"channelmove" => self.channel_move(client_id, command, out),
            b"clientdbedit" => self.client_db_edit(client_id, command, out),
            b"clientdbfind" => self.client_db_find(client_id, command, out),
            b"clientdblist" => self.client_db_list(client_id, command, out),
            b"channelgetdescription" => self.channel_description(client_id, command, out),
            b"ftgetfilelist" => self.file_list(client_id, command, out),
            b"ftgetfileinfo" => self.file_info(client_id, command, out),
            b"ftcreatedir" => self.file_create_dir(client_id, command, out),
            b"ftdeletefile" => self.file_delete(client_id, command, out),
            b"ftrenamefile" => self.file_rename(client_id, command, out),
            b"ftlist" => self.filetransfer_list(out),
            b"ftinitupload" => self.file_init_upload(client_id, command, out),
            // Icons are the one file-transfer use that is not a channel's own
            // files: a client fetches them from channel 0 at `/icon_<id>`.
            b"uploadicon" => self.icon_upload(client_id, command, out),
            b"deleteicon" => self.icon_delete(client_id, command, out),
            b"iconlist" => self.icon_list(out),
            b"ftinitdownload" => self.file_init_download(client_id, command, out),
            b"ftstop" => self.file_stop(command),
            b"servergroupadd" => self.server_group_add(client_id, command, out),
            b"servergroupdel" => self.server_group_del(client_id, command, out),
            b"servergrouprename" => self.server_group_rename(client_id, command, out),
            b"servergroupcopy" => self.server_group_copy(client_id, command, out),
            b"servergroupaddclient" | b"clientaddservergroup" => {
                self.server_group_add_client(client_id, command, out)
            }
            b"apikeyadd" => self.api_key_add(client_id, command, out),
            b"apikeydel" => self.api_key_del(client_id, command, out),
            b"apikeylist" => self.api_key_list(client_id, command, out),
            b"queryloginadd" => self.query_login_add(client_id, command, out),
            b"querylogindel" => self.query_login_del(command, out),
            b"queryloginlist" => self.query_login_list(command, out),

            b"servergroupdelclient" | b"clientdelservergroup" => {
                self.server_group_del_client(client_id, command, out)
            }

            b"servergroupclientlist" => self.server_group_client_list(client_id, command, out),
            b"servergroupsbyclientid" => self.server_groups_by_client(client_id, command, out),
            b"channelgroupadd" => self.channel_group_add(client_id, command, out),
            b"channelgroupdel" => self.channel_group_del(client_id, command, out),
            b"channelgrouprename" => self.channel_group_rename(client_id, command, out),
            b"channelgroupcopy" => self.channel_group_copy(client_id, command, out),
            b"channelgroupclientlist" => self.channel_group_client_list(client_id, command, out),
            b"custominfo" => self.custom_info(command, out),
            b"customsearch" => self.custom_search(command, out),
            b"customset" => self.custom_set(command),
            b"customdelete" => self.custom_delete(command),
            b"version" => self.version(out),
            b"hostinfo" => self.host_info(out),
            b"instanceinfo" => self.instance_info(out),
            b"serveridgetbyport" => self.server_id_by_port(out),
            b"permissionlist" => self.permission_list(client_id, out),
            b"permidgetbyname" => self.perm_id_by_name(command, out),
            b"permfind" => self.perm_find(client_id, command, out),
            b"serverrequestconnectioninfo" => self.server_connection_info(client_id, out),
            // `clientgetvariables` is answered with the named
            // `notifyclientupdated`, not a nameless `clientinfo` (the stock
            // client logs the latter as `Received unknown packet`).
            b"clientgetvariables" => self.client_get_variables(command, out),
            b"serverprocessstop" => {
                // A real server stops its process. This one raises a flag the
                // binary watches, because the dispatcher cannot end the process
                // it is running inside.
                self.request_shutdown();
                0
            }
            b"clientgetuidfromclid" => self.client_uid_from_clid(client_id, command, out),
            b"clientgetnamefromuid" => self.client_name_from_uid(client_id, command, out),
            b"clientedit" => self.client_edit(client_id, command, out),
            b"clientdbdelete" => self.client_db_delete(command),
            b"complainlist" => self.complain_list(out),
            b"complainadd" => self.complain_add(client_id, command, out),
            b"complaindel" => self.complain_del(client_id, command, out),
            b"complaindelall" => self.complain_del_all(command),
            b"messageadd" => self.offline_add(command, out),
            b"messagedel" => self.offline_del(command),
            b"messageget" => self.offline_get(command, out),
            b"messagelist" => self.offline_list(command, out),
            b"messageupdateflag" => self.offline_flag(command),
            b"servertemppasswordlist" => self.temp_password_list(client_id, out),
            b"servertemppasswordadd" => self.temp_password_add(client_id, command, out),
            b"servertemppassworddel" => self.temp_password_del(client_id, command, out),
            b"logview" => self.log_view(client_id, command, out),
            b"logadd" => self.log_add(command),
            b"gm" => self.global_message(client_id, command, out),
            // A connected client is not a query session: it subscribes with
            // `channelsubscribe`, and its book already receives every broadcast.
            // Accepting these here would claim a registration that does not
            // exist, so they are refused the way a real server refuses them.
            b"servernotifyregister" | b"servernotifyunregister" => ERROR_CLIENT_INVALID_TYPE,
            b"getconnectioninfo" => self.connection_info(client_id, command, out),
            b"setconnectioninfo" => self.set_connection_info(client_id, command),
            b"instanceedit" => self.instance_edit(command),
            b"permreset" => self.perm_reset(),
            b"servergroupautoaddperm" => self.auto_group_add_perm(command),
            b"servergroupautodelperm" => self.auto_group_del_perm(command),
            b"serversnapshotcreate" => self.snapshot_create(out),
            b"serversnapshotdeploy" => self.snapshot_deploy(command, out),
            // ServerQuery session commands, answered by `query.rs` before the
            // dispatcher is consulted; `quit` closes the socket.
            b"login" | b"logout" | b"use" | b"quit" => 0,
            b"servercreate" => self.server_create(command, out),
            b"serverdelete" => self.server_delete(command),
            b"serverstart" => self.server_start(command, true),
            b"serverstop" => self.server_start(command, false),
            b"plugincmd" => self.plugin_command(client_id, command),
            b"clientsetserverquerylogin" => self.set_query_login(client_id, command, out),
            b"clientchatclosed" => self.client_chat_closed(client_id, command),
            b"clientfind" => self.client_find(command, out),
            b"channelfind" => self.channel_find(command, out),
            b"bindinglist" => self.binding_list(out),
            _ => ERROR_COMMAND_NOT_FOUND,
        }
    }

    fn whoami(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
        let client = self
            .world
            .with_state(|state| state.clients.get(&client_id).cloned());
        let Some(client) = client else {
            return ERROR_CLIENT_INVALID_ID;
        };

        let mut cmd = nameless();
        cmd.arg("client_id", client.id);
        cmd.arg("client_channel_id", client.channel);
        cmd.arg("client_nickname", &client.nickname);
        cmd.arg("client_database_id", client.database_id);
        cmd.arg("client_login_name", "");
        cmd.arg("client_origin_server_id", 0);
        cmd.arg("virtualserver_id", self.server_id);
        cmd.arg(
            "virtualserver_unique_identifier",
            self.config.identity.to_pub().get_uid(),
        );
        cmd.arg("virtualserver_port", self.config.port);
        cmd.arg("virtualserver_status", "online");
        cmd.arg("client_unique_identifier", &client.uid);
        cmd.arg("client_type", client.client_type);
        out.push(cmd.into_packet());
        0
    }

    fn client_list(&self, viewer: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        // A client of type 1 is on the ServerQuery. Seeing one is a power:
        // `i_client_serverquery_view_power` must meet the query client's
        // `i_client_needed_serverquery_view_power`. Without this a normal client
        // could enumerate the operators watching the server.
        let clients = self.world.with_state(|state| {
            let viewer_power = if viewer == 0 {
                i32::MAX
            } else {
                state
                    .effective_permission(
                        viewer,
                        crate::perm::known::i_client_serverquery_view_power(),
                    )
                    .unwrap_or(0)
            };
            state
                .clients
                .values()
                .filter(|client| {
                    if client.client_type != 1 {
                        return true;
                    }
                    let needed = state
                        .effective_permission(
                            client.id,
                            crate::perm::known::i_client_needed_serverquery_view_power(),
                        )
                        .unwrap_or(0);
                    viewer_power >= needed
                })
                .cloned()
                .collect::<Vec<_>>()
        });
        if clients.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }

        let options = ClientListOptions::from_command(command);
        let mut cmd = nameless();
        for (i, client) in clients.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            if viewer == 0 {
                write_client_list_query_part(&mut cmd, client, &options);
            } else {
                write_client_list_part(&mut cmd, client);
            }
        }
        out.push(cmd.into_packet());
        0
    }

    fn channel_list(&self, viewer: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let (channels, counts, seconds_empty) = self.world.with_state(|state| {
            let own_channel = state.clients.get(&viewer).map(|c| c.channel).unwrap_or(0);
            let counts: BTreeMap<u64, u32> =
                state.clients.values().fold(BTreeMap::new(), |mut acc, c| {
                    *acc.entry(c.channel).or_insert(0) += 1;
                    acc
                });
            let threshold = state.settings.min_clients_in_channel_before_forced_silence;
            let channels = State::ordered_channel_ids(&state.channels)
                .into_iter()
                .filter_map(|id| state.channels.get(&id))
                // A private channel is hidden from a viewer that is not in it.
                // The query (client 0) is not in any channel and sees all of
                // them, which is what an operator needs.
                .filter(|channel| !channel.is_private || viewer == 0 || channel.id == own_channel)
                .map(|channel| {
                    let mut channel = channel.clone();
                    let occupants = counts.get(&channel.id).copied().unwrap_or(0);
                    channel.forced_silence = crate::world::forced_silence(threshold, occupants);
                    channel
                })
                .collect::<Vec<_>>();
            // The sweep maintains the clock; a query before the first sweep
            // starts it here rather than reporting -1 for an empty channel.
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            let mut seconds_empty = BTreeMap::new();
            for channel in &channels {
                if counts.get(&channel.id).copied().unwrap_or(0) > 0 {
                    state.empty_since.remove(&channel.id);
                    seconds_empty.insert(channel.id, -1);
                } else {
                    let since = *state.empty_since.entry(channel.id).or_insert(now);
                    seconds_empty.insert(channel.id, now.saturating_sub(since));
                }
            }
            (channels, counts, seconds_empty)
        });
        if channels.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }

        // A ServerQuery caller gets the stock query shape: nameless rows and
        // only the fields its `-topic`/`-flags`/... switches asked for. The
        // desktop client keeps the named notification with its fixed field
        // set; the client parser rejects a row missing any of those.
        if viewer == 0 {
            let options = ChannelListOptions::from_command(command);
            let mut cmd = nameless();
            for (i, channel) in channels.iter().enumerate() {
                if i > 0 {
                    cmd.start_new_part();
                }
                let family = channel_family_clients(channel.id, &channels, &counts);
                write_channel_list_query_part(
                    &mut cmd,
                    channel,
                    counts.get(&channel.id).copied().unwrap_or(0),
                    family,
                    seconds_empty.get(&channel.id).copied().unwrap_or(-1),
                    &options,
                );
            }
            out.push(cmd.into_packet());
        } else {
            let mut cmd = new_command("channellist");
            for (i, channel) in channels.iter().enumerate() {
                if i > 0 {
                    cmd.start_new_part();
                }
                write_channel_list_part(
                    &mut cmd,
                    channel,
                    counts.get(&channel.id).copied().unwrap_or(0),
                    self.codec_encryption_mode(),
                );
            }
            out.push(cmd.into_packet());
        }
        0
    }

    fn channel_info(&self, _client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(channel_id) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        let Some((channel, seconds_empty)) = self.world.with_state(|state| {
            let mut channel = state.channels.get(&channel_id)?.clone();
            let occupants = state
                .clients
                .values()
                .filter(|c| c.channel == channel_id)
                .count();
            channel.forced_silence = crate::world::forced_silence(
                state.settings.min_clients_in_channel_before_forced_silence,
                occupants as u32,
            );
            let seconds = if occupants > 0 {
                state.empty_since.remove(&channel_id);
                -1
            } else {
                let now = time::OffsetDateTime::now_utc().unix_timestamp();
                let since = *state.empty_since.entry(channel_id).or_insert(now);
                now.saturating_sub(since)
            };
            Some((channel, seconds))
        }) else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let mut cmd = nameless();
        let filepath = self
            .files_dir
            .join(format!("virtualserver_{}", self.server_id))
            .join(format!("channel_{}", channel.id))
            .display()
            .to_string();
        write_channel_info_part(
            &mut cmd,
            &channel,
            self.codec_encryption_mode(),
            &filepath,
            seconds_empty,
        );
        out.push(cmd.into_packet());
        0
    }

    /// `getconnectioninfo` — the connection details of one client.
    ///
    /// Unlike `clientinfo`, the id is optional and defaults to the caller: a
    /// client asks for its own connection most of the time, and a shell's
    /// "connection" panel sends no id at all.
    /// `setconnectioninfo` — the client reports its own connection stats.
    ///
    /// The values are what the client measured; the server stores them so
    /// `getconnectioninfo` answers with real numbers instead of zeros. A field
    /// that was not sent keeps its previous value, which is what a partial
    /// update means.
    fn set_connection_info(&self, client_id: u16, command: &Command) -> u32 {
        let number = |name: &str| command.number::<u64>(name);
        let float = |name: &str| command.number::<f32>(name);
        let found = self.world.with_state(|state| {
            let Some(client) = state.clients.get_mut(&client_id) else {
                return false;
            };
            let stats = &mut client.connection;
            macro_rules! set {
                ($field:ident, $name:literal) => {
                    if let Some(value) = number($name) {
                        stats.$field = value;
                    }
                };
            }
            macro_rules! setf {
                ($field:ident, $name:literal) => {
                    if let Some(value) = float($name) {
                        stats.$field = value;
                    }
                };
            }
            setf!(ping, "connection_ping");
            setf!(ping_deviation, "connection_ping_deviation");
            set!(packets_sent_speech, "connection_packets_sent_speech");
            set!(packets_sent_keepalive, "connection_packets_sent_keepalive");
            set!(packets_sent_control, "connection_packets_sent_control");
            set!(bytes_sent_speech, "connection_bytes_sent_speech");
            set!(bytes_sent_keepalive, "connection_bytes_sent_keepalive");
            set!(bytes_sent_control, "connection_bytes_sent_control");
            set!(
                packets_received_speech,
                "connection_packets_received_speech"
            );
            set!(
                packets_received_keepalive,
                "connection_packets_received_keepalive"
            );
            set!(
                packets_received_control,
                "connection_packets_received_control"
            );
            set!(bytes_received_speech, "connection_bytes_received_speech");
            set!(
                bytes_received_keepalive,
                "connection_bytes_received_keepalive"
            );
            set!(bytes_received_control, "connection_bytes_received_control");
            setf!(
                packetloss_s2c_speech,
                "connection_server2client_packetloss_speech"
            );
            setf!(
                packetloss_s2c_keepalive,
                "connection_server2client_packetloss_keepalive"
            );
            setf!(
                packetloss_s2c_control,
                "connection_server2client_packetloss_control"
            );
            setf!(
                packetloss_s2c_total,
                "connection_server2client_packetloss_total"
            );
            set!(
                bandwidth_sent_second_speech,
                "connection_bandwidth_sent_last_second_speech"
            );
            set!(
                bandwidth_sent_second_keepalive,
                "connection_bandwidth_sent_last_second_keepalive"
            );
            set!(
                bandwidth_sent_second_control,
                "connection_bandwidth_sent_last_second_control"
            );
            set!(
                bandwidth_sent_minute_speech,
                "connection_bandwidth_sent_last_minute_speech"
            );
            set!(
                bandwidth_sent_minute_keepalive,
                "connection_bandwidth_sent_last_minute_keepalive"
            );
            set!(
                bandwidth_sent_minute_control,
                "connection_bandwidth_sent_last_minute_control"
            );
            set!(
                bandwidth_received_second_speech,
                "connection_bandwidth_received_last_second_speech"
            );
            set!(
                bandwidth_received_second_keepalive,
                "connection_bandwidth_received_last_second_keepalive"
            );
            set!(
                bandwidth_received_second_control,
                "connection_bandwidth_received_last_second_control"
            );
            set!(
                bandwidth_received_minute_speech,
                "connection_bandwidth_received_last_minute_speech"
            );
            set!(
                bandwidth_received_minute_keepalive,
                "connection_bandwidth_received_last_minute_keepalive"
            );
            set!(
                bandwidth_received_minute_control,
                "connection_bandwidth_received_last_minute_control"
            );
            true
        });
        if found { 0 } else { ERROR_CLIENT_INVALID_ID }
    }

    fn connection_info(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let target = command.number::<u16>("clid").unwrap_or(client_id);
        let client = self
            .world
            .with_state(|state| state.clients.get(&target).cloned());
        let Some(client) = client else {
            return ERROR_CLIENT_INVALID_ID;
        };
        // `getconnectioninfo` answers `notifyconnectioninfo`, whose field set is
        // the connection counters, not the client profile. A `clientinfo` body
        // here parses as the wrong message and the client drops it.
        let stats = &client.connection;
        let mut cmd = new_command("notifyconnectioninfo");
        cmd.arg("clid", client.id);
        // The stock client prints this field as-is, so send whole milliseconds
        // instead of the transport's four-decimal float.
        cmd.arg("connection_ping", stats.ping.max(0.0).round() as i64);
        cmd.arg(
            "connection_ping_deviation",
            stats.ping_deviation.max(0.0).round() as i64,
        );
        cmd.arg("connection_connected_time", {
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            ((now - client.connected_at).max(0) * 1000) as u64
        });
        cmd.arg("connection_client_ip", &client.ip);
        cmd.arg("connection_client_port", client.port);
        for (field, value) in [
            ("connection_packets_sent_speech", stats.packets_sent_speech),
            (
                "connection_packets_sent_keepalive",
                stats.packets_sent_keepalive,
            ),
            (
                "connection_packets_sent_control",
                stats.packets_sent_control,
            ),
            ("connection_bytes_sent_speech", stats.bytes_sent_speech),
            (
                "connection_bytes_sent_keepalive",
                stats.bytes_sent_keepalive,
            ),
            ("connection_bytes_sent_control", stats.bytes_sent_control),
            (
                "connection_packets_received_speech",
                stats.packets_received_speech,
            ),
            (
                "connection_packets_received_keepalive",
                stats.packets_received_keepalive,
            ),
            (
                "connection_packets_received_control",
                stats.packets_received_control,
            ),
            (
                "connection_bytes_received_speech",
                stats.bytes_received_speech,
            ),
            (
                "connection_bytes_received_keepalive",
                stats.bytes_received_keepalive,
            ),
            (
                "connection_bytes_received_control",
                stats.bytes_received_control,
            ),
        ] {
            cmd.arg(field, value);
        }
        for (field, value) in [
            (
                "connection_server2client_packetloss_speech",
                stats.packetloss_s2c_speech,
            ),
            (
                "connection_server2client_packetloss_keepalive",
                stats.packetloss_s2c_keepalive,
            ),
            (
                "connection_server2client_packetloss_control",
                stats.packetloss_s2c_control,
            ),
            (
                "connection_server2client_packetloss_total",
                stats.packetloss_s2c_total,
            ),
            // The server measures what it receives from the client; gaps in the
            // incoming packet ids give the client→server loss.
            (
                "connection_client2server_packetloss_speech",
                stats.packetloss_c2s_speech,
            ),
            (
                "connection_client2server_packetloss_keepalive",
                stats.packetloss_c2s_keepalive,
            ),
            (
                "connection_client2server_packetloss_control",
                stats.packetloss_c2s_control,
            ),
            (
                "connection_client2server_packetloss_total",
                stats.packetloss_c2s_total,
            ),
        ] {
            cmd.arg(field, format!("{value:.4}"));
        }
        for (field, value) in [
            (
                "connection_bandwidth_sent_last_second_speech",
                stats.bandwidth_sent_second_speech,
            ),
            (
                "connection_bandwidth_sent_last_second_keepalive",
                stats.bandwidth_sent_second_keepalive,
            ),
            (
                "connection_bandwidth_sent_last_second_control",
                stats.bandwidth_sent_second_control,
            ),
            (
                "connection_bandwidth_sent_last_minute_speech",
                stats.bandwidth_sent_minute_speech,
            ),
            (
                "connection_bandwidth_sent_last_minute_keepalive",
                stats.bandwidth_sent_minute_keepalive,
            ),
            (
                "connection_bandwidth_sent_last_minute_control",
                stats.bandwidth_sent_minute_control,
            ),
            (
                "connection_bandwidth_received_last_second_speech",
                stats.bandwidth_received_second_speech,
            ),
            (
                "connection_bandwidth_received_last_second_keepalive",
                stats.bandwidth_received_second_keepalive,
            ),
            (
                "connection_bandwidth_received_last_second_control",
                stats.bandwidth_received_second_control,
            ),
            (
                "connection_bandwidth_received_last_minute_speech",
                stats.bandwidth_received_minute_speech,
            ),
            (
                "connection_bandwidth_received_last_minute_keepalive",
                stats.bandwidth_received_minute_keepalive,
            ),
            (
                "connection_bandwidth_received_last_minute_control",
                stats.bandwidth_received_minute_control,
            ),
        ] {
            cmd.arg(field, value);
        }
        cmd.arg("connection_filetransfer_bandwidth_sent", 0);
        cmd.arg("connection_filetransfer_bandwidth_received", 0);
        cmd.arg("connection_idle_time", 0);
        out.push(cmd.into_packet());
        0
    }

    fn client_info(&self, viewer: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        // `clientinfo` accepts one id or several, and answers one part per id in
        // the same message. Answering only the first made a multi-id request
        // look like the others did not exist.
        // One part per `clid`: the wire repeats the argument, so `get` (which
        // finds the first) is not enough.
        let ids: Vec<u16> = command
            .args
            .iter()
            .filter(|(name, _)| *name == b"clid")
            .filter_map(|(_, value)| std::str::from_utf8(value).ok()?.parse().ok())
            .collect();
        if ids.is_empty() {
            return ERROR_CLIENT_INVALID_ID;
        }
        let clients = self.world.with_state(|state| {
            ids.iter()
                .filter_map(|id| state.clients.get(id).cloned())
                .collect::<Vec<_>>()
        });
        if clients.is_empty() {
            return ERROR_CLIENT_INVALID_ID;
        }

        // An address is only shown to a caller with `b_client_remoteaddress_view`;
        // without it the field stays empty rather than leaking every peer's IP
        // to any guest that asks. `client_id` is 0 for the query, which is
        // allowed to see them.
        let show_addresses = self.world.with_state(|state| {
            viewer == 0
                || state.client_allows(viewer, crate::perm::known::b_client_remoteaddress_view())
        });
        let mut cmd = nameless();
        let avatars = self.avatar_files();
        for (i, client) in clients.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            let (row, traffic) = self.world.with_state(|state| {
                (
                    state
                        .database
                        .values()
                        .find(|row| row.database_id == client.database_id)
                        .cloned(),
                    state.client_traffic.get(&client.database_id).cloned(),
                )
            });
            if viewer == 0 {
                write_client_info_query_part(
                    &mut cmd,
                    client,
                    show_addresses,
                    row.as_ref(),
                    traffic.as_ref(),
                    &avatars,
                );
            } else {
                write_client_info_part(
                    &mut cmd,
                    client,
                    show_addresses,
                    row.as_ref(),
                    traffic.as_ref(),
                    &avatars,
                );
            }
        }
        out.push(cmd.into_packet());
        0
    }

    /// `servervariables` / `servergetvariables` — the fields a
    /// `notifyserverupdated` notification carries.
    ///
    /// This is a different message from `serverinfo`: it is declared with a
    /// `notify` name (`notifyserverupdated`), and its field set is the mutable
    /// half of the server rather than the full info. Answering `serverinfo` to
    /// this command is a reply the client cannot parse with the shape it
    /// expects, which is why the command looked broken.
    fn server_updated(&self, out: &mut Vec<OutPacket>) -> u32 {
        out.push(Self::server_updated_packet(
            &self.world,
            self.config.port,
            self.uptime(),
        ));
        0
    }

    /// Builds the `notifyserverupdated` body for one world.
    ///
    /// A method rather than inline code because `serveredit sid=` announces the
    /// change to the *edited* server's clients, which is a different world than
    /// the caller's.
    pub(crate) fn server_updated_packet(world: &World, port: u16, uptime: i64) -> OutPacket {
        let (
            clients,
            query_clients,
            channels,
            welcome,
            max_clients,
            has_password,
            settings,
            uploaded,
            downloaded,
        ) = world.with_state(|state| {
            (
                state.clients.len() as u32,
                state
                    .clients
                    .values()
                    .filter(|client| client.client_type == 1)
                    .count() as u32,
                state.channels.len() as u64,
                state.welcome_message.clone(),
                state.max_clients,
                !state.password.is_empty(),
                state.settings.clone(),
                state.bytes_uploaded,
                state.bytes_downloaded,
            )
        });

        let mut cmd = new_command("notifyserverupdated");
        cmd.arg("virtualserver_welcomemessage", &welcome);
        cmd.arg("virtualserver_maxclients", max_clients);
        cmd.arg("virtualserver_clientsonline", clients);
        cmd.arg("virtualserver_channelsonline", channels);
        cmd.arg("virtualserver_uptime", uptime);
        cmd.arg("virtualserver_hostmessage", &settings.hostmessage);
        cmd.arg("virtualserver_hostmessage_mode", settings.hostmessage_mode);
        cmd.arg("virtualserver_flag_password", bool_int(has_password));
        cmd.arg(
            "virtualserver_default_channel_admin_group",
            settings.default_channel_admin_group,
        );
        cmd.arg(
            "virtualserver_max_download_total_bandwidth",
            unlimited(settings.max_download_bandwidth_total),
        );
        cmd.arg(
            "virtualserver_max_upload_total_bandwidth",
            unlimited(settings.max_upload_bandwidth_total),
        );
        cmd.arg(
            "virtualserver_complain_autoban_count",
            settings.complain_autoban_count,
        );
        cmd.arg(
            "virtualserver_complain_autoban_time",
            settings.complain_autoban_time,
        );
        cmd.arg(
            "virtualserver_complain_remove_time",
            settings.complain_remove_time,
        );
        cmd.arg(
            "virtualserver_min_clients_in_channel_before_forced_silence",
            settings.min_clients_in_channel_before_forced_silence,
        );
        cmd.arg(
            "virtualserver_antiflood_points_tick_reduce",
            settings.antiflood_points_tick_reduce,
        );
        cmd.arg(
            "virtualserver_antiflood_points_needed_command_block",
            settings.antiflood_points_to_command_block,
        );
        cmd.arg(
            "virtualserver_antiflood_points_needed_ip_block",
            settings.antiflood_points_to_ip_block,
        );
        cmd.arg("virtualserver_client_connections", 0);
        cmd.arg("virtualserver_query_client_connections", 0);
        cmd.arg("virtualserver_queryclientsonline", query_clients);
        cmd.arg(
            "virtualserver_download_quota",
            unlimited(settings.download_quota),
        );
        cmd.arg(
            "virtualserver_upload_quota",
            unlimited(settings.upload_quota),
        );
        cmd.arg("virtualserver_month_bytes_downloaded", downloaded);
        cmd.arg("virtualserver_month_bytes_uploaded", uploaded);
        cmd.arg("virtualserver_total_bytes_downloaded", downloaded);
        cmd.arg("virtualserver_total_bytes_uploaded", uploaded);
        cmd.arg(
            "virtualserver_port",
            if settings.voice_port != 0 {
                i32::from(settings.voice_port)
            } else {
                i32::from(port)
            },
        );
        cmd.arg("virtualserver_autostart", bool_int(settings.autostart));
        cmd.arg("virtualserver_machine_id", &settings.machine_id);
        cmd.arg(
            "virtualserver_needed_identity_security_level",
            settings.needed_identity_security_level,
        );
        cmd.arg("virtualserver_log_client", bool_int(settings.log_client));
        cmd.arg("virtualserver_log_query", bool_int(settings.log_query));
        cmd.arg("virtualserver_log_channel", bool_int(settings.log_channel));
        cmd.arg(
            "virtualserver_log_permissions",
            bool_int(settings.log_permissions),
        );
        cmd.arg("virtualserver_log_server", bool_int(settings.log_server));
        cmd.arg(
            "virtualserver_log_filetransfer",
            bool_int(settings.log_filetransfer),
        );
        cmd.arg(
            "virtualserver_min_client_version",
            settings.min_client_version,
        );
        cmd.arg("virtualserver_reserved_slots", settings.reserved_slots);
        let averages = voice_averages(world);
        cmd.arg(
            "virtualserver_total_packetloss_speech",
            format!("{:.4}", averages.speech),
        );
        cmd.arg(
            "virtualserver_total_packetloss_keepalive",
            format!("{:.4}", averages.keepalive),
        );
        cmd.arg(
            "virtualserver_total_packetloss_control",
            format!("{:.4}", averages.control),
        );
        cmd.arg(
            "virtualserver_total_packetloss_total",
            format!("{:.4}", averages.total),
        );
        cmd.arg("virtualserver_total_ping", format!("{:.4}", averages.ping));
        cmd.arg(
            "virtualserver_weblist_enabled",
            bool_int(settings.weblist_enabled),
        );
        // The stock 3.13.9 build numbers for the mobile clients. They are
        // reported but not enforced; a server that wants a minimum sets
        // `virtualserver_min_client_version` for the desktop clients.
        cmd.arg("virtualserver_min_android_version", 1559834030);
        cmd.arg("virtualserver_min_ios_version", 1559144369);
        cmd.arg("virtualserver_antiflood_points_needed_plugin_block", 0);
        cmd.into_packet()
    }

    fn server_info(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
        let (
            clients_online,
            query_clients_online,
            channels_online,
            created,
            name,
            welcome,
            max_clients,
            password,
            settings,
            uploaded,
            downloaded,
        ) = self.world.with_state(|state| {
            let created = state
                .channels
                .get(&state.default_channel())
                .map(|c| c.created_at)
                .unwrap_or(0);
            (
                state.clients.len() as u32,
                state
                    .clients
                    .values()
                    .filter(|client| client.client_type == 1)
                    .count() as u32,
                state.channels.len() as u32,
                created,
                state.name.clone(),
                state.welcome_message.clone(),
                state.max_clients,
                state.password.clone(),
                state.settings.clone(),
                state.bytes_uploaded,
                state.bytes_downloaded,
            )
        });

        let mut cmd = nameless();
        // Optional in the declaration, but every real server sends it and it is
        // how a client pins the server it connected to.
        cmd.arg(
            "virtualserver_unique_identifier",
            self.config.identity.to_pub().get_uid(),
        );
        cmd.arg("virtualserver_name", &name);
        cmd.arg("virtualserver_welcomemessage", &welcome);
        cmd.arg("virtualserver_platform", platform_name());
        cmd.arg("virtualserver_version", crate::server_version());
        cmd.arg("virtualserver_maxclients", max_clients);
        cmd.arg("virtualserver_password", &password);
        cmd.arg("virtualserver_clientsonline", clients_online);
        cmd.arg("virtualserver_channelsonline", channels_online);
        cmd.arg("virtualserver_created", created);
        cmd.arg("virtualserver_uptime", self.uptime());
        cmd.arg(
            "virtualserver_codec_encryption_mode",
            settings.codec_encryption_mode,
        );
        cmd.arg("virtualserver_hostmessage", &settings.hostmessage);
        cmd.arg("virtualserver_hostmessage_mode", settings.hostmessage_mode);
        // The official snapshot keeps a forward-slash base on every host. A
        // native Windows path would reach the wire as `files\\virtualserver_1`
        // and differ from the Unix reply for no client-visible reason.
        let filebase = self
            .files_dir
            .join(format!("virtualserver_{}", self.server_id))
            .to_string_lossy()
            .replace('\\', "/");
        cmd.arg("virtualserver_filebase", &filebase);
        cmd.arg(
            "virtualserver_default_server_group",
            settings.default_server_group,
        );
        cmd.arg(
            "virtualserver_default_channel_group",
            settings.default_channel_group,
        );
        cmd.arg(
            "virtualserver_flag_password",
            bool_int(!password.is_empty()),
        );
        cmd.arg(
            "virtualserver_default_channel_admin_group",
            settings.default_channel_admin_group,
        );
        cmd.arg(
            "virtualserver_max_download_total_bandwidth",
            unlimited(settings.max_download_bandwidth_total),
        );
        cmd.arg(
            "virtualserver_max_upload_total_bandwidth",
            unlimited(settings.max_upload_bandwidth_total),
        );
        cmd.arg("virtualserver_hostbanner_url", &settings.hostbanner_url);
        cmd.arg(
            "virtualserver_hostbanner_gfx_url",
            &settings.hostbanner_gfx_url,
        );
        cmd.arg(
            "virtualserver_hostbanner_gfx_interval",
            settings.hostbanner_gfx_interval,
        );
        cmd.arg(
            "virtualserver_complain_autoban_count",
            settings.complain_autoban_count,
        );
        cmd.arg(
            "virtualserver_complain_autoban_time",
            settings.complain_autoban_time,
        );
        cmd.arg(
            "virtualserver_complain_remove_time",
            settings.complain_remove_time,
        );
        cmd.arg(
            "virtualserver_min_clients_in_channel_before_forced_silence",
            settings.min_clients_in_channel_before_forced_silence,
        );
        cmd.arg(
            "virtualserver_priority_speaker_dimm_modificator",
            format!("{:.4}", settings.priority_speaker_dimm_modificator),
        );
        cmd.arg("virtualserver_id", self.server_id);
        cmd.arg(
            "virtualserver_antiflood_points_tick_reduce",
            settings.antiflood_points_tick_reduce,
        );
        cmd.arg(
            "virtualserver_antiflood_points_needed_command_block",
            settings.antiflood_points_to_command_block,
        );
        cmd.arg(
            "virtualserver_antiflood_points_needed_ip_block",
            settings.antiflood_points_to_ip_block,
        );
        cmd.arg("virtualserver_client_connections", 0);
        cmd.arg("virtualserver_query_client_connections", 0);
        cmd.arg(
            "virtualserver_hostbutton_tooltip",
            &settings.hostbutton_tooltip,
        );
        cmd.arg("virtualserver_hostbutton_url", &settings.hostbutton_url);
        cmd.arg(
            "virtualserver_hostbutton_gfx_url",
            &settings.hostbutton_gfx_url,
        );
        cmd.arg("virtualserver_queryclientsonline", query_clients_online);
        cmd.arg(
            "virtualserver_download_quota",
            unlimited(settings.download_quota),
        );
        cmd.arg(
            "virtualserver_upload_quota",
            unlimited(settings.upload_quota),
        );
        cmd.arg("virtualserver_month_bytes_downloaded", downloaded);
        cmd.arg("virtualserver_month_bytes_uploaded", uploaded);
        cmd.arg("virtualserver_total_bytes_downloaded", downloaded);
        cmd.arg("virtualserver_total_bytes_uploaded", uploaded);
        cmd.arg(
            "virtualserver_port",
            if settings.voice_port != 0 {
                i32::from(settings.voice_port)
            } else {
                i32::from(self.config.port)
            },
        );
        cmd.arg("virtualserver_autostart", bool_int(settings.autostart));
        cmd.arg("virtualserver_machine_id", &settings.machine_id);
        cmd.arg(
            "virtualserver_needed_identity_security_level",
            settings.needed_identity_security_level,
        );
        cmd.arg("virtualserver_log_client", bool_int(settings.log_client));
        cmd.arg("virtualserver_log_query", bool_int(settings.log_query));
        cmd.arg("virtualserver_log_channel", bool_int(settings.log_channel));
        cmd.arg(
            "virtualserver_log_permissions",
            bool_int(settings.log_permissions),
        );
        cmd.arg("virtualserver_log_server", bool_int(settings.log_server));
        cmd.arg(
            "virtualserver_log_filetransfer",
            bool_int(settings.log_filetransfer),
        );
        cmd.arg(
            "virtualserver_min_client_version",
            settings.min_client_version,
        );
        cmd.arg("virtualserver_name_phonetic", &settings.name_phonetic);
        cmd.arg("virtualserver_icon_id", settings.icon_id);
        cmd.arg("virtualserver_reserved_slots", settings.reserved_slots);
        let averages = voice_averages(&self.world);
        cmd.arg(
            "virtualserver_total_packetloss_speech",
            format!("{:.4}", averages.speech),
        );
        cmd.arg(
            "virtualserver_total_packetloss_keepalive",
            format!("{:.4}", averages.keepalive),
        );
        cmd.arg(
            "virtualserver_total_packetloss_control",
            format!("{:.4}", averages.control),
        );
        cmd.arg(
            "virtualserver_total_packetloss_total",
            format!("{:.4}", averages.total),
        );
        cmd.arg("virtualserver_total_ping", format!("{:.4}", averages.ping));
        cmd.arg("virtualserver_ip", "0.0.0.0, ::");
        cmd.arg(
            "virtualserver_weblist_enabled",
            bool_int(settings.weblist_enabled),
        );
        cmd.arg("virtualserver_ask_for_privilegekey", 0);
        cmd.arg("virtualserver_hostbanner_mode", settings.hostbanner_mode);
        cmd.arg(
            "virtualserver_channel_temp_delete_delay_default",
            settings.channel_temp_delete_delay_default,
        );
        cmd.arg("virtualserver_min_android_version", 1559834030);
        cmd.arg("virtualserver_min_ios_version", 1559144369);
        cmd.arg("virtualserver_nickname", &settings.nickname);
        cmd.arg("virtualserver_antiflood_points_needed_plugin_block", 0);
        cmd.arg("virtualserver_capability_extensions", "");
        cmd.arg("virtualserver_file_storage_class", "");
        cmd.arg("virtualserver_status", "online");
        // A stock ServerQuery reply appends the query client's connection
        // counters; a query has none, so they are zero. A voice client's own
        // `setconnectioninfo` values are reported when it asks.
        let stats = self
            .world
            .with_state(|state| state.clients.get(&client_id).map(|c| c.connection.clone()));
        Self::append_connection_stats(&mut cmd, stats.as_ref());
        out.push(cmd.into_packet());
        0
    }

    /// The 24 `connection_*` columns a stock ServerQuery `serverinfo` appends.
    fn append_connection_stats(
        cmd: &mut OutCommand,
        stats: Option<&crate::world::ConnectionStats>,
    ) {
        let stats = stats.cloned().unwrap_or_default();
        cmd.arg("connection_filetransfer_bandwidth_sent", 0);
        cmd.arg("connection_filetransfer_bandwidth_received", 0);
        cmd.arg("connection_filetransfer_bytes_sent_total", 0);
        cmd.arg("connection_filetransfer_bytes_received_total", 0);
        cmd.arg("connection_packets_sent_speech", stats.packets_sent_speech);
        cmd.arg("connection_bytes_sent_speech", stats.bytes_sent_speech);
        cmd.arg(
            "connection_packets_received_speech",
            stats.packets_received_speech,
        );
        cmd.arg(
            "connection_bytes_received_speech",
            stats.bytes_received_speech,
        );
        cmd.arg(
            "connection_packets_sent_keepalive",
            stats.packets_sent_keepalive,
        );
        cmd.arg(
            "connection_bytes_sent_keepalive",
            stats.bytes_sent_keepalive,
        );
        cmd.arg(
            "connection_packets_received_keepalive",
            stats.packets_received_keepalive,
        );
        cmd.arg(
            "connection_bytes_received_keepalive",
            stats.bytes_received_keepalive,
        );
        cmd.arg(
            "connection_packets_sent_control",
            stats.packets_sent_control,
        );
        cmd.arg("connection_bytes_sent_control", stats.bytes_sent_control);
        cmd.arg(
            "connection_packets_received_control",
            stats.packets_received_control,
        );
        cmd.arg(
            "connection_bytes_received_control",
            stats.bytes_received_control,
        );
        let sent_packets =
            stats.packets_sent_speech + stats.packets_sent_keepalive + stats.packets_sent_control;
        let sent_bytes =
            stats.bytes_sent_speech + stats.bytes_sent_keepalive + stats.bytes_sent_control;
        let received_packets = stats.packets_received_speech
            + stats.packets_received_keepalive
            + stats.packets_received_control;
        let received_bytes = stats.bytes_received_speech
            + stats.bytes_received_keepalive
            + stats.bytes_received_control;
        cmd.arg("connection_packets_sent_total", sent_packets);
        cmd.arg("connection_bytes_sent_total", sent_bytes);
        cmd.arg("connection_packets_received_total", received_packets);
        cmd.arg("connection_bytes_received_total", received_bytes);
        let sent_second = stats.bandwidth_sent_second_speech
            + stats.bandwidth_sent_second_keepalive
            + stats.bandwidth_sent_second_control;
        let sent_minute = stats.bandwidth_sent_minute_speech
            + stats.bandwidth_sent_minute_keepalive
            + stats.bandwidth_sent_minute_control;
        let received_second = stats.bandwidth_received_second_speech
            + stats.bandwidth_received_second_keepalive
            + stats.bandwidth_received_second_control;
        let received_minute = stats.bandwidth_received_minute_speech
            + stats.bandwidth_received_minute_keepalive
            + stats.bandwidth_received_minute_control;
        cmd.arg("connection_bandwidth_sent_last_second_total", sent_second);
        cmd.arg("connection_bandwidth_sent_last_minute_total", sent_minute);
        cmd.arg(
            "connection_bandwidth_received_last_second_total",
            received_second,
        );
        cmd.arg(
            "connection_bandwidth_received_last_minute_total",
            received_minute,
        );
    }

    fn server_group_list(&self, query: bool, out: &mut Vec<OutPacket>) -> u32 {
        let groups = self.world.with_state(|state| state.server_groups.clone());
        push_group_list(
            (!query).then_some("notifyservergrouplist"),
            "sgid",
            &groups,
            out,
        );
        0
    }

    fn channel_group_list(&self, query: bool, out: &mut Vec<OutPacket>) -> u32 {
        let groups = self.world.with_state(|state| state.channel_groups.clone());
        push_group_list(
            (!query).then_some("notifychannelgrouplist"),
            "cgid",
            &groups,
            out,
        );
        0
    }

    /// Sends the full server-group list to the caller and every other client.
    ///
    /// A group changed outside the join book: a create, rename, copy or delete.
    /// The caller already gets the list in `out`; the other clients need the
    /// same full list or their book keeps a deleted group forever. The message
    /// is a notification (`notifyservergrouplist`), so it needs no return code.
    fn announce_server_group_list(&self, client_id: u16, out: &mut Vec<OutPacket>) {
        let mut packets = Vec::new();
        self.server_group_list(false, &mut packets);
        if client_id != 0 {
            for packet in &packets {
                self.world.broadcast(Some(client_id), packet);
            }
        }
        out.append(&mut packets);
    }

    /// The channel-group counterpart of [`Self::announce_server_group_list`].
    fn announce_channel_group_list(&self, client_id: u16, out: &mut Vec<OutPacket>) {
        let mut packets = Vec::new();
        self.channel_group_list(false, &mut packets);
        if client_id != 0 {
            for packet in &packets {
                self.world.broadcast(Some(client_id), packet);
            }
        }
        out.append(&mut packets);
    }

    /// The book data a stock server pushes right after `channellistfinished`.
    ///
    /// The stock client does not request the group tables or its own permission
    /// values during the join; a live server sends them unprompted. Without
    /// them the group names render as `%%CLIENT_SERVER_GROUP_NAME%%` and every
    /// channel dialog is disabled, because the client's cached values are all
    /// zero.
    pub fn join_book(&self, client_id: u16) -> Vec<OutPacket> {
        let mut out = Vec::new();
        self.channel_group_list(false, &mut out);
        self.server_group_list(false, &mut out);
        if let Some(packet) = self.needed_permissions(client_id) {
            out.push(packet);
        }
        out
    }

    /// The client's effective permission values, in the official numbering.
    ///
    /// A stock client caches this table from `notifyclientneededpermissions`
    /// and uses it to decide which dialogs and context-menu entries are
    /// enabled. Sending it again after a token or a group change is what makes
    /// the new rights usable without a reconnect.
    fn needed_permissions(&self, client_id: u16) -> Option<OutPacket> {
        let rows = self.world.with_state(|state| {
            let mut rows = Vec::new();
            for (name, wire) in crate::official_ids::OFFICIAL_IDS {
                let Some(internal) = crate::permissions::id(name) else {
                    continue;
                };
                let Some(value) = state.effective_permission(client_id, internal) else {
                    return Vec::new();
                };
                if value != 0 {
                    rows.push((*wire, value));
                }
            }
            rows
        });
        if rows.is_empty() {
            return None;
        }
        let mut cmd = new_command("notifyclientneededpermissions");
        for (i, (wire, value)) in rows.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("permid", wire);
            cmd.arg("permvalue", value);
        }
        Some(cmd.into_packet())
    }

    fn client_update(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let nickname = command
            .get("client_nickname")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let description = command
            .get("client_description")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        // `client_meta_data` is a separate opaque blob, not a description. A
        // TeamSpeak 6 client rewrites it on connect; storing it as the
        // description made the echoed `client_description` too large and the
        // client dropped the connection with `invalid parameter size`.
        let meta_data = Self::optional_text(command, "client_meta_data");
        let input_muted = command.flag("client_input_muted");
        let output_muted = command.flag("client_output_muted");
        let away = command.flag("client_away");
        let away_message = command
            .get("client_away_message")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        // The rest of `clientupdate`'s declared fields. A client that changes
        // its own hardware state, records, or becomes channel commander is
        // reported to everyone; dropping the write made the control snap back
        // on the next book rebuild.
        let input_hardware = command.flag("client_input_hardware");
        let output_hardware = command.flag("client_output_hardware");
        let is_recording = command.flag("client_is_recording");
        let is_channel_commander = command.flag("client_is_channel_commander");
        // Sticky is set by a client on itself with `b_client_is_sticky`, and by
        // an operator on someone else with `b_client_ignore_sticky` (the
        // "override sticky" right). Which one applies depends on the target,
        // handled below.
        let is_sticky = command.flag("client_is_sticky");
        // A client marks itself as a priority speaker; the server relays the flag
        // so other clients can dim it. It is not a permission here.
        let is_priority_speaker = command.flag("client_is_priority_speaker");
        // `client_talk_request` is the client asking to speak. It is a
        // statement, not a grant: store it and report it, and let whoever holds
        // talk power act on it. `client_talk_request_msg` carries the reason.
        let talk_request = command.flag("client_talk_request");
        let talk_request_message = Self::optional_text(command, "client_talk_request_msg");
        let badges = Self::optional_text(command, "client_badges");
        let name_phonetic = Self::optional_text(command, "client_nickname_phonetic");

        // Marking yourself a priority speaker is not a cosmetic flag: it exempts
        // you from the forced-silence limit and is drawn as a distinct icon. It
        // is gated by its own permission, so a guest cannot grant itself one.
        if is_priority_speaker == Some(true) {
            let permid = crate::perm::known::b_client_is_priority_speaker();
            if !self
                .world
                .with_state(|state| state.client_allows(client_id, permid))
            {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // Becoming channel commander is a client's own statement about how it
        // speaks, not a grant: a stock 3.13.9 accepts `client_is_channel_commander`
        // from a Guest, so it is not gated here. The priority-speaker flag above
        // keeps its own permission.
        // Asking for talk power needs `b_client_request_talker`. The stock Guest
        // holds it, so a guest can request; an operator revoking the request
        // (`=0`) needs nothing.
        if talk_request == Some(true) {
            let permid = crate::perm::known::b_client_request_talker();
            if !self
                .world
                .with_state(|state| state.client_allows(client_id, permid))
            {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // Pinning yourself to your channel needs `b_client_is_sticky`. Pinning
        // *someone else* (via `clientedit`) needs `b_client_ignore_sticky`; here
        // the target is always the caller, so it is the own permission.
        if is_sticky == Some(true) {
            let permid = crate::perm::known::b_client_is_sticky();
            if !self
                .world
                .with_state(|state| state.client_allows(client_id, permid))
            {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }

        let updated = self.world.with_state(|state| {
            // A rename to a name another live client holds would make the
            // member list ambiguous, and the other client's own book update
            // would fail on the duplicate. Only live connections count: a name
            // that is merely stored belongs to an offline client and does not
            // reserve it, matching the join path.
            if let Some(nickname) = nickname.as_ref()
                && !nickname.is_empty()
            {
                let taken = state
                    .clients
                    .values()
                    .any(|c| c.id != client_id && c.nickname.eq_ignore_ascii_case(nickname));
                if taken {
                    return Err(crate::admission::error::NICKNAME_IN_USE);
                }
            }
            let Some(client) = state.clients.get_mut(&client_id) else {
                return Ok(None);
            };
            let mut nickname_changed = false;
            if let Some(nickname) = nickname
                && !nickname.is_empty()
                && client.nickname != nickname
            {
                client.nickname = nickname;
                nickname_changed = true;
                // A rename is the account's new base, not a new assigned
                // suffix. Persist it on the row too, so the next reconnect
                // recognises the requested name as its own and prefers this
                // base.
                let base = client.nickname.clone();
                if let Some(row) = state
                    .database
                    .values_mut()
                    .find(|row| row.database_id == client.database_id)
                {
                    row.nickname = base.clone();
                    row.base_nickname = base;
                }
            }
            if let Some(description) = description {
                client.description = description;
            }
            if let Some(meta_data) = meta_data {
                client.meta_data = meta_data;
            }
            if let Some(v) = input_muted {
                client.input_muted = v;
            }
            if let Some(v) = output_muted {
                client.output_muted = v;
            }
            if let Some(v) = away {
                client.is_away = v;
            }
            if let Some(message) = away_message {
                client.away_message = message;
            }
            if let Some(v) = input_hardware {
                client.input_hardware = v;
            }
            if let Some(v) = output_hardware {
                client.output_hardware = v;
            }
            if let Some(v) = is_recording {
                client.is_recording = v;
            }
            if let Some(v) = is_channel_commander {
                client.is_channel_commander = v;
            }
            if let Some(v) = is_sticky {
                client.is_sticky = v;
            }
            if let Some(v) = is_priority_speaker {
                client.is_priority_speaker = v;
            }
            if let Some(v) = talk_request {
                client.talk_request = v;
            }
            // `client_is_talker` is deliberately *not* written here. It is the
            // server's answer to a talk request, granted by whoever holds
            // `i_client_talk_power`, and reached through `clientedit`. Letting a
            // client set it on itself would hand out speaking rights, which is
            // the whole point of the request/approve dance.
            if let Some(message) = talk_request_message {
                client.talk_request_message = message;
            }
            if let Some(v) = badges {
                client.badges = v;
            }
            if let Some(v) = name_phonetic {
                client.name_phonetic = v;
            }
            Ok(Some((client.clone(), nickname_changed)))
        });
        let (client, nickname_changed) = match updated {
            Ok(Some(updated)) => updated,
            Ok(None) => return ERROR_CLIENT_INVALID_ID,
            Err(code) => return code,
        };

        let mut cmd = new_command("notifyclientupdated");
        cmd.arg("clid", client.id);
        cmd.arg("invokerid", client.id);
        cmd.arg("invokername", &client.nickname);
        cmd.arg("invokeruid", &client.uid);
        // The stock client checks a nickname in `notifyclientupdated` against
        // the names already in its book *before* removing the target's old
        // entry. Restating an unchanged nickname therefore looks like a
        // duplicate and makes the client drop the connection, so only a real
        // rename carries the field.
        if nickname_changed {
            cmd.arg("client_nickname", &client.nickname);
        }
        cmd.arg("client_input_muted", bool_int(client.input_muted));
        cmd.arg("client_output_muted", bool_int(client.output_muted));
        cmd.arg("client_away", bool_int(client.is_away));
        cmd.arg("client_away_message", &client.away_message);
        cmd.arg("client_description", &client.description);
        cmd.arg("client_input_hardware", bool_int(client.input_hardware));
        cmd.arg("client_output_hardware", bool_int(client.output_hardware));
        cmd.arg("client_is_recording", bool_int(client.is_recording));
        cmd.arg(
            "client_is_channel_commander",
            bool_int(client.is_channel_commander),
        );
        cmd.arg("client_is_sticky", bool_int(client.is_sticky));
        cmd.arg(
            "client_is_priority_speaker",
            bool_int(client.is_priority_speaker),
        );
        // The talk request is a statement the client made; echoing it is what
        // lets the sender's own member list show the request without a refetch.
        cmd.arg("client_talk_request", bool_int(client.talk_request));
        cmd.arg("client_talk_request_msg", &client.talk_request_message);
        cmd.arg("client_badges", &client.badges);
        cmd.arg("client_nickname_phonetic", &client.name_phonetic);
        let packet = cmd.into_packet();

        // The client that changed is told too: it does not assume its write was
        // accepted, and the book is updated from the notification.
        out.push(packet.clone());
        self.world.broadcast(Some(client_id), &packet);
        0
    }

    /// Stores the myTeamSpeak data a client uploaded with `updatemytsdata`.
    ///
    /// A TeamSpeak 6 client sends its signed badge blob here rather than in
    /// `clientinit`. The blob carries the badge UUIDs; a stock 3.13.9 extracts
    /// them and reports `client_signed_badges=<uuid,list>` and
    /// `client_badges=badges=<uuid,list>`, which is what the client draws.
    ///
    /// The same command carries `myts_avatar`, mapped to
    /// `client_myteamspeak_avatar`. It is accepted only for a connection whose
    /// account ID verified in `clientinit`; an unverified client cannot paint
    /// itself with someone else's account avatar.
    ///
    /// The certificate that accompanies the blob is not verified. Verifying it
    /// needs TeamSpeak's myTeamSpeak certificate chain, which this server does
    /// not carry; the client only reaches this point after a verified
    /// `authSign`, so the upload is at least tied to the account that signed in.
    fn update_myts_data(&self, client_id: u16, command: &Command) -> u32 {
        let mut saw_blob = false;
        let mut ids: Vec<String> = Vec::new();
        let mut saw_avatar = false;
        let mut avatar = String::new();
        for (name, value) in &command.args {
            match *name {
                b"myts_signed_badge" => {
                    saw_blob = true;
                    for id in myts_badge_ids(value) {
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                }
                b"myts_avatar" => {
                    saw_avatar = true;
                    avatar = String::from_utf8_lossy(value).into_owned();
                }
                _ => {}
            }
        }
        self.world.with_state(|state| {
            let Some(client) = state.clients.get_mut(&client_id) else {
                return;
            };
            // No blob means the client did not speak about badges; leave
            // whatever was stored alone. An empty blob is a real "no badges".
            if saw_blob {
                let joined = ids.join(",");
                client.signed_badges = joined.clone();
                client.badges = format!("badges={joined}");
            }
            // An empty `myts_avatar` is a real "no avatar"; an absent one leaves
            // the stored value alone. Both are only meaningful for a verified
            // account.
            if saw_avatar && !client.myteamspeak_id.is_empty() {
                client.myteamspeak_avatar = avatar;
            }
        });
        0
    }

    /// Tells every client that this client's myTeamSpeak data changed.
    ///
    /// The uploading client is told directly as well as broadcast; the
    /// broadcast reaches it through the session channel, which may not be
    /// polled yet when the upload arrives during the join.
    pub fn announce_badges(&self, client_id: u16, out: &mut Vec<OutPacket>) {
        let client = self
            .world
            .with_state(|state| state.clients.get(&client_id).cloned());
        let Some(client) = client else {
            return;
        };
        let mut cmd = new_command("notifyclientupdated");
        cmd.arg("clid", client.id);
        cmd.arg("invokerid", client.id);
        cmd.arg("invokername", &client.nickname);
        cmd.arg("invokeruid", &client.uid);
        cmd.arg("client_myteamspeak_id", &client.myteamspeak_id);
        cmd.arg("client_myteamspeak_avatar", &client.myteamspeak_avatar);
        cmd.arg("client_badges", &client.badges);
        cmd.arg("client_signed_badges", &client.signed_badges);
        let packet = cmd.into_packet();
        out.push(packet.clone());
        self.world.broadcast(Some(client_id), &packet);
    }

    fn client_move(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(target) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        // `clid` is optional; the stock client also sends `clid=0` when it
        // means itself (0 is the unassigned id), so both resolve to the caller.
        // Treating 0 as another client looked it up, found none, and refused
        // the self-move with `i_client_move_power`.
        let target_client = command
            .number::<u16>("clid")
            .filter(|id| *id != 0)
            .unwrap_or(client_id);
        log::debug!(
            "client {client_id}: clientmove clid={:?} cid={target}",
            command.get("clid")
        );
        let password = command.text("cpw");
        // Moving into the channel the client is already in is refused the way a
        // stock server refuses it: `channel_already_in` (0x0302). The desktop
        // client and the TS6 client both send this when they are told to
        // enter the channel they are in, and the refusal is what they report
        // as "already member of channel". Our own client avoids sending it.
        //
        // The check comes before the permission checks: the move is refused
        // either way, and the stock answer names the reason.
        let already_there = self.world.with_state(|state| {
            state
                .clients
                .get(&target_client)
                .map(|client| client.channel == target)
                .unwrap_or(false)
        });
        if already_there {
            return ERROR_CHANNEL_ALREADY_IN;
        }
        // Moving someone else is limited by their needed move power; moving
        // yourself is not gated at all.
        if target_client != client_id
            && !self.world.with_state(|state| {
                state.can_act_on(
                    client_id,
                    target_client,
                    crate::perm::known::i_client_move_power(),
                    crate::perm::known::i_client_needed_move_power(),
                )
            })
        {
            out.push(missing_permission_packet(
                crate::perm::known::i_client_move_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }

        // A sticky client is pinned to its channel. Moving *itself* is refused
        // unless it holds `b_client_ignore_sticky`; an operator moving it also
        // needs that override, which is the point of the flag.
        let sticky = self.world.with_state(|state| {
            state
                .clients
                .get(&target_client)
                .map(|c| c.is_sticky)
                .unwrap_or(false)
        });
        if sticky
            && !self.world.with_state(|state| {
                state.client_allows(target_client, crate::perm::known::b_client_ignore_sticky())
                    || (target_client != client_id
                        && state
                            .client_allows(client_id, crate::perm::known::b_client_ignore_sticky()))
            })
        {
            out.push(missing_permission_packet(
                crate::perm::known::b_client_ignore_sticky(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }

        let moved = self.world.with_state(|state| {
            let channel = state.channels.get(&target)?;
            // Joining needs the power that matches the channel's lifetime, and
            // the two overrides are separate: `b_channel_join_ignore_password`
            // and `b_channel_join_ignore_maxclients`. Without them a guest can
            // only enter a channel it is actually allowed to enter.
            let join_power = if channel.is_permanent {
                crate::perm::known::b_channel_join_permanent()
            } else if channel.is_semi {
                crate::perm::known::b_channel_join_semi_permanent()
            } else {
                crate::perm::known::b_channel_join_temporary()
            };
            if !state.client_allows(target_client, join_power) {
                return Some(Err(ERROR_INSUFFICIENT_PERMISSIONS));
            }
            // The join *power* is separate from the lifetime permission: a
            // channel can set a floor with `i_channel_needed_join_power` that a
            // client below it cannot cross, whatever lifetime it may join.
            let join_power_value = state
                .effective_permission(target_client, crate::perm::known::i_channel_join_power())
                .unwrap_or(0);
            let needed_join = state
                .channels
                .get(&target)
                .and_then(|c| {
                    c.permissions
                        .get(&crate::perm::known::i_channel_needed_join_power())
                })
                .map(|g| g.value)
                .unwrap_or(0);
            if join_power_value < needed_join {
                return Some(Err(ERROR_INSUFFICIENT_PERMISSIONS));
            }
            if channel.has_password
                && channel.password != password
                && !state.client_allows(
                    target_client,
                    crate::perm::known::b_channel_join_ignore_password(),
                )
            {
                return Some(Err(ERROR_CHANNEL_INVALID_PASSWORD));
            }
            // A channel's own limit counts the clients already in it. `-1` and
            // `-2` mean unlimited and inherited; both are treated as open.
            let occupants = state
                .clients
                .values()
                .filter(|c| c.channel == target)
                .count();
            if channel.max_clients >= 0
                && occupants as i64 >= channel.max_clients
                && !state.client_allows(
                    target_client,
                    crate::perm::known::b_channel_join_ignore_maxclients(),
                )
            {
                return Some(Err(ERROR_CHANNEL_MAX_CLIENTS));
            }
            // Talk power gates joining, not speaking: a client that cannot talk
            // there must not be able to sit there and listen either.
            let client = state.clients.get(&target_client)?;
            if client.talk_power < channel.needed_talk_power {
                return Some(Err(ERROR_CHANNEL_INSUFFICIENT_TALK_POWER));
            }
            // The channel can also raise a floor with
            // `i_client_needed_talk_power`, compared against the client's
            // resolved `i_client_talk_power`. This is the per-channel variant of
            // `channel_needed_talk_power` and the two are independent.
            let needed_talk = channel
                .permissions
                .get(&crate::perm::known::i_client_needed_talk_power())
                .map(|g| g.value)
                .unwrap_or(0);
            if client.talk_power < needed_talk {
                return Some(Err(ERROR_CHANNEL_INSUFFICIENT_TALK_POWER));
            }
            let client = state.clients.get_mut(&target_client)?;
            let from = client.channel;
            client.channel = target;
            // The destination's channel grants now apply, so the client's talk
            // power can change on a move. Resolve it before anyone can ask.
            state.refresh_talk_power();
            let client = state.clients.get(&target_client)?.clone();
            Some(Ok((client, from)))
        });
        let Some(moved) = moved else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        let (client, from) = match moved {
            Ok(moved) => moved,
            Err(code) => return code,
        };

        let (invoker_name, invoker_uid) = self.invoker(client_id);
        let mut cmd = new_command("notifyclientmoved");
        cmd.arg("clid", client.id);
        cmd.arg("reasonid", 1);
        cmd.arg("cfid", from);
        cmd.arg("ctid", target);
        cmd.arg("invokerid", client_id);
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        let packet = cmd.into_packet();

        out.push(packet.clone());
        self.log.record(
            crate::log::Category::Client,
            format!(
                "client `{}` ({}) moved from channel {from} to {target}",
                client.nickname, client.id
            ),
        );
        // A move concerns both channels: the one left and the one entered.
        //
        // It is sent once. Sending it per channel reaches a voice client
        // twice, because a voice client subscribes to nothing and therefore
        // receives every channel event — and a client that applies the same
        // move twice answers "already member of channel" and drops the
        // connection. That is how one person's channel switch could disconnect
        // everyone else on the server.
        self.world
            .broadcast_event(Some(client_id), &packet, EventCategory::Channel(target));
        0
    }

    fn channel_create(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let name = command.text("channel_name");
        if name.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let parent = command.number::<u64>("cpid").unwrap_or(0);
        // The tree depth a client may create is capped by `i_channel_max_depth`
        // (and floored by `i_channel_min_depth`). `-1` means no limit, which is
        // the stock admin value.
        let (max_depth, min_depth) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(client_id, crate::perm::known::i_channel_max_depth())
                    .unwrap_or(0),
                state
                    .effective_permission(client_id, crate::perm::known::i_channel_min_depth())
                    .unwrap_or(0),
            )
        });
        if parent != 0 {
            let depth = self.world.with_state(|state| state.channel_depth(parent));
            // `depth` is the parent's own depth (0 for a top-level parent), so a
            // child of it sits at `depth + 1`.
            let child_depth = depth + 1;
            if max_depth >= 0 && child_depth > max_depth as i64 {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_max_depth(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
            if child_depth < min_depth as i64 {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_min_depth(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        let topic = command.text("channel_topic");
        let description = command.text("channel_description");
        // The wire has two lifetime flags and no explicit "temporary" one:
        // permanent if `channel_flag_permanent` is set, semi-permanent if
        // `channel_flag_semi_permanent` is, otherwise temporary. A create with
        // only a name is therefore temporary, not permanent.
        let is_permanent = command.flag("channel_flag_permanent").unwrap_or(false);
        let is_semi = command.flag("channel_flag_semi_permanent").unwrap_or(false) && !is_permanent;
        let type_permid = if is_permanent {
            crate::perm::known::b_channel_create_permanent()
        } else if is_semi {
            crate::perm::known::b_channel_create_semi_permanent()
        } else {
            crate::perm::known::b_channel_create_temporary()
        };
        if !self.permits(client_id, type_permid) {
            out.push(missing_permission_packet(type_permid, ""));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let password = command.text("channel_password");
        let max_clients = command.number::<i64>("channel_maxclients").unwrap_or(-1);
        let max_family_clients = command
            .number::<i64>("channel_maxfamilyclients")
            .unwrap_or(-1);
        let needed_talk_power = command
            .number::<i32>("channel_needed_talk_power")
            .unwrap_or(0);
        // Creating a channel that requires talk power is the same permission as
        // raising it afterwards; a non-zero value is refused without it.
        if needed_talk_power > 0 {
            let permid = crate::perm::known::b_channel_modify_needed_talk_power();
            if !self
                .world
                .with_state(|state| state.client_allows(client_id, permid))
            {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // The voice settings and display extras a client can send on create.
        // Ignoring them meant the channel was made with the stock codec and no
        // phonetic name, and the client's own `channelcreate` echoed back the
        // values it had asked for — which then vanished on the next listing.
        // The stock default for a new channel is Opus Voice (4); the default
        // channel happens to use Opus Music (5), which made a name-only create
        // demand the Opus-Music right that Guest and Normal do not hold.
        let codec = command.number::<u32>("channel_codec").unwrap_or(4);
        let requested_quality = command.number::<u32>("channel_codec_quality");
        let codec_quality = requested_quality.unwrap_or(10);
        // Creating a channel with a codec needs the right for *that* codec, not
        // just the right to create a channel. A stock Guest holds only the Opus
        // voice one.
        if let Some(permid) = Self::codec_create_permission(codec)
            && !self.permits(client_id, permid)
        {
            out.push(missing_permission_packet(permid, ""));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        // The quality ceiling and latency floor are per-permission caps: a client
        // may not create a channel at a quality above
        // `i_channel_create_modify_with_codec_maxquality` or a latency below
        // `..._latency_factor_min`. Both are compared against the value sent.
        let (max_quality, min_latency) = self.world.with_state(|state| {
            (
                state
                    .highest_permission(
                        client_id,
                        crate::perm::known::i_channel_create_modify_with_codec_maxquality(),
                    )
                    .unwrap_or(10),
                state
                    .highest_permission(
                        client_id,
                        crate::perm::known::i_channel_create_modify_with_codec_latency_factor_min(),
                    )
                    .unwrap_or(0),
            )
        });
        // The cap only applies to a quality the caller actually sent. A stock
        // Guest's cap is 7 while the protocol's default quality is 10, and a real
        // 3.13.9 lets a guest create a channel with no explicit quality — so
        // comparing the default against the cap would refuse a guest something
        // the real server allows.
        if let Some(quality) = requested_quality
            && quality as i32 > max_quality
        {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_create_modify_with_codec_maxquality(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let latency = command
            .number::<u32>("channel_codec_latency_factor")
            .unwrap_or(1);
        if (latency as i32) < min_latency {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_create_modify_with_codec_latency_factor_min(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        // `channel_delete_delay` on a temporary channel needs
        // `i_channel_create_modify_with_temp_delete_delay` to set a value above
        // the server default.
        if let Some(delay) = command.number::<u32>("channel_delete_delay") {
            let limit = self.world.with_state(|state| {
                state
                    .effective_permission(
                        client_id,
                        crate::perm::known::i_channel_create_modify_with_temp_delete_delay(),
                    )
                    .unwrap_or(i32::MAX)
            });
            if limit >= 0 && delay as i32 > limit {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_create_modify_with_temp_delete_delay(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // `channel_delete_delay` is optional; a temporary channel that does not
        // name one gets the server's default, which is what
        // `virtualserver_channel_temp_delete_delay_default` is for. A permanent
        // channel has no delay to inherit.
        let requested_delay = command.number::<u32>("channel_delete_delay");
        let name_phonetic = command.text("channel_name_phonetic");
        let requested_order = command.number::<u64>("channel_order");
        // A private channel is hidden from clients that are not in it; the
        // field is stored so the list and the tree can honour it.
        let is_private = command.flag("channel_flag_private").unwrap_or(false);
        // Per-channel voice encryption is a property of the channel; the server
        // mode still overrides it.
        let is_unencrypted = command.flag("channel_codec_is_unencrypted").unwrap_or(true);

        let created = self.world.with_state(|state| {
            if parent != 0 && !state.channels.contains_key(&parent) {
                return None;
            }
            let delete_delay = requested_delay.unwrap_or(if is_permanent || is_semi {
                0
            } else {
                state.settings.channel_temp_delete_delay_default
            });
            let id = state.next_channel_id();
            // An explicit `channel_order` names the previous sibling; without
            // one the channel goes after the last sibling, which is the id the
            // official server writes as the new `channel_order`.
            let order = requested_order.unwrap_or_else(|| {
                State::ordered_sibling_ids(&state.channels, parent)
                    .last()
                    .copied()
                    .unwrap_or(0)
            });
            let channel = Channel {
                id,
                permissions: BTreeMap::new(),
                parent,
                name,
                topic,
                description,
                order,
                codec,
                codec_quality,
                max_clients,
                max_family_clients,
                needed_talk_power,
                is_default: false,
                is_private,
                is_unencrypted,
                is_permanent,
                is_semi,
                has_password: !password.is_empty(),
                password,
                created_at: time::OffsetDateTime::now_utc().unix_timestamp(),
                delete_delay,
                name_phonetic,
                unique_identifier: String::new(),
                // Filled in by the reply, which knows the population and the
                // server setting.
                forced_silence: false,
            };
            state.channels.insert(id, channel.clone());
            Some(channel)
        });
        let Some(channel) = created else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let packet = channel_created_packet(
            &channel,
            client_id,
            &self.invoker(client_id),
            self.codec_encryption_mode(),
        );

        // The creator learns the id from this notification, so it is sent to
        // everyone including them.
        out.push(packet.clone());
        self.world
            .broadcast_event(Some(client_id), &packet, EventCategory::Channel(channel.id));

        // A stock server moves the creator into a new temporary channel. The
        // channel exists only while someone is in it, so leaving the creator
        // behind would hand them a channel the sweep deletes a second later.
        // Semi-permanent and permanent channels stay where the creator is.
        if !is_permanent && !is_semi {
            let moved = self.world.with_state(|state| {
                let from = state.clients.get(&client_id)?.channel;
                let client = state.clients.get_mut(&client_id)?;
                client.channel = channel.id;
                Some((from, client.clone()))
            });
            if let Some((from, client)) = moved {
                let (invoker_name, invoker_uid) = self.invoker(client_id);
                let mut cmd = new_command("notifyclientmoved");
                cmd.arg("clid", client.id);
                cmd.arg("reasonid", 1);
                cmd.arg("cfid", from);
                cmd.arg("ctid", channel.id);
                cmd.arg("invokerid", client_id);
                cmd.arg("invokername", &invoker_name);
                cmd.arg("invokeruid", &invoker_uid);
                let packet = cmd.into_packet();
                out.push(packet.clone());
                self.world.broadcast(Some(client_id), &packet);
            }
        }

        self.log.record(
            crate::log::Category::Channel,
            format!("channel `{}` ({}) created", channel.name, channel.id),
        );
        0
    }

    fn channel_edit(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(channel_id) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        // A channel can raise the bar for editing it with
        // `i_channel_needed_modify_power`, compared against the caller's
        // `i_channel_modify_power`. The field permissions (checked before the
        // handler) decide *what* may change; this decides whether this caller
        // may touch the channel at all. A stock 3.13.9 refuses a Guest on the
        // field's own right (112/113/114/115), so there is deliberately no
        // command-level presence check on `i_channel_modify_power` here: naming
        // 124 for a missing topic right was the measured divergence.
        let (own, needed) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(client_id, crate::perm::known::i_channel_modify_power())
                    .unwrap_or(0),
                state
                    .channels
                    .get(&channel_id)
                    .and_then(|c| {
                        c.permissions
                            .get(&crate::perm::known::i_channel_needed_modify_power())
                    })
                    .map(|g| g.value)
                    .unwrap_or(0),
            )
        });
        if own < needed {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_modify_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let name = command
            .get("channel_name")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let topic = command
            .get("channel_topic")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let description = command
            .get("channel_description")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let order = command.number::<u64>("channel_order");
        // A password set here replaces the old one; an empty one clears it, which
        // is how a channel is unlocked.
        let password = command
            .get("channel_password")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let flag_password = command.flag("channel_flag_password");
        // The Edit Channel dialog submits the chosen lifetime as the two
        // flags; permanent=1, semi-permanent=1, or both 0 for temporary.
        let set_permanent = command.flag("channel_flag_permanent");
        let set_semi = command.flag("channel_flag_semi_permanent");
        let max_clients = command.number::<i64>("channel_maxclients");
        let max_family_clients = command.number::<i64>("channel_maxfamilyclients");
        let needed_talk_power = command.number::<i32>("channel_needed_talk_power");
        let codec = command.number::<u32>("channel_codec");
        let codec_quality = command.number::<u32>("channel_codec_quality");
        let delete_delay = command.number::<u32>("channel_delete_delay");
        let name_phonetic = Self::optional_text(command, "channel_name_phonetic");
        // Raising the bar to enter a channel is a permission of its own: without
        // this a guest could set a channel's needed talk power above everyone
        // else's and lock the channel, or lower it and let anyone in.
        if needed_talk_power.is_some() {
            let permid = crate::perm::known::b_channel_modify_needed_talk_power();
            if !self
                .world
                .with_state(|state| state.client_allows(client_id, permid))
            {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // Editing a channel's codec is gated by the field map above
        // (`b_channel_modify_codec*`), not by the *create* rights — those are
        // about making a channel with a codec, which is a different act. The
        // quality ceiling and latency floor still apply, because they bound the
        // value rather than the right to edit.
        if let Some(quality) = codec_quality {
            let max_quality = self.world.with_state(|state| {
                state
                    .highest_permission(
                        client_id,
                        crate::perm::known::i_channel_create_modify_with_codec_maxquality(),
                    )
                    .unwrap_or(10)
            });
            if quality as i32 > max_quality {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_create_modify_with_codec_maxquality(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        if let Some(latency) = command.number::<u32>("channel_codec_latency_factor") {
            let min_latency = self.world.with_state(|state| {
                state
                    .highest_permission(
                        client_id,
                        crate::perm::known::i_channel_create_modify_with_codec_latency_factor_min(),
                    )
                    .unwrap_or(0)
            });
            if (latency as i32) < min_latency {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_create_modify_with_codec_latency_factor_min(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // Turning a channel temporary is a permission of its own: a client that
        // may edit a channel must not be able to make it expire.
        if command.flag("channel_flag_temporary").unwrap_or(false) {
            let permid = crate::perm::known::b_channel_modify_make_temporary();
            if !self.permits(client_id, permid) {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // Marking a channel's codec encrypted, and ending group inheritance, are
        // likewise separate rights.
        let codec_is_unencrypted = command.flag("channel_codec_is_unencrypted");
        if codec_is_unencrypted == Some(false)
            && !self.permits(
                client_id,
                crate::perm::known::b_channel_modify_make_codec_encrypted(),
            )
        {
            out.push(missing_permission_packet(
                crate::perm::known::b_channel_modify_make_codec_encrypted(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        if command.flag("channel_flag_inherit").is_some()
            && !self.permits(
                client_id,
                crate::perm::known::b_channel_group_inheritance_end(),
            )
        {
            out.push(missing_permission_packet(
                crate::perm::known::b_channel_group_inheritance_end(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        // Read before the closure takes ownership of both.
        let password_sent = password.is_some();
        let flag_sent = flag_password.is_some();

        let edited = self.world.with_state(|state| {
            let channel = state.channels.get_mut(&channel_id)?;
            match (set_permanent, set_semi) {
                (Some(true), _) => {
                    channel.is_permanent = true;
                    channel.is_semi = false;
                    channel.delete_delay = 0;
                }
                (_, Some(true)) => {
                    channel.is_permanent = false;
                    channel.is_semi = true;
                    channel.delete_delay = 0;
                }
                (Some(false), Some(false)) => {
                    channel.is_permanent = false;
                    channel.is_semi = false;
                }
                _ => {}
            }
            let mut name_changed = false;
            if let Some(name) = name
                && !name.is_empty()
                && channel.name != name
            {
                channel.name = name;
                name_changed = true;
            }
            if let Some(topic) = topic {
                channel.topic = topic;
            }
            if let Some(description) = description {
                channel.description = description;
            }
            if let Some(order) = order {
                channel.order = order;
            }
            if let Some(password) = password {
                channel.password = password;
                channel.has_password = !channel.password.is_empty();
            }
            if let Some(flag) = flag_password {
                // `channel_flag_password=0` clears the password even when none
                // was sent, which is what a shell's "remove password" does.
                if !flag {
                    channel.password.clear();
                }
                channel.has_password = flag && !channel.password.is_empty();
            }
            if let Some(limit) = max_clients {
                channel.max_clients = limit;
            }
            if let Some(limit) = max_family_clients {
                channel.max_family_clients = limit;
            }
            if let Some(power) = needed_talk_power {
                channel.needed_talk_power = power;
            }
            if let Some(codec) = codec {
                channel.codec = codec;
            }
            if let Some(quality) = codec_quality {
                channel.codec_quality = quality;
            }
            if let Some(value) = codec_is_unencrypted {
                channel.is_unencrypted = value;
            }
            if let Some(delay) = delete_delay {
                channel.delete_delay = delay;
            }
            if let Some(phonetic) = name_phonetic {
                channel.name_phonetic = phonetic;
            }
            // Whether the password changed decides if the separate notification
            // is needed: a client keeps no copy of the password, so the
            // `notifychanneledited` alone does not tell it the lock changed.
            let password_changed = password_sent || flag_sent;
            Some((channel.clone(), password_changed, name_changed))
        });
        let Some((channel, password_changed, name_changed)) = edited else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let (invoker_name, invoker_uid) = self.invoker(client_id);
        let mut cmd = new_command("notifychanneledited");
        cmd.arg("cid", channel.id);
        // `Reason::Channeledit` (10): a real edit carries the client that made
        // it. `Reason::Channelupdate` (9) is reserved for the invokerless
        // `channelgetdescription` reply.
        cmd.arg("reasonid", 10);
        cmd.arg("invokerid", client_id);
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        // A channel name restated unchanged is a duplicate to the client's
        // channel book (it checks the name map before removing the old entry),
        // which turns even a no-op `channeledit` into an error that drops the
        // connection. Only a real rename carries the name.
        if name_changed {
            cmd.arg("channel_name", &channel.name);
        }
        cmd.arg("channel_topic", &channel.topic);
        cmd.arg("channel_description", &channel.description);
        cmd.arg("channel_order", channel.order);
        cmd.arg("channel_flag_password", bool_int(channel.has_password));
        cmd.arg("channel_maxclients", channel.max_clients);
        cmd.arg("channel_maxfamilyclients", channel.max_family_clients);
        cmd.arg("channel_needed_talk_power", channel.needed_talk_power);
        cmd.arg("channel_codec", channel.codec);
        cmd.arg("channel_codec_quality", channel.codec_quality);
        cmd.arg("channel_codec_latency_factor", 1);
        cmd.arg(
            "channel_codec_is_unencrypted",
            bool_int(crate::world::channel_is_unencrypted(
                &channel,
                self.codec_encryption_mode(),
            )),
        );
        cmd.arg("channel_delete_delay", channel.delete_delay);
        cmd.arg("channel_name_phonetic", &channel.name_phonetic);
        cmd.arg("channel_flag_default", bool_int(channel.is_default));
        cmd.arg("channel_flag_private", bool_int(channel.is_private));
        cmd.arg("channel_flag_permanent", bool_int(channel.is_permanent));
        cmd.arg("channel_flag_semi_permanent", bool_int(channel.is_semi));
        cmd.arg(
            "channel_flag_maxclients_unlimited",
            bool_int(channel.max_clients < 0),
        );
        cmd.arg(
            "channel_flag_maxfamilyclients_unlimited",
            bool_int(channel.max_family_clients < 0),
        );
        cmd.arg("channel_flag_maxfamilyclients_inherited", 0);
        cmd.arg("channel_icon_id", 0);
        cmd.arg("invokerid", client_id);
        let packet = cmd.into_packet();

        out.push(packet.clone());
        self.world
            .broadcast_event(Some(client_id), &packet, EventCategory::Channel(channel.id));

        if password_changed {
            // `notifychannelpasswordchanged` is its own notification; the client
            // uses it to redraw the lock on the channel rather than wait for a
            // relist.
            let mut changed = new_command("notifychannelpasswordchanged");
            changed.arg("cid", channel.id);
            let changed = changed.into_packet();
            out.push(changed.clone());
            self.world.broadcast_event(
                Some(client_id),
                &changed,
                EventCategory::Channel(channel.id),
            );
        }
        0
    }

    fn channel_delete(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(channel_id) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        let default_channel = self.world.with_state(|state| state.default_channel());
        if channel_id == default_channel {
            return ERROR_CHANNEL_INVALID_ID;
        }
        // The lifetime decides which delete permission applies: deleting a
        // permanent channel is a different right from deleting a temporary one,
        // and `force` has its own. A caller that may remove a temporary channel
        // should not be able to remove a permanent one.
        let lifetime_permid = self.world.with_state(|state| {
            let channel = state.channels.get(&channel_id)?;
            Some(if channel.is_permanent {
                crate::perm::known::b_channel_delete_permanent()
            } else if channel.delete_delay > 0 {
                crate::perm::known::b_channel_delete_semi_permanent()
            } else {
                crate::perm::known::b_channel_delete_temporary()
            })
        });
        if let Some(permid) = lifetime_permid
            && !self.permits(client_id, permid)
        {
            out.push(missing_permission_packet(permid, ""));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        if command.flag("force").unwrap_or(false) {
            let force = crate::perm::known::b_channel_delete_flag_force();
            if !self.permits(client_id, force) {
                out.push(missing_permission_packet(force, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // Deleting is a power, compared against the channel's own
        // `i_channel_needed_delete_power`. A channel can raise that bar to keep a
        // lower tier from removing it.
        let (power, needed) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(client_id, crate::perm::known::i_channel_delete_power())
                    .unwrap_or(0),
                state
                    .channels
                    .get(&channel_id)
                    .and_then(|c| {
                        c.permissions
                            .get(&crate::perm::known::i_channel_needed_delete_power())
                    })
                    .map(|g| g.value)
                    .unwrap_or(0),
            )
        });
        if power < needed {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_delete_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        // Without `force`, a channel someone is sitting in is refused rather
        // than emptied: the client expects to have to confirm, and silently
        // moving its occupants is how a delete loses people.
        let force = command.flag("force").unwrap_or(false);
        let occupied = self
            .world
            .with_state(|state| state.clients.values().any(|c| c.channel == channel_id));
        if occupied && !force {
            return ERROR_CHANNEL_NOT_EMPTY;
        }

        let deleted = self.world.with_state(|state| {
            let default_channel = state.default_channel();
            let channel = state.channels.remove(&channel_id)?;
            // Anyone in the channel falls back to the default one.
            for client in state.clients.values_mut() {
                if client.channel == channel_id {
                    client.channel = default_channel;
                }
            }
            Some(channel)
        });
        let Some(channel) = deleted else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let (invoker_name, invoker_uid) = self.invoker(client_id);
        let mut cmd = new_command("notifychanneldeleted");
        cmd.arg("cid", channel.id);
        cmd.arg("invokerid", client_id);
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        let packet = cmd.into_packet();

        out.push(packet.clone());
        self.world
            .broadcast_event(Some(client_id), &packet, EventCategory::Channel(channel.id));
        self.log.record(
            crate::log::Category::Channel,
            format!("channel `{}` ({}) deleted", channel.name, channel.id),
        );
        0
    }

    fn subscribe(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        // Subscribing is a power, compared against the channel's
        // `i_channel_needed_subscribe_power`. A channel can hide its events from
        // clients below that floor, which is what keeps a busy channel's traffic
        // off a guest's connection.
        let (channels, power) = self.world.with_state(|state| {
            let power = state
                .effective_permission(client_id, crate::perm::known::i_channel_subscribe_power())
                .unwrap_or(0);
            let channels = match command.number::<u64>("cid") {
                Some(id) if state.channels.contains_key(&id) => vec![id],
                Some(_) => Vec::new(),
                // `channelsubscribeall` names no channel; every one is meant.
                None => state.channels.keys().copied().collect(),
            };
            (channels, power)
        });

        // A client may hold at most `i_client_max_channel_subscriptions`
        // subscriptions. `-1` is unlimited, which is the stock value. The count
        // is the channels this command would add, checked before any of them is
        // acknowledged so a partial subscribe cannot leave the client over.
        let max_subs = self.world.with_state(|state| {
            state
                .effective_permission(
                    client_id,
                    crate::perm::known::i_client_max_channel_subscriptions(),
                )
                .unwrap_or(-1)
        });
        if max_subs >= 0 && channels.len() as i32 > max_subs {
            out.push(missing_permission_packet(
                crate::perm::known::i_client_max_channel_subscriptions(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }

        let mut subscribed = Vec::new();
        for id in channels {
            let needed = self.world.with_state(|state| {
                state
                    .channels
                    .get(&id)
                    .and_then(|c| {
                        c.permissions
                            .get(&crate::perm::known::i_channel_needed_subscribe_power())
                    })
                    .map(|g| g.value)
                    .unwrap_or(0)
            });
            if power < needed {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_subscribe_power(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
            subscribed.push(id);
        }

        // `channelsubscribeall` is only the subscription acknowledgement.
        // The tree arrives in the join's single `channellist`; answering this
        // with a `notifychannelcreated` per channel repeats every id the client
        // already has, and its book rejects the duplicate with
        // `invalid channelID` (0x0300) and drops the connection. A stock server
        // sends one `notifychannelsubscribed` per channel and nothing else.
        for id in subscribed {
            let mut cmd = new_command("notifychannelsubscribed");
            cmd.arg("cid", id);
            out.push(cmd.into_packet());
        }
        0
    }

    /// `channelunsubscribe` — the counterpart of `channelsubscribe`.
    ///
    /// A client that stops watching a channel expects the confirmation, the same
    /// way it gets `notifychannelsubscribed` when it starts. Answering `ok`
    /// without it leaves a shell waiting for an event that never comes.
    fn unsubscribe(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let channels = self
            .world
            .with_state(|state| match command.number::<u64>("cid") {
                Some(id) if state.channels.contains_key(&id) => vec![id],
                Some(_) => Vec::new(),
                None => state.channels.keys().copied().collect(),
            });
        for id in channels {
            let mut cmd = new_command("notifychannelunsubscribed");
            cmd.arg("cid", id);
            out.push(cmd.into_packet());
        }
        0
    }

    fn client_db_info(&self, _client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_CLIENT_INVALID_ID;
        };
        let row = self.world.with_state(|state| {
            state
                .database
                .values()
                .find(|row| row.database_id == database_id)
                .cloned()
        });
        let Some(row) = row else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        // A stock `clientdbinfo` rejects the query account's id rather than
        // describing it as a regular database client.
        if row.uid == "serveradmin" {
            return ERROR_CLIENT_INVALID_ID;
        }
        let traffic = self
            .world
            .with_state(|state| state.client_traffic.get(&row.database_id).cloned());
        // The account id is per connection, not part of the stored row; a
        // client that is offline has no live value to report.
        let myts_id = self.world.with_state(|state| {
            state
                .clients
                .values()
                .find(|client| {
                    client.database_id == database_id && !client.myteamspeak_id.is_empty()
                })
                .map(|client| client.myteamspeak_id.clone())
                .unwrap_or_default()
        });
        let mut cmd = nameless();
        write_client_db_info_part(
            &mut cmd,
            &row,
            true,
            traffic.as_ref(),
            &self.avatar_files(),
            &myts_id,
        );
        out.push(cmd.into_packet());
        0
    }

    fn client_db_id_from_uid(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        // The database id outlives the connection, so this looks in the client
        // database, not the live list: an admin looking up someone who has
        // disconnected still needs the id, and a live-only lookup answered
        // "empty" for a uid the server has known for months.
        // The request carries `cluid`, not `client_uid`: the field is named for
        // the wire, not the Rust struct. Reading the wrong one made this answer
        // "empty result" for every uid, which is why a client could not resolve
        // its own database id.
        let uid = command.text("cluid");
        let row = self
            .world
            .with_state(|state| state.database.get(&uid).cloned());
        let Some(row) = row else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };

        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyclientdbidfromuid")
        };
        cmd.arg("cluid", &row.uid);
        cmd.arg("cldbid", row.database_id);
        out.push(cmd.into_packet());
        0
    }

    fn client_ids_from_uid(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let uid = command.text("cluid");
        let clients = self.world.with_state(|state| {
            state
                .clients
                .values()
                .filter(|c| c.uid == uid)
                .cloned()
                .collect::<Vec<_>>()
        });
        if clients.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }

        let mut cmd = new_command("notifyclientids");
        for (i, client) in clients.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("cluid", &client.uid);
            cmd.arg("clid", client.id);
            cmd.arg("name", &client.nickname);
        }
        out.push(cmd.into_packet());
        0
    }

    fn client_name_from_db_id(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_CLIENT_INVALID_ID;
        };
        // The database row, not the live list: a name is known for a client that
        // is offline, which is the case an admin most often needs it.
        let row = self.world.with_state(|state| {
            state
                .database
                .values()
                .find(|c| c.database_id == database_id)
                .cloned()
        });
        let Some(row) = row else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };

        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyclientnamefromdbid")
        };
        cmd.arg("cluid", &row.uid);
        cmd.arg("cldbid", row.database_id);
        cmd.arg("name", &row.nickname);
        out.push(cmd.into_packet());
        0
    }

    fn client_find(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let pattern = command.text("pattern").to_lowercase();
        let clients = self.world.with_state(|state| {
            state
                .clients
                .values()
                .filter(|c| c.nickname.to_lowercase().contains(&pattern))
                .cloned()
                .collect::<Vec<_>>()
        });
        if clients.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }

        let mut cmd = nameless();
        for (i, client) in clients.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("clid", client.id);
            cmd.arg("client_nickname", &client.nickname);
        }
        out.push(cmd.into_packet());
        0
    }

    fn channel_find(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let pattern = command.text("pattern").to_lowercase();
        let channels = self.world.with_state(|state| {
            state
                .channels
                .values()
                .filter(|c| c.name.to_lowercase().contains(&pattern))
                .cloned()
                .collect::<Vec<_>>()
        });
        if channels.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }

        let mut cmd = nameless();
        for (i, channel) in channels.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("cid", channel.id);
            cmd.arg("channel_name", &channel.name);
        }
        out.push(cmd.into_packet());
        0
    }

    /// `serverlist` — the one-row list of virtual servers on this instance.
    ///
    /// A `ServerListResponse` is a nameless reply whose required fields are only
    /// `id`, `port` and `status`. The client asks for it with `-short` on
    /// connect, so the optional counters are left out rather than faked.
    fn server_list(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let short = command.flag("short").is_some() || command.flag("-short").is_some();
        let with_uid = command.flag("uid").is_some() || command.flag("-uid").is_some();
        let servers = match &self.registry {
            Some(registry) => registry.list(),
            None => Vec::new(),
        };
        if servers.is_empty() {
            // No registry: this dispatcher serves one world, so report that one.
            let mut cmd = nameless();
            cmd.arg("virtualserver_id", self.server_id);
            cmd.arg("virtualserver_port", self.config.port);
            cmd.arg("virtualserver_status", "online");
            if !short {
                let (clients, queries, max_clients, name, settings, uptime) =
                    self.world.with_state(|state| {
                        (
                            state
                                .clients
                                .values()
                                .filter(|client| client.client_type == 0)
                                .count(),
                            state
                                .clients
                                .values()
                                .filter(|client| client.client_type != 0)
                                .count(),
                            state.max_clients,
                            state.name.clone(),
                            state.settings.clone(),
                            (time::OffsetDateTime::now_utc().unix_timestamp()
                                - self.config.started_at)
                                .max(0),
                        )
                    });
                cmd.arg("virtualserver_clientsonline", clients);
                cmd.arg("virtualserver_queryclientsonline", queries);
                cmd.arg("virtualserver_maxclients", max_clients);
                cmd.arg("virtualserver_uptime", uptime);
                cmd.arg("virtualserver_name", &name);
                cmd.arg("virtualserver_autostart", bool_int(settings.autostart));
                cmd.arg("virtualserver_machine_id", &settings.machine_id);
                if with_uid {
                    cmd.arg(
                        "virtualserver_unique_identifier",
                        self.config.identity.to_pub().get_uid(),
                    );
                }
            }
            out.push(cmd.into_packet());
            return 0;
        }
        let mut cmd = nameless();
        for (i, server) in servers.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("virtualserver_id", server.id);
            cmd.arg("virtualserver_port", self.config.port);
            cmd.arg(
                "virtualserver_status",
                if server.is_running() {
                    "online"
                } else {
                    "offline"
                },
            );
            if short {
                continue;
            }
            let (clients, queries, max_clients, name, settings) =
                server.world.with_state(|state| {
                    (
                        state
                            .clients
                            .values()
                            .filter(|client| client.client_type == 0)
                            .count(),
                        state
                            .clients
                            .values()
                            .filter(|client| client.client_type != 0)
                            .count(),
                        state.max_clients,
                        state.name.clone(),
                        state.settings.clone(),
                    )
                });
            cmd.arg("virtualserver_clientsonline", clients);
            cmd.arg("virtualserver_queryclientsonline", queries);
            cmd.arg("virtualserver_maxclients", max_clients);
            cmd.arg("virtualserver_uptime", server.uptime());
            cmd.arg("virtualserver_name", &name);
            cmd.arg("virtualserver_autostart", bool_int(settings.autostart));
            cmd.arg("virtualserver_machine_id", &settings.machine_id);
            if with_uid {
                cmd.arg(
                    "virtualserver_unique_identifier",
                    server.stored.identity_key().to_pub().get_uid(),
                );
            }
        }
        out.push(cmd.into_packet());
        0
    }

    /// `servercreate` — add a virtual server to the instance.
    ///
    /// The new server gets a fresh identity and one default channel, so it is a
    /// real server from the moment it exists. The reply names its id, which is
    /// what the query and later `serverdelete`/`serverstart` address.
    fn server_create(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(registry) = &self.registry else {
            // A dispatcher with no registry is one world; there is nothing to
            // add a server to.
            return ERROR_NOT_IMPLEMENTED;
        };
        let name = command.text("virtualserver_name");
        if name.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let server = registry.create(&name, self.config.port);
        let mut cmd = nameless();
        cmd.arg("sid", server.id);
        cmd.arg("virtualserver_port", self.config.port);
        out.push(cmd.into_packet());
        0
    }

    /// `serverdelete` — remove a virtual server.
    fn server_delete(&self, command: &Command) -> u32 {
        let Some(registry) = &self.registry else {
            return ERROR_NOT_IMPLEMENTED;
        };
        let Some(id) = command.number::<u64>("sid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if id == self.server_id {
            // Deleting the server you are connected to would pull the ground out
            // from under the session. A real server refuses it the same way.
            return ERROR_SERVER_INVALID_ID;
        }
        if registry.delete(id).is_none() {
            // Either no such server, or it is the last one — both are "invalid
            // id" from the caller's side, and there is nothing to distinguish.
            return ERROR_SERVER_INVALID_ID;
        }
        0
    }

    /// `serverstart` / `serverstop` — flip whether a server accepts joins.
    fn server_start(&self, command: &Command, running: bool) -> u32 {
        let Some(registry) = &self.registry else {
            return ERROR_NOT_IMPLEMENTED;
        };
        let Some(id) = command.number::<u64>("sid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if !registry.set_running(id, running) {
            return ERROR_SERVER_INVALID_ID;
        }
        0
    }

    /// `sendtextmessage` — relay a chat line to the target it was sent to.
    ///
    /// TeamSpeak echoes a message to everyone in the target, including the
    /// sender: a shell renders what came back, not what it sent, so dropping the
    /// sender's own copy would leave their own line missing.
    fn send_text(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let message = command.text("msg");
        if message.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        // `targetmode` 1 is a direct message, 2 the channel, 3 the server.
        let target_mode = command.number::<u32>("targetmode").unwrap_or(2);
        // A direct message names its recipient. Without the id the message has
        // nowhere to go, which is exactly what "not relayed yet" looked like.
        let target = command.number::<u16>("target");

        let sender = self
            .world
            .with_state(|state| state.clients.get(&client_id).cloned());
        let Some(sender) = sender else {
            return ERROR_CLIENT_INVALID_ID;
        };

        let mut cmd = new_command("notifytextmessage");
        cmd.arg("targetmode", target_mode);
        cmd.arg("msg", &message);
        if let Some(target) = target {
            cmd.arg("target", target);
        }
        cmd.arg("invokerid", sender.id);
        cmd.arg("invokername", &sender.nickname);
        cmd.arg("invokeruid", &sender.uid);
        cmd.arg(
            "timestamp",
            time::OffsetDateTime::now_utc().unix_timestamp(),
        );

        let packet = cmd.into_packet();
        self.log.record(
            crate::log::Category::Client,
            format!("`{}` said: {message}", sender.nickname),
        );
        out.push(packet.clone());

        match target_mode {
            // Channel chat reaches everyone in the sender's channel.
            2 => {
                let recipients = self.world.with_state(|state| {
                    state
                        .clients
                        .values()
                        .filter(|c| c.channel == sender.channel && c.id != sender.id)
                        .map(|c| c.id)
                        .collect::<Vec<_>>()
                });
                for id in recipients {
                    self.world.send_to(id, &packet);
                }
                // A query watching the channel's text also hears it. Only
                // queries: the channel members already got it by id, and a
                // broadcast would hand it to clients in other channels.
                self.world
                    .notify_queries(&packet, EventCategory::TextChannel(sender.channel));
            }
            // Server chat reaches everyone.
            3 => self
                .world
                .broadcast_event(Some(client_id), &packet, EventCategory::TextServer),
            // A direct message reaches only its recipient. A missing or unknown
            // target is refused rather than echoed: the sender would otherwise
            // believe it was delivered.
            1 => {
                let Some(target) = target else {
                    return ERROR_PARAMETER_MISSING;
                };
                let exists = self
                    .world
                    .with_state(|state| state.clients.contains_key(&target));
                if !exists {
                    return ERROR_CLIENT_INVALID_ID;
                }
                // Messaging someone directly is a power, and the recipient sets
                // its floor with `i_client_needed_private_textmessage_power`. A
                // client that raised its floor cannot be reached by someone
                // weaker, which is the point of the setting.
                let (power, needed) = self.world.with_state(|state| {
                    (
                        state
                            .effective_permission(
                                client_id,
                                crate::perm::known::i_client_private_textmessage_power(),
                            )
                            .unwrap_or(0),
                        state
                            .effective_permission(
                                target,
                                crate::perm::known::i_client_needed_private_textmessage_power(),
                            )
                            .unwrap_or(0),
                    )
                });
                if power < needed {
                    // The packet was already pushed to `out`; drop it so the
                    // sender is not told the message went through.
                    out.clear();
                    out.push(missing_permission_packet(
                        crate::perm::known::i_client_private_textmessage_power(),
                        "",
                    ));
                    return ERROR_INSUFFICIENT_PERMISSIONS;
                }
                if target != sender.id {
                    self.world.send_to(target, &packet);
                }
                self.world
                    .notify_queries(&packet, EventCategory::TextPrivate);
            }
            _ => {}
        }
        0
    }

    /// `permget` — the value of one permission for this client.
    ///
    /// Answers with `permid`, `permsid` and `permvalue`, which is what the
    /// client's permission editor reads.
    fn perm_get(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(permid) = self.resolve_permid(command) else {
            return ERROR_PARAMETER_MISSING;
        };
        let Some(value) = self
            .world
            .with_state(|state| state.effective_permission(client_id, permid))
        else {
            return ERROR_CLIENT_INVALID_ID;
        };

        let mut cmd = nameless();
        cmd.arg("permid", permissions::wire_id(permid));
        cmd.arg("permsid", permissions::name(permid));
        cmd.arg("permvalue", value);
        out.push(cmd.into_packet());
        0
    }

    /// `permidbyname` — the numeric id of a named permission.
    fn perm_id_by_name(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let name = command.text("permsid");
        let permid = if let Some(permid) = permissions::id(&name) {
            if !permissions::is_wire_known(permid) {
                // A client-only CSV name is not a permission a stock server
                // knows, but it is not a malformed name either.
                return ERROR_DATABASE_EMPTY_RESULT;
            }
            permid
        } else if let Some(permid) = crate::world::grant_power_key(&name) {
            permid
        } else {
            return ERROR_INVALID_PERMISSION_ID;
        };
        let mut cmd = nameless();
        cmd.arg("permsid", &name);
        cmd.arg("permid", permissions::wire_id(permid));
        out.push(cmd.into_packet());
        0
    }

    fn server_group_perm_list(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(group) = command.number::<u64>("sgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let grants = self.world.with_state(|state| {
            state
                .server_groups
                .iter()
                .find(|g| g.id == group)
                .map(|g| g.permissions.clone())
        });
        let Some(grants) = grants else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        if push_perm_list(
            "notifyservergrouppermlist",
            "sgid",
            group,
            &grants,
            wants_permsid(command),
            client_id == 0,
            out,
        ) {
            0
        } else if client_id == 0 {
            ERROR_DATABASE_EMPTY_RESULT
        } else {
            0
        }
    }

    fn channel_group_perm_list(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(group) = command.number::<u64>("cgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let grants = self.world.with_state(|state| {
            state
                .channel_groups
                .iter()
                .find(|g| g.id == group)
                .map(|g| g.permissions.clone())
        });
        let Some(grants) = grants else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        if push_perm_list(
            "notifychannelgrouppermlist",
            "cgid",
            group,
            &grants,
            wants_permsid(command),
            client_id == 0,
            out,
        ) {
            0
        } else if client_id == 0 {
            ERROR_DATABASE_EMPTY_RESULT
        } else {
            0
        }
    }

    fn channel_perm_list(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let grants = self
            .world
            .with_state(|state| state.channels.get(&channel).map(|c| c.permissions.clone()));
        let Some(grants) = grants else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        if push_perm_list(
            "notifychannelpermlist",
            "cid",
            channel,
            &grants,
            wants_permsid(command),
            client_id == 0,
            out,
        ) {
            0
        } else if client_id == 0 {
            ERROR_DATABASE_EMPTY_RESULT
        } else {
            0
        }
    }

    fn client_perm_list(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let grants = self.world.with_state(|state| {
            state
                .database
                .values()
                .find(|c| c.database_id == database_id)
                .map(|c| stored_permissions(&c.permissions))
        });
        let Some(grants) = grants else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        if push_perm_list(
            "notifyclientpermlist",
            "cldbid",
            database_id as u64,
            &grants,
            wants_permsid(command),
            client_id == 0,
            out,
        ) {
            0
        } else if client_id == 0 {
            ERROR_DATABASE_EMPTY_RESULT
        } else {
            0
        }
    }

    fn channel_client_perm_list(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let grants = self.world.with_state(|state| {
            state
                .channel_client_permissions
                .get(&(channel, database_id))
                .cloned()
        });
        let grants = grants.unwrap_or_default();
        let mut cmd = new_command("notifychannelclientpermlist");
        let mut first = true;
        for (id, grant) in grants {
            if !permissions::is_wire_known(id) {
                continue;
            }
            if !first {
                cmd.start_new_part();
            }
            first = false;
            // The declaration is `cid cldbid permid …`, so the two owner ids
            // come first, not last.
            cmd.arg("cid", channel);
            cmd.arg("cldbid", database_id);
            write_perm_part(&mut cmd, id, grant, wants_permsid(command));
        }
        if first {
            return if client_id == 0 {
                ERROR_DATABASE_EMPTY_RESULT
            } else {
                0
            };
        }
        out.push(cmd.into_packet());
        0
    }

    /// `permoverview` — every permission that has a value for a client in a
    /// channel, with its source.
    fn perm_overview(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // Your own overview needs `b_client_permissionoverview_own`; anyone
        // else's needs `b_client_permissionoverview_view`.
        let own = database_id == self.caller_database_id(client_id);
        if !self.permits(
            client_id,
            crate::perm::known::b_client_permissionoverview_view(),
        ) && !(own
            && self.permits(
                client_id,
                crate::perm::known::b_client_permissionoverview_own(),
            ))
        {
            let permid = if own {
                crate::perm::known::b_client_permissionoverview_own()
            } else {
                crate::perm::known::b_client_permissionoverview_view()
            };
            out.push(missing_permission_packet(permid, ""));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let channel = command.number::<u64>("cid").unwrap_or_default();
        let entries = self
            .world
            .with_state(|state| state.permission_overview(database_id, channel, client_id));
        if entries.is_empty() {
            // Same empty-list split: a voice client simply has no rows to show,
            // while ServerQuery reports `database_empty_result`.
            return if client_id == 0 {
                ERROR_DATABASE_EMPTY_RESULT
            } else {
                0
            };
        }

        let mut cmd = new_command("notifypermoverview");
        for (i, entry) in entries.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("cldbid", database_id);
            cmd.arg("cid", channel);
            cmd.arg("t", entry.perm_type);
            cmd.arg("id1", entry.id1);
            cmd.arg("id2", entry.id2);
            cmd.arg("p", permissions::wire_id(entry.permid));
            cmd.arg("v", entry.value);
            cmd.arg("n", bool_int(entry.negated));
            cmd.arg("s", bool_int(entry.skip));
        }
        out.push(cmd.into_packet());
        0
    }

    /// The group `servergroupauto*` edits: the template new clients land in.
    ///
    /// The command names a group *type* (`sgtype`), not an id: type 0 is the
    /// regular default and 1 the query default. This server has one of each, so
    /// type 0 is the guest server group and type 1 is the query group, which it
    /// does not model — a type it does not know is refused rather than guessed.
    /// The server groups whose `i_group_auto_update_type` equals `sgtype`.
    ///
    /// This is the real meaning of the field: a group belongs to a template
    /// class (10 Channel Guest, 15 Server Guest, 30 Server Normal, 45 Server
    /// Admin, …), and `servergroupautoaddperm`/`_delperm` apply a permission to
    /// *every* group in that class at once. A group with no value belongs to no
    /// class and is never touched.
    fn auto_groups(&self, sgtype: u32) -> Vec<u64> {
        self.world.with_state(|state| {
            state
                .server_groups
                .iter()
                .filter(|g| {
                    // "Regular server groups" only: template (0) and query (2)
                    // groups are never auto-updated, which is why a sgtype that
                    // matches only a template changes nothing.
                    g.kind == 1
                        && g.permissions
                            .get(&crate::perm::known::i_group_auto_update_type())
                            .map(|grant| grant.value >= 0 && grant.value as u32 == sgtype)
                            .unwrap_or(false)
                })
                .map(|g| g.id)
                .collect()
        })
    }

    /// `servergroupautoaddperm` — a permission every member of the template
    /// group gets.
    fn auto_group_add_perm(&self, command: &Command) -> u32 {
        let Some(sgtype) = command.number::<u32>("sgtype") else {
            return ERROR_PARAMETER_MISSING;
        };
        let groups = self.auto_groups(sgtype);
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some((permid, grant)) = self.parse_grant(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            // No group in that class is a valid no-op, not an error: a server
            // with no group carrying the class simply has nothing to update.
            self.world.with_state(|state| {
                for id in &groups {
                    if let Some(g) = state.server_groups.iter_mut().find(|g| g.id == *id) {
                        g.permissions.insert(permid, grant);
                    }
                }
                state.refresh_talk_power();
            });
        }
        first_error
    }

    fn auto_group_del_perm(&self, command: &Command) -> u32 {
        let Some(sgtype) = command.number::<u32>("sgtype") else {
            return ERROR_PARAMETER_MISSING;
        };
        let groups = self.auto_groups(sgtype);
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some(permid) = self.resolve_permid(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            self.world.with_state(|state| {
                for id in &groups {
                    if let Some(g) = state.server_groups.iter_mut().find(|g| g.id == *id) {
                        g.permissions.remove(&permid);
                    }
                }
                state.refresh_talk_power();
            });
        }
        first_error
    }

    fn server_group_add_perm(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(group) = command.number::<u64>("sgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if let Some(code) = self.group_edit_refusal(client_id, group, out) {
            return code;
        }
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some((permid, grant)) = self.parse_grant(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            if let Some(code) = self.grant_refusal(client_id, permid, grant.value, out) {
                if !continue_on_error {
                    return code;
                }
                first_error = first_error.max(code);
                continue;
            }
            let found = self.world.with_state(|state| {
                let Some(g) = state.server_groups.iter_mut().find(|g| g.id == group) else {
                    return false;
                };
                g.permissions.insert(permid, grant);
                state.refresh_talk_power();
                true
            });
            if !found {
                // A permission on a group that does not exist is written nowhere
                // and the caller would believe it was granted.
                return ERROR_INVALID_GROUP_ID;
            }
            self.log.record(
                crate::log::Category::Permissions,
                format!(
                    "server group {group} granted {} ({}) = {}",
                    permissions::name(permid),
                    permid,
                    grant.value
                ),
            );
        }
        first_error
    }

    fn server_group_del_perm(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(group) = command.number::<u64>("sgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if let Some(code) = self.group_edit_refusal(client_id, group, out) {
            return code;
        }
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some(permid) = self.resolve_permid(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            // Revoking needs the same Grant-Power as granting: otherwise a client
            // could strip a power it may not hand out, which is the same escalation
            // in reverse.
            if let Some(code) = self.grant_refusal(client_id, permid, 0, out) {
                if !continue_on_error {
                    return code;
                }
                first_error = first_error.max(code);
                continue;
            }
            let found = self.world.with_state(|state| {
                let Some(g) = state.server_groups.iter_mut().find(|g| g.id == group) else {
                    return false;
                };
                g.permissions.remove(&permid);
                state.refresh_talk_power();
                true
            });
            if !found {
                return ERROR_INVALID_GROUP_ID;
            }
        }
        first_error
    }

    fn channel_group_add_perm(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(group) = command.number::<u64>("cgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if let Some(code) = self.channel_group_edit_refusal(client_id, group, out) {
            return code;
        }
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some((permid, grant)) = self.parse_grant(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            if let Some(code) = self.grant_refusal(client_id, permid, grant.value, out) {
                if !continue_on_error {
                    return code;
                }
                first_error = first_error.max(code);
                continue;
            }
            let found = self.world.with_state(|state| {
                let Some(g) = state.channel_groups.iter_mut().find(|g| g.id == group) else {
                    return false;
                };
                g.permissions.insert(permid, grant);
                state.refresh_talk_power();
                true
            });
            if !found {
                return ERROR_INVALID_GROUP_ID;
            }
        }
        first_error
    }

    fn channel_group_del_perm(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(group) = command.number::<u64>("cgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if let Some(code) = self.channel_group_edit_refusal(client_id, group, out) {
            return code;
        }
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some(permid) = self.resolve_permid(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            if let Some(code) = self.grant_refusal(client_id, permid, 0, out) {
                if !continue_on_error {
                    return code;
                }
                first_error = first_error.max(code);
                continue;
            }
            let found = self.world.with_state(|state| {
                let Some(g) = state.channel_groups.iter_mut().find(|g| g.id == group) else {
                    return false;
                };
                g.permissions.remove(&permid);
                state.refresh_talk_power();
                true
            });
            if !found {
                return ERROR_INVALID_GROUP_ID;
            }
        }
        first_error
    }

    fn channel_add_perm(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if let Some(code) = self.channel_perm_tier_refusal(client_id, channel, out) {
            return code;
        }
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some((permid, grant)) = self.parse_grant(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            if let Some(code) = self.grant_refusal(client_id, permid, grant.value, out) {
                if !continue_on_error {
                    return code;
                }
                first_error = first_error.max(code);
                continue;
            }
            let found = self.world.with_state(|state| {
                let Some(c) = state.channels.get_mut(&channel) else {
                    return false;
                };
                c.permissions.insert(permid, grant);
                state.refresh_talk_power();
                true
            });
            if !found {
                return ERROR_CHANNEL_INVALID_ID;
            }
        }
        first_error
    }

    fn channel_del_perm(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if let Some(code) = self.channel_perm_tier_refusal(client_id, channel, out) {
            return code;
        }
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some(permid) = self.resolve_permid(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            if let Some(code) = self.grant_refusal(client_id, permid, 0, out) {
                if !continue_on_error {
                    return code;
                }
                first_error = first_error.max(code);
                continue;
            }
            let found = self.world.with_state(|state| {
                let Some(c) = state.channels.get_mut(&channel) else {
                    return false;
                };
                c.permissions.remove(&permid);
                state.refresh_talk_power();
                true
            });
            if !found {
                return ERROR_CHANNEL_INVALID_ID;
            }
        }
        first_error
    }

    fn client_add_perm(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        let mut changed = false;
        for part in command.part_iter() {
            let Some((permid, grant)) = self.parse_grant(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            if let Some(code) = self.grant_refusal(client_id, permid, grant.value, out) {
                if !continue_on_error {
                    return code;
                }
                first_error = first_error.max(code);
                continue;
            }
            let found = self.world.with_state(|state| {
                let Some(row) = state
                    .database
                    .values_mut()
                    .find(|c| c.database_id == database_id)
                else {
                    return false;
                };
                row.permissions.retain(|(id, ..)| *id != permid);
                row.permissions
                    .push((permid, grant.value, grant.negated, grant.skip));
                state.refresh_talk_power();
                true
            });
            if !found {
                return ERROR_DATABASE_EMPTY_RESULT;
            }
            changed = true;
        }
        if changed {
            self.announce_groups(database_id);
        }
        first_error
    }

    fn client_del_perm(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some(permid) = self.resolve_permid(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            if let Some(code) = self.grant_refusal(client_id, permid, 0, out) {
                if !continue_on_error {
                    return code;
                }
                first_error = first_error.max(code);
                continue;
            }
            let found = self.world.with_state(|state| {
                let Some(row) = state
                    .database
                    .values_mut()
                    .find(|c| c.database_id == database_id)
                else {
                    return false;
                };
                row.permissions.retain(|(id, ..)| *id != permid);
                state.refresh_talk_power();
                true
            });
            if !found {
                return ERROR_DATABASE_EMPTY_RESULT;
            }
        }
        first_error
    }

    fn channel_client_add_perm(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if let Some(code) = self.channel_perm_tier_refusal(client_id, channel, out) {
            return code;
        }
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some((permid, grant)) = self.parse_grant(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            if let Some(code) = self.grant_refusal(client_id, permid, grant.value, out) {
                if !continue_on_error {
                    return code;
                }
                first_error = first_error.max(code);
                continue;
            }
            let found = self.world.with_state(|state| {
                if !state.channels.contains_key(&channel) {
                    return false;
                }
                if !state
                    .database
                    .values()
                    .any(|c| c.database_id == database_id)
                {
                    return false;
                }
                state
                    .channel_client_permissions
                    .entry((channel, database_id))
                    .or_default()
                    .insert(permid, grant);
                state.refresh_talk_power();
                true
            });
            if !found {
                return ERROR_CHANNEL_INVALID_ID;
            }
        }
        first_error
    }

    fn channel_client_del_perm(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if let Some(code) = self.channel_perm_tier_refusal(client_id, channel, out) {
            return code;
        }
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let continue_on_error = command.flag("continueonerror").unwrap_or(false);
        let mut first_error = 0;
        for part in command.part_iter() {
            let Some(permid) = self.resolve_permid(&part) else {
                if !continue_on_error {
                    return ERROR_PARAMETER_MISSING;
                }
                first_error = first_error.max(ERROR_PARAMETER_MISSING);
                continue;
            };
            if let Some(code) = self.grant_refusal(client_id, permid, 0, out) {
                if !continue_on_error {
                    return code;
                }
                first_error = first_error.max(code);
                continue;
            }
            self.world.with_state(|state| {
                if let Some(grants) = state
                    .channel_client_permissions
                    .get_mut(&(channel, database_id))
                {
                    grants.remove(&permid);
                }
                state.refresh_talk_power();
            });
        }
        first_error
    }

    /// The `permid` a permission command names, by id or by name.
    fn resolve_permid<C: Fields>(&self, command: &C) -> Option<u32> {
        if let Some(id) = command.number::<u32>("permid") {
            // External tools send the official numbering; map it back to the
            // internal table. Unknown numbers are tried as internal ids so an
            // older client that sent the CSV order still works.
            return permissions::internal_id(id);
        }
        let name = command.text("permsid");
        permissions::id(&name)
            .filter(|permid| permissions::is_wire_known(*permid))
            .or_else(|| crate::world::grant_power_key(&name))
    }

    /// The grant a permission command describes.
    fn parse_grant<C: Fields>(&self, command: &C) -> Option<(u32, crate::perm::Grant)> {
        let permid = self.resolve_permid(command)?;
        let value = command.number::<i32>("permvalue").unwrap_or(0);
        let negated = command.flag("permnegated").unwrap_or(false);
        let skip = command.flag("permskip").unwrap_or(false);
        Some((
            permid,
            crate::perm::Grant {
                value,
                negated,
                skip,
            },
        ))
    }

    /// `banlist` — every active ban.
    fn ban_list(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
        let bans = self.world.with_state(|state| {
            // A ban whose time has run out is not a ban; drop it before listing
            // so the operator does not have to delete entries the server is
            // already ignoring.
            state.purge_expired_bans();
            state.bans.clone()
        });
        if bans.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let now = time::OffsetDateTime::now_utc().unix_timestamp();

        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifybanlist")
        };
        for (i, ban) in bans.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            // `count` prefixes the *first* row of a client notification; a
            // ServerQuery reply has no count column.
            if i == 0 && client_id != 0 {
                cmd.arg("count", bans.len());
            }
            cmd.arg("banid", ban.id);
            // `ip` is a required `IpAddr` on the wire: an empty value fails to
            // parse and the client drops the whole reply, so one name-only ban
            // made the entire list unreadable. A ban that matches on nickname or
            // uid alone has no address, and the unspecified address is what
            // "matches anything" looks like on the wire.
            cmd.arg(
                "ip",
                if ban.ip.is_empty() {
                    "0.0.0.0"
                } else {
                    &ban.ip
                },
            );
            cmd.arg("name", "");
            cmd.arg("uid", &ban.uid);
            cmd.arg("mytsid", "");
            cmd.arg("lastnickname", &ban.nickname);
            cmd.arg("created", ban.created_at);
            let duration = if ban.expires_at == 0 {
                0
            } else {
                (ban.expires_at - now).max(0)
            };
            cmd.arg("duration", duration);
            let (invoker_name, invoker_uid) = self.world.with_state(|state| {
                state
                    .database
                    .values()
                    .find(|row| row.database_id == ban.creator)
                    .map(|row| (row.nickname.clone(), row.uid.clone()))
                    .unwrap_or_default()
            });
            if client_id == 0 {
                cmd.arg("invokername", &invoker_name);
                cmd.arg("invokercldbid", ban.creator);
                cmd.arg("invokeruid", &invoker_uid);
            } else {
                cmd.arg("invokercldbid", ban.creator);
                cmd.arg("invokername", &invoker_name);
                cmd.arg("invokeruid", &invoker_uid);
            }
            cmd.arg("reason", &ban.reason);
            cmd.arg("enforcements", 0);
        }
        out.push(cmd.into_packet());
        0
    }

    /// `banadd` — add a ban on an ip, a uid, or both.
    /// The caller's database id, or 0 for the query / an unknown client.
    fn caller_database_id(&self, client_id: u16) -> i64 {
        if client_id == 0 {
            // The stock query identity is `serveradmin`; use its database row
            // when this server keeps one.
            return self
                .world
                .with_state(|state| {
                    state
                        .database
                        .values()
                        .find(|row| row.uid == "serveradmin")
                        .map(|row| row.database_id)
                })
                .unwrap_or(1);
        }
        self.world.with_state(|state| {
            state
                .clients
                .get(&client_id)
                .map(|c| c.database_id)
                .unwrap_or(0)
        })
    }

    /// The database id of the stock `serveradmin` query account, if stored.
    fn query_account_database_id(&self) -> Option<i64> {
        self.world.with_state(|state| {
            state
                .database
                .values()
                .find(|row| row.uid == "serveradmin")
                .map(|row| row.database_id)
        })
    }

    /// The caller's uid, or empty when it is not a live client (the query).
    fn caller_uid(&self, client_id: u16) -> String {
        self.world
            .with_state(|state| state.clients.get(&client_id).map(|c| c.uid.clone()))
            .unwrap_or_default()
    }

    /// The longest ban this caller may set, in seconds; `-1` is no cap.
    ///
    /// `i_client_ban_max_bantime` is the authority, and a real 3.13.9 requires
    /// it to be *present*: a caller holding `b_client_ban_create` but not this
    /// permission is refused every ban, naming this one. A value of `-1` is "no
    /// limit", and `0` is a limit of zero (no ban at all) — a permanent ban
    /// (`time=0`) is only allowed when the cap is `-1`, because permanent is
    /// longer than any finite cap.
    fn max_ban_time(&self, client_id: u16) -> Option<i32> {
        if client_id == 0 {
            // Client 0 is the query/server itself and bypasses the permission
            // layer; a stock query can create a ban of any length.
            return Some(-1);
        }
        self.world.with_state(|state| {
            state.effective_permission(client_id, crate::perm::known::i_client_ban_max_bantime())
        })
    }

    fn ban_add(&self, invoker: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let ip = command.text("ip");
        let uid = command.text("uid");
        let nickname = command.text("name");
        // A ban needs at least one thing to match. `name` alone is valid: a ban
        // by nickname is how an admin bans someone whose uid they do not have,
        // and it is the field a shell fills from the member list.
        if ip.is_empty() && uid.is_empty() && nickname.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        // `time` is seconds; 0 means permanent.
        let seconds = command.number::<i64>("time").unwrap_or(0);
        // A caller must hold `i_client_ban_max_bantime` to ban at all, and may
        // not exceed it. `-1` is no limit; a permanent ban (`time=0`) needs it.
        let max = self.max_ban_time(invoker);
        let over = match max {
            None => true,
            Some(-1) => false,
            Some(cap) => seconds == 0 || seconds > i64::from(cap),
        };
        if over {
            out.push(missing_permission_packet(
                crate::perm::known::i_client_ban_max_bantime(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let reason = command.text("banreason");
        let creator = self.caller_database_id(invoker);
        let now = time::OffsetDateTime::now_utc().unix_timestamp();

        let id = self.world.with_state(|state| {
            let id = state.next_ban_id;
            state.next_ban_id += 1;
            state.bans.push(crate::store::StoredBan {
                id,
                ip,
                uid,
                nickname,
                reason,
                created_at: now,
                expires_at: if seconds > 0 { now + seconds } else { 0 },
                creator,
            });
            id
        });
        let mut cmd = nameless();
        cmd.arg("banid", id);
        out.push(cmd.into_packet());
        0
    }

    fn ban_del(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(id) = command.number::<u64>("banid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // Lifting any ban needs `b_client_ban_delete`; lifting one *you* added is
        // also allowed with `b_client_ban_delete_own`, which is how a moderator
        // with a ban cap can undo their own mistake without the broader power.
        let caller = self.caller_database_id(client_id);
        let own = self.world.with_state(|state| {
            state
                .bans
                .iter()
                .find(|b| b.id == id)
                .map(|b| b.creator != 0 && b.creator == caller)
                .unwrap_or(false)
        });
        if !self.permits(client_id, crate::perm::known::b_client_ban_delete())
            && !(own && self.permits(client_id, crate::perm::known::b_client_ban_delete_own()))
        {
            let permid = if own {
                crate::perm::known::b_client_ban_delete_own()
            } else {
                crate::perm::known::b_client_ban_delete()
            };
            out.push(missing_permission_packet(permid, ""));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let removed = self.world.with_state(|state| {
            let before = state.bans.len();
            state.bans.retain(|ban| ban.id != id);
            state.bans.len() != before
        });
        if removed {
            0
        } else {
            ERROR_DATABASE_EMPTY_RESULT
        }
    }

    fn ban_del_all(&self) -> u32 {
        self.world.with_state(|state| state.bans.clear());
        0
    }

    /// `banclient` — ban the ip and uid of a connected client, then drop it.
    fn ban_client(&self, invoker: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(id) = command.number::<u16>("clid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let client = self
            .world
            .with_state(|state| state.clients.get(&id).cloned());
        let Some(client) = client else {
            return ERROR_CLIENT_INVALID_ID;
        };
        if !self.world.with_state(|state| {
            state.can_act_on(
                invoker,
                id,
                crate::perm::known::i_client_ban_power(),
                crate::perm::known::i_client_needed_ban_power(),
            )
        }) {
            out.push(missing_permission_packet(
                crate::perm::known::i_client_ban_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        // `banclient` has a `time` in seconds; 0 is permanent. The reason is
        // what the ban list shows.
        let seconds = command.number::<i64>("time").unwrap_or(0);
        let max = self.max_ban_time(invoker);
        let over = match max {
            None => true,
            Some(-1) => false,
            Some(cap) => seconds == 0 || seconds > i64::from(cap),
        };
        if over {
            out.push(missing_permission_packet(
                crate::perm::known::i_client_ban_max_bantime(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let reason = command.text("banreason");
        let creator = self.caller_database_id(invoker);
        let now = time::OffsetDateTime::now_utc().unix_timestamp();

        self.world.with_state(|state| {
            let ban_id = state.next_ban_id;
            state.next_ban_id += 1;
            state.bans.push(crate::store::StoredBan {
                id: ban_id,
                // Both halves: the uid refuses a reconnect from the same
                // identity, the IP refuses a fresh identity from the same
                // address. A ban that only names the uid is trivially evaded by
                // making a new identity.
                ip: client.ip.clone(),
                uid: client.uid.clone(),
                nickname: client.nickname.clone(),
                reason,
                created_at: now,
                expires_at: if seconds > 0 { now + seconds } else { 0 },
                creator,
            });
        });

        // The banned client is told why and dropped by the session loop.
        let mut kick = new_command("notifyclientleftview");
        kick.arg("reasonid", 6);
        kick.arg("reasonmsg", "you are banned");
        kick.arg("clid", client.id);
        kick.arg("cfid", client.channel);
        kick.arg("ctid", 0);
        let packet = kick.into_packet();
        out.push(packet.clone());
        self.log.record(
            crate::log::Category::Server,
            format!("client `{}` ({}) banned", client.nickname, client.id),
        );
        // Told first, then dropped: the drop closes its broadcast channel, which
        // is what ends its session.
        self.world.send_to(client.id, &packet);
        self.world.broadcast(None, &packet);
        self.world.disconnect(client.id);
        0
    }

    /// `privilegekeyadd` / `tokenadd` — create a key that grants a group.
    fn token_add(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let group = command.number::<u64>("tokenid1").unwrap_or(0);
        let channel = command.number::<u64>("tokenid2").unwrap_or(0);
        // `tokentype`: 0 server group, 1 channel group.
        let token_type = command.number::<u32>("tokentype").unwrap_or(0);
        let description = command.text("tokendescription");

        let token = random_token();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        // A token is single-use unless the caller says otherwise; `0` means
        // unlimited, which is the recovery-key case.
        let uses = command.number::<u32>("uses").unwrap_or(1);
        self.world.with_state(|state| {
            state.tokens.push(crate::store::StoredToken {
                token: token.clone(),
                description,
                group: if token_type == 1 { 0 } else { group },
                channel_group: if token_type == 1 { group } else { 0 },
                channel,
                token_type,
                created_at: now,
                uses_left: uses,
            });
        });

        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifytokenadd")
        };
        cmd.arg("token", &token);
        out.push(cmd.into_packet());
        0
    }

    fn token_list(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
        let tokens = self.world.with_state(|state| state.tokens.clone());
        if tokens.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifytokenlist")
        };
        for (i, token) in tokens.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("token", &token.token);
            cmd.arg("token_type", token.token_type);
            // For a channel token the two ids swap roles: `token_id1` is the
            // channel group and `token_id2` the channel it applies in.
            if token.token_type == 1 {
                cmd.arg("token_id1", token.channel_group);
                cmd.arg("token_id2", 0);
            } else {
                cmd.arg("token_id1", token.group);
                cmd.arg("token_id2", token.channel_group);
            }
            cmd.arg("token_created", token.created_at);
            cmd.arg("token_description", &token.description);
            cmd.arg("token_customset", "");
        }
        out.push(cmd.into_packet());
        0
    }

    fn token_delete(&self, command: &Command) -> u32 {
        let token = command.text("token");
        let removed = self.world.with_state(|state| {
            let before = state.tokens.len();
            state.tokens.retain(|t| t.token != token);
            state.tokens.len() != before
        });
        if removed {
            0
        } else {
            ERROR_DATABASE_EMPTY_RESULT
        }
    }

    fn token_use(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let token = command.text("token");
        if token.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let uid = self
            .world
            .with_state(|state| state.clients.get(&client_id).map(|c| c.uid.clone()));
        let Some(uid) = uid else {
            return ERROR_CLIENT_INVALID_ID;
        };
        let (result, database_id) = self.world.with_state(|state| {
            let redeemed = crate::admission::redeem_token(state, &uid, &token);
            let mut database_id = None;
            if redeemed.is_ok() {
                // The live connections carry their own copy of the groups;
                // without this the client holds the new group only after a
                // reconnect. Update every connection of the same identity, not
                // just the one that redeemed the key.
                let row = state.database.get(&uid).map(|row| {
                    (
                        row.database_id,
                        row.server_groups.clone(),
                        row.channel_group,
                    )
                });
                if let Some((db_id, server_groups, channel_group)) = row {
                    database_id = Some(db_id);
                    for client in state.clients.values_mut().filter(|c| c.uid == uid) {
                        client.server_groups = server_groups.clone();
                        client.channel_group = channel_group;
                    }
                }
                state.refresh_talk_power();
            }
            (redeemed, database_id)
        });
        let Ok(token) = result else {
            return result.err().map(|r| r.0).unwrap_or(ERROR_OK);
        };
        if let Some(database_id) = database_id {
            // Groups, the permission cache and every client's user list; the
            // stock client only enables the group dialogs from the values in
            // `notifyclientneededpermissions`.
            self.announce_groups(database_id);
        }
        // `notifytokenused` is what a real server answers, and it names the
        // client the key was redeemed for.
        let mut used = new_command("notifytokenused");
        used.arg("token", &token);
        used.arg("tokencustomset", "");
        used.arg("token1", "");
        used.arg("token2", "");
        used.arg("clid", client_id);
        used.arg("cldbid", {
            self.world
                .with_state(|state| state.clients.get(&client_id).map(|c| c.database_id))
                .unwrap_or(0)
        });
        used.arg("cluid", &uid);
        out.push(used.into_packet());
        0
    }

    /// `clientkick` — remove a client from the server.
    fn client_kick(&self, invoker: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(id) = command.number::<u16>("clid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let target = self
            .world
            .with_state(|state| state.clients.get(&id).cloned());
        let Some(target) = target else {
            return ERROR_CLIENT_INVALID_ID;
        };
        // `reasonid`: 5 kicked from server, 6 banned, 4 kicked from channel.
        let reason = command.number::<u32>("reasonid").unwrap_or(5);
        let message = command.text("reasonmsg");

        // A channel kick and a server kick are different powers, and neither may
        // be used on a client whose needed power is above the invoker's. The
        // comparison is on the *values*, not on whether the permission is set: a
        // guest's kick power is 0, and 0 does not beat a needed power of 25.
        let (power, needed) = if reason == 4 {
            (
                crate::perm::known::i_client_kick_from_channel_power(),
                crate::perm::known::i_client_needed_kick_from_channel_power(),
            )
        } else {
            (
                crate::perm::known::i_client_kick_from_server_power(),
                crate::perm::known::i_client_needed_kick_from_server_power(),
            )
        };
        if !self
            .world
            .with_state(|state| state.can_act_on(invoker, id, power, needed))
        {
            // The official server names the *needed* power the comparison
            // failed on (199 server / 201 channel), not the caller's own.
            out.push(missing_permission_packet(needed, ""));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }

        let (invoker_name, invoker_uid) = self.invoker(invoker);
        let mut cmd = new_command("notifyclientleftview");
        cmd.arg("reasonid", reason);
        cmd.arg("reasonmsg", &message);
        cmd.arg("clid", target.id);
        cmd.arg("cfid", target.channel);
        cmd.arg("ctid", 0);
        cmd.arg("invokerid", invoker);
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        let packet = cmd.into_packet();
        out.push(packet.clone());

        // The target is told before it is dropped: `disconnect` closes its
        // broadcast channel, and the session ends on that. Without this packet
        // the client would see a dropped connection and no reason, which is
        // exactly what a kick must not look like.
        self.world.send_to(target.id, &packet);
        self.world.broadcast(Some(invoker), &packet);
        self.world.disconnect(target.id);
        0
    }

    /// `clientpoke` — send a poke to one client.
    fn client_poke(&self, invoker: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(id) = command.number::<u16>("clid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let message = command.text("msg");
        let (sender, exists) = self.world.with_state(|state| {
            (
                state.clients.get(&invoker).cloned(),
                state.clients.contains_key(&id),
            )
        });
        let Some(sender) = sender else {
            return ERROR_CLIENT_INVALID_ID;
        };
        if !exists {
            return ERROR_CLIENT_INVALID_ID;
        }
        // Poking a client whose needed poke power is above yours is refused, so
        // a guest cannot spam someone stronger. The pre-handler check only asked
        // "may you poke at all".
        if !self.world.with_state(|state| {
            state.can_act_on(
                invoker,
                id,
                crate::perm::known::i_client_poke_power(),
                crate::perm::known::i_client_needed_poke_power(),
            )
        }) {
            out.push(missing_permission_packet(
                crate::perm::known::i_client_poke_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }

        let mut cmd = new_command("notifyclientpoke");
        cmd.arg("invokerid", sender.id);
        cmd.arg("invokername", &sender.nickname);
        cmd.arg("invokeruid", &sender.uid);
        cmd.arg("msg", &message);
        self.world.send_to(id, &cmd.into_packet());
        let _ = out;
        0
    }

    /// `clientchatclosed` — tell a peer the sender stopped typing.
    ///
    /// The client sends this when its chat composer closes so the other side can
    /// clear the "is typing" indicator. It is a relay, not a state change: the
    /// server has nothing to store, but dropping it leaves the indicator on
    /// forever. `cluid` identifies the peer when `clid` does not.
    fn client_chat_closed(&self, invoker: u16, command: &Command) -> u32 {
        let sender = self
            .world
            .with_state(|state| state.clients.get(&invoker).cloned());
        let Some(sender) = sender else {
            return ERROR_CLIENT_INVALID_ID;
        };
        let target = command.number::<u16>("clid").or_else(|| {
            // A client may name the peer by uid instead of connection id.
            let uid = command.text("cluid");
            if uid.is_empty() {
                return None;
            }
            self.world
                .with_state(|state| state.clients.values().find(|c| c.uid == uid).map(|c| c.id))
        });
        let Some(target) = target else {
            return ERROR_CLIENT_INVALID_ID;
        };
        let exists = self
            .world
            .with_state(|state| state.clients.contains_key(&target));
        if !exists {
            return ERROR_CLIENT_INVALID_ID;
        }

        let mut cmd = new_command("notifyclientchatclosed");
        cmd.arg("clid", sender.id);
        cmd.arg("cluid", &sender.uid);
        self.world.send_to(target, &cmd.into_packet());
        0
    }

    /// `setclientchannelgroup` — move a client into another channel group.
    fn set_channel_group(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let Some(group) = command.number::<u64>("cgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let found = self.world.with_state(|state| {
            let known = state.channel_groups.iter().any(|g| g.id == group);
            if !known {
                return false;
            }
            let Some(row) = state
                .database
                .values_mut()
                .find(|c| c.database_id == database_id)
            else {
                return false;
            };
            row.channel_group = group;
            for client in state.clients.values_mut() {
                if client.database_id == database_id {
                    client.channel_group = group;
                }
            }
            state.refresh_talk_power();
            true
        });
        if !found {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        self.announce_channel_group(database_id);
        let _ = out;
        0
    }

    /// `serveredit` — change the server's name, welcome message, client limit
    /// or password.
    fn server_edit(&self, client_id: u16, command: &Command, reply: &mut Vec<OutPacket>) -> u32 {
        let name = command
            .get("virtualserver_name")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let welcome = command
            .get("virtualserver_welcomemessage")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let max_clients = command.number::<u16>("virtualserver_maxclients");
        // A stock server without `licensekey.dat` caps slots at 32 and refuses
        // a higher setting with `accounting_slot_limit_reached`; it does not
        // silently clamp, so a caller sees the same error the official one
        // sends.
        if let Some(limit) = max_clients
            && limit > UNLICENSED_SLOT_LIMIT
        {
            return ERROR_SLOT_LIMIT;
        }
        // An empty password clears it, which is a real operation: a server that
        // was locked has to be unlockable.
        let password = command
            .get("virtualserver_password")
            .map(|v| String::from_utf8_lossy(v).into_owned());

        // `sid` names a *different* virtual server to edit. Without it the
        // command edits the one the caller is connected to, which is what a
        // client sends by default.
        let target_sid = command.number::<u64>("sid");
        let target_world = match target_sid {
            None => self.world.clone(),
            Some(sid) if sid == self.server_id => self.world.clone(),
            Some(sid) => {
                let Some(registry) = &self.registry else {
                    // A single-server dispatcher knows no other server.
                    return ERROR_SERVER_INVALID_ID;
                };
                let Some(server) = registry.get(sid) else {
                    return ERROR_SERVER_INVALID_ID;
                };
                server.world.clone()
            }
        };

        // Naming an icon is only meaningful if this server stores one with that
        // id, and storing icons is `b_icon_manage`. A value of 0 clears the icon
        // and needs neither. Checked here rather than in the closure so the
        // refusal can push its packet.
        if let Some(value) = command.number::<i64>("virtualserver_icon_id")
            && value != 0
        {
            if !self.permits(client_id, crate::perm::known::b_icon_manage()) {
                reply.push(missing_permission_packet(
                    crate::perm::known::b_icon_manage(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
            if self.icon_files().size(value).is_none() {
                return ERROR_FILE_NOT_FOUND;
            }
        }
        // Start listening on the new voice port when the process installed a
        // rebind hook and the target is this server. A bind failure is reported,
        // so the caller knows the port did not take. Without a hook the value is
        // stored and reported only.
        let bound_voice = match command.number::<u16>("virtualserver_port") {
            None => Ok(None),
            Some(port) => {
                let is_this_server = target_sid.is_none() || target_sid == Some(self.server_id);
                match (is_this_server, self.voice_bind.as_ref()) {
                    (true, Some(bind)) => bind(port).map(Some).map_err(|_| ()),
                    _ => Ok(Some(port)),
                }
            }
        };
        let bound_voice = match bound_voice {
            Ok(port) => port,
            Err(()) => return ERROR_UNABLE_TO_BIND_PORT,
        };
        // 0 per channel, 1 forced off, 2 forced on. A stock server refuses
        // anything else with `invalid parameter`; checking before the state
        // update keeps the old value intact.
        if let Some(mode) = command.number::<u32>("virtualserver_codec_encryption_mode")
            && mode > 2
        {
            return ERROR_PARAMETER_INVALID;
        }

        let updated = target_world.with_state(|state| {
            if let Some(name) = name
                && !name.is_empty()
            {
                state.name = name;
            }
            if let Some(welcome) = welcome {
                state.welcome_message = welcome;
            }
            if let Some(limit) = max_clients {
                state.max_clients = u32::from(limit);
            }
            if let Some(password) = password {
                // `serveredit` from a query carries the plaintext (a voice
                // client never sets this field). Store the official salted
                // hash, exactly what a stock server writes: one SHA-1 for the
                // client's `client_server_password`, then one more with the
                // keypair, so a switch back to the stock server keeps the
                // password and a join can verify it.
                if password.is_empty() {
                    state.password.clear();
                } else {
                    let inner = crate::store::password_hash(&password);
                    state.password = crate::store::salted_password_hash(&inner, &state.keypair);
                }
                state.password_hashed = true;
            }
            // Only a property that was actually sent changes: `serveredit`
            // sets what it names and leaves the rest alone, which is why every
            // read here is an `Option`.
            // Every other property `serveredit` declares. Applying them here is
            // what makes `serverinfo` answer with what was set instead of the
            // stock value forever.
            let settings = &mut state.settings;
            if let Some(value) = Self::optional_text(command, "virtualserver_hostmessage") {
                settings.hostmessage = value;
            }
            if let Some(value) = command.number::<u32>("virtualserver_hostmessage_mode") {
                settings.hostmessage_mode = value;
            }
            if let Some(value) = Self::optional_text(command, "virtualserver_hostbanner_url") {
                settings.hostbanner_url = value;
            }
            if let Some(value) = Self::optional_text(command, "virtualserver_hostbanner_gfx_url") {
                settings.hostbanner_gfx_url = value;
            }
            if let Some(value) = command.number::<u32>("virtualserver_hostbanner_gfx_interval") {
                settings.hostbanner_gfx_interval = value;
            }
            if let Some(value) = command.number::<u32>("virtualserver_hostbanner_mode") {
                settings.hostbanner_mode = value;
            }
            if let Some(value) = Self::optional_text(command, "virtualserver_hostbutton_tooltip") {
                settings.hostbutton_tooltip = value;
            }
            if let Some(value) = Self::optional_text(command, "virtualserver_hostbutton_url") {
                settings.hostbutton_url = value;
            }
            if let Some(value) = Self::optional_text(command, "virtualserver_hostbutton_gfx_url") {
                settings.hostbutton_gfx_url = value;
            }
            if let Some(value) = command.number::<i64>("virtualserver_icon_id") {
                settings.icon_id = value;
            }
            if let Some(value) = command.number::<u32>("virtualserver_reserved_slots") {
                settings.reserved_slots = value;
            }
            if let Some(value) = Self::optional_text(command, "virtualserver_nickname") {
                settings.nickname = value;
            }
            if let Some(value) = Self::optional_text(command, "virtualserver_name_phonetic") {
                settings.name_phonetic = value;
            }
            if let Some(value) = command.number::<u64>("virtualserver_max_download_total_bandwidth")
            {
                settings.max_download_bandwidth_total = value;
            }
            if let Some(value) = command.number::<u64>("virtualserver_max_upload_total_bandwidth") {
                settings.max_upload_bandwidth_total = value;
            }
            if let Some(value) = command.number::<u64>("virtualserver_download_quota") {
                settings.download_quota = value;
            }
            if let Some(value) = command.number::<u64>("virtualserver_upload_quota") {
                settings.upload_quota = value;
            }
            if let Some(value) = command.number::<u32>("virtualserver_antiflood_points_tick_reduce")
            {
                settings.antiflood_points_tick_reduce = value;
            }
            if let Some(value) =
                command.number::<u32>("virtualserver_antiflood_points_needed_command_block")
            {
                settings.antiflood_points_to_command_block = value;
            }
            if let Some(value) =
                command.number::<u32>("virtualserver_antiflood_points_needed_ip_block")
            {
                settings.antiflood_points_to_ip_block = value;
            }
            if let Some(value) = command.number::<u32>("virtualserver_codec_encryption_mode") {
                settings.codec_encryption_mode = value;
            }
            if let Some(value) =
                command.number::<u32>("virtualserver_needed_identity_security_level")
            {
                settings.needed_identity_security_level = value;
            }
            if let Some(value) = command.number::<u64>("virtualserver_default_server_group") {
                settings.default_server_group = value;
            }
            if let Some(value) = command.number::<u64>("virtualserver_default_channel_group") {
                settings.default_channel_group = value;
            }
            if let Some(value) = command.number::<u64>("virtualserver_default_channel_admin_group")
            {
                settings.default_channel_admin_group = value;
            }
            if let Some(value) = command.number::<u32>("virtualserver_complain_autoban_count") {
                settings.complain_autoban_count = value;
            }
            if let Some(value) = command.number::<u32>("virtualserver_complain_autoban_time") {
                settings.complain_autoban_time = value;
            }
            if let Some(value) = command.number::<u32>("virtualserver_complain_remove_time") {
                settings.complain_remove_time = value;
            }
            if let Some(value) = bound_voice {
                settings.voice_port = value;
            }
            if let Some(value) = Self::optional_text(command, "virtualserver_machine_id") {
                settings.machine_id = value;
            }
            if let Some(value) = Self::optional_text(command, "virtualserver_integrations") {
                settings.integrations = value;
            }
            if let Some(value) = command.number::<u64>("virtualserver_template_id") {
                settings.template_id = value;
            }
            if let Some(value) = command.number::<u32>("virtualserver_autostart") {
                settings.autostart = value != 0;
            }
            if let Some(value) = command.number::<u64>("virtualserver_min_client_version") {
                settings.min_client_version = value;
            }
            if let Some(value) =
                command.number::<u32>("virtualserver_min_clients_in_channel_before_forced_silence")
            {
                settings.min_clients_in_channel_before_forced_silence = value;
            }
            if let Some(value) =
                command.number::<f32>("virtualserver_priority_speaker_dimm_modificator")
            {
                settings.priority_speaker_dimm_modificator = value;
            }
            if let Some(value) =
                command.number::<u32>("virtualserver_channel_temp_delete_delay_default")
            {
                settings.channel_temp_delete_delay_default = value;
            }
            if let Some(value) = command.flag("virtualserver_weblist_enabled") {
                settings.weblist_enabled = value;
            }
            if let Some(value) = command.flag("virtualserver_log_client") {
                settings.log_client = value;
            }
            if let Some(value) = command.flag("virtualserver_log_query") {
                settings.log_query = value;
            }
            if let Some(value) = command.flag("virtualserver_log_channel") {
                settings.log_channel = value;
            }
            if let Some(value) = command.flag("virtualserver_log_permissions") {
                settings.log_permissions = value;
            }
            if let Some(value) = command.flag("virtualserver_log_server") {
                settings.log_server = value;
            }
            if let Some(value) = command.flag("virtualserver_log_filetransfer") {
                settings.log_filetransfer = value;
            }
            (state.name.clone(), state.welcome_message.clone())
        });

        // The switches are read from the settings, so turning one on has to
        // reach the log as well; otherwise `logview` would keep the categories
        // that were on at startup.
        let enabled = target_world.with_state(|state| {
            let settings = &state.settings;
            crate::log::Enabled {
                server: settings.log_server,
                client: settings.log_client,
                query: settings.log_query,
                channel: settings.log_channel,
                permissions: settings.log_permissions,
                filetransfer: settings.log_filetransfer,
            }
        });
        self.log.set_enabled(enabled);

        let mut cmd = new_command("notifyserveredited");
        // A stock 3.13.9 sends the invoker and `reasonid=10`; it leaves the
        // edited values out and the client refetches. This server also fills the
        // declared value fields, so a client whose book does not refetch still
        // shows the new name and welcome message.
        let (invoker_name, invoker_uid) = self.invoker(client_id);
        cmd.arg("invokerid", if client_id == 0 { 0 } else { client_id });
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        cmd.arg("reasonid", 10);
        cmd.arg("virtualserver_name", &updated.0);
        cmd.arg("virtualserver_welcomemessage", &updated.1);
        cmd.arg(
            "virtualserver_codec_encryption_mode",
            target_world.with_state(|state| state.settings.codec_encryption_mode),
        );
        // Announce to the edited server's clients, not the caller's: a client on
        // the other server has to learn its name changed, and a client here must
        // not hear about a server it is not on.
        target_world.broadcast(None, &cmd.into_packet());

        0
    }

    /// An optional text argument: `None` when it was not sent.
    ///
    /// `Command::text` returns an empty string for an absent argument, which is
    /// wrong for a setting: an absent property must stay as it was, while a
    /// property sent as empty must clear the value.
    fn optional_text(command: &Command, name: &str) -> Option<String> {
        command
            .get(name)
            .map(|v| String::from_utf8_lossy(v).into_owned())
    }

    /// `channelmove` — reparent or reorder a channel.
    fn channel_move(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let parent = command.number::<u64>("cpid").unwrap_or(0);
        let order = command.number::<u64>("order").unwrap_or(0);

        // A stock 3.13.9 refuses a `channelmove` on the parent side: moving a
        // channel to the root needs `b_channel_modify_parent` (107), and moving
        // it under another channel needs that parent's `b_channel_create_child`
        // (88). The child right is resolved in the *target parent's* context,
        // because that is the destination the caller is filing the channel into.
        // The root has no parent channel to own the right, so 107 is resolved in
        // the caller's own context. Client 0 is the server/query and bypasses the
        // layer, as it does everywhere else.
        if client_id != 0 {
            let refused = self.world.with_state(|state| {
                if parent == 0 {
                    let permid = crate::perm::known::b_channel_modify_parent();
                    (!state.client_allows(client_id, permid)).then_some(permid)
                } else {
                    let permid = crate::perm::known::b_channel_create_child();
                    let allowed = state
                        .clients
                        .get(&client_id)
                        .map(|client| state.permission(client.database_id, parent, permid) >= 1)
                        .unwrap_or(false);
                    (!allowed).then_some(permid)
                }
            });
            if let Some(permid) = refused {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }

        let moved = self.world.with_state(|state| {
            if parent != 0 && !state.channels.contains_key(&parent) {
                return None;
            }
            let channel = state.channels.get_mut(&channel)?;
            channel.parent = parent;
            channel.order = order;
            Some((channel.id, channel.parent, channel.order))
        });
        let Some((id, parent, order)) = moved else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        // `notifychannelmoved` declares `invokername` as required: without it the
        // client's parser drops the whole notification, and the tree never
        // learns the channel moved.
        let (invoker_name, invoker_uid) = self.invoker(client_id);
        let mut cmd = new_command("notifychannelmoved");
        cmd.arg("cid", id);
        cmd.arg("cpid", parent);
        cmd.arg("order", order);
        cmd.arg("reasonid", 1);
        cmd.arg("invokerid", client_id);
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        let packet = cmd.into_packet();
        out.push(packet.clone());
        self.world
            .broadcast_event(Some(client_id), &packet, EventCategory::Channel(id));
        0
    }

    /// `clientdbedit` — change a client's database row.
    fn client_db_edit(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let description = command
            .get("client_description")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let nickname = command
            .get("client_nickname")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        // The other two fields `clientdbedit` declares. They were accepted and
        // dropped, so a shell's "icon" and "phonetic name" fields never stuck.
        let icon_id = command.number::<i64>("client_icon_id");
        let name_phonetic = Self::optional_text(command, "client_nickname_phonetic");

        // Editing the database row of a client that is online must also change
        // what that connection shows. A row that says "alice" while the live
        // client still calls itself "bob" is two sources of truth, and the
        // member list uses the live one.
        let updated = self.world.with_state(|state| {
            let row = state
                .database
                .values_mut()
                .find(|c| c.database_id == database_id)?;
            if let Some(description) = description.clone() {
                row.description = description;
            }
            if let Some(nickname) = nickname.clone()
                && !nickname.is_empty()
            {
                // An explicit rename becomes the account's new base. The
                // assigned nickname is the same value here; a later reconnect
                // that asks for it must prefer this base, not append another
                // suffix.
                row.base_nickname = nickname.clone();
                row.nickname = nickname;
            }
            if let Some(icon) = icon_id {
                row.icon_id = icon;
            }
            if let Some(phonetic) = name_phonetic.clone() {
                row.name_phonetic = phonetic;
            }
            let live = state
                .clients
                .values_mut()
                .find(|c| c.database_id == database_id);
            if let Some(client) = live {
                if let Some(description) = description {
                    client.description = description;
                }
                let mut nickname_changed = false;
                if let Some(nickname) = nickname
                    && !nickname.is_empty()
                    && client.nickname != nickname
                {
                    client.nickname = nickname;
                    nickname_changed = true;
                }
                if let Some(icon) = icon_id {
                    client.icon_id = icon;
                }
                if let Some(phonetic) = name_phonetic {
                    client.name_phonetic = phonetic;
                }
                return Some((client.clone(), nickname_changed));
            }
            None
        });
        let Some((client, nickname_changed)) = updated else {
            // The row existed but nobody is online; nothing to announce.
            let found = self.world.with_state(|state| {
                state
                    .database
                    .values()
                    .any(|c| c.database_id == database_id)
            });
            return if found {
                0
            } else {
                ERROR_DATABASE_EMPTY_RESULT
            };
        };

        let (invoker_name, invoker_uid) = self.invoker(client_id);
        let mut cmd = new_command("notifyclientupdated");
        cmd.arg("clid", client.id);
        cmd.arg("invokerid", client_id);
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        // Same duplicate trap as `clientupdate`: only a real rename carries
        // the nickname.
        if nickname_changed {
            cmd.arg("client_nickname", &client.nickname);
        }
        cmd.arg("client_description", &client.description);
        cmd.arg("client_icon_id", client.icon_id);
        cmd.arg("client_nickname_phonetic", &client.name_phonetic);
        let packet = cmd.into_packet();
        // The target is told too: a database edit renames the live connection,
        // and a client that is not told keeps drawing its old nickname until it
        // reconnects.
        self.world.send_to(client.id, &packet);
        out.push(packet.clone());
        self.world.broadcast(Some(client_id), &packet);
        0
    }

    /// `clientdbfind` — search the client database.
    fn client_db_find(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let pattern = command.text("pattern").to_lowercase();
        let rows = self.world.with_state(|state| {
            state
                .database
                .values()
                .filter(|c| {
                    c.uid != "serveradmin"
                        && (c.nickname.to_lowercase().contains(&pattern)
                            || c.uid.contains(&pattern))
                })
                .cloned()
                .collect::<Vec<_>>()
        });
        if rows.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyclientdbfind")
        };
        let traffic = self.world.with_state(|state| state.client_traffic.clone());
        let avatars = self.avatar_files();
        let myts = self.world.with_state(|state| {
            state
                .clients
                .values()
                .filter(|client| !client.myteamspeak_id.is_empty())
                .map(|client| (client.database_id, client.myteamspeak_id.clone()))
                .collect::<BTreeMap<_, _>>()
        });
        for (i, row) in rows.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            write_client_db_info_part(
                &mut cmd,
                row,
                client_id == 0,
                traffic.get(&row.database_id),
                &avatars,
                myts.get(&row.database_id)
                    .map(String::as_str)
                    .unwrap_or_default(),
            );
        }
        out.push(cmd.into_packet());
        0
    }

    /// `clientdblist` — every row of the client database.
    fn client_db_list(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let rows = self.world.with_state(|state| {
            state
                .database
                .values()
                // The query account's database row is not a regular client
                // entry; a stock `clientdblist` does not include it.
                .filter(|row| row.uid != "serveradmin")
                .cloned()
                .collect::<Vec<_>>()
        });
        if rows.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        // `clientdblist start=… duration=…` pages the list. Paging is not a
        // nicety here: a reply is delivered as UDP fragments and the client
        // stops reassembling at 40 KiB. A database that has grown past that
        // produced a reply the client could not reassemble — and that error is
        // fatal, so the connection dropped, which looked like an unrelated
        // failure several commands later. Honouring `start`/`duration` is what
        // the official server does.
        let start = command.number::<usize>("start").unwrap_or(0);
        let duration = command.number::<usize>("duration");
        let rows: Vec<_> = rows.into_iter().skip(start).collect();
        // Even an unpaged request has to fit. A row is ~200 bytes, so this is a
        // page of ~150 rows: comfortably under the limit, and the client asks
        // for the rest with `start`.
        const MAX_ROWS_PER_REPLY: usize = 150;
        let rows = rows.into_iter().take(
            duration
                .unwrap_or(MAX_ROWS_PER_REPLY)
                .min(MAX_ROWS_PER_REPLY),
        );
        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyclientdblist")
        };
        for (i, row) in rows.enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("cldbid", row.database_id);
            cmd.arg("client_unique_identifier", &row.uid);
            cmd.arg("client_nickname", &row.nickname);
            cmd.arg("client_created", row.first_connected);
            cmd.arg("client_lastconnected", row.last_connected);
            cmd.arg("client_totalconnections", row.total_connections);
            cmd.arg("client_description", &row.description);
            // Required by the declaration. The last address is not stored (a
            // client's IP is not durable state), so this is empty rather than
            // absent — an absent required field drops the whole reply.
            cmd.arg("client_lastip", "");
            cmd.arg(
                "client_login_name",
                if row.uid == "serveradmin" {
                    "serveradmin"
                } else {
                    ""
                },
            );
        }
        out.push(cmd.into_packet());
        0
    }

    /// `channelgetdescription` — answers with `notifychanneledited`.
    fn channel_description(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // Reading a description is a power, not a boolean: the channel sets a
        // floor with `i_channel_needed_description_view_power`.
        let (power, needed) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(
                        client_id,
                        crate::perm::known::i_channel_description_view_power(),
                    )
                    .unwrap_or(0),
                state
                    .channels
                    .get(&channel)
                    .and_then(|c| {
                        c.permissions
                            .get(&crate::perm::known::i_channel_needed_description_view_power())
                    })
                    .map(|g| g.value)
                    .unwrap_or(0),
            )
        });
        if power < needed {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_description_view_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let description = self
            .world
            .with_state(|state| state.channels.get(&channel).map(|c| c.description.clone()));
        let Some(description) = description else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        let mut cmd = new_command("notifychanneledited");
        cmd.arg("cid", channel);
        // `Reason::Channelupdate` (9) in the client's enum. It asserts exactly
        // this value on the reply to `channelgetdescription`; without it the
        // channel context menu aborts the whole client.
        cmd.arg("reasonid", 9);
        cmd.arg("channel_description", &description);
        out.push(cmd.into_packet());
        0
    }

    /// The channel a file command names, and its file tree.
    fn channel_files(&self, channel: u64) -> crate::files::ChannelFiles {
        crate::files::ChannelFiles::new(self.files_base(), self.server_id, channel)
    }

    fn files_base(&self) -> std::path::PathBuf {
        self.files_dir.clone()
    }

    /// `uploadicon` — accept an icon from the query, size-checked.
    ///
    /// The real server takes the icon over the ServerQuery connection and stores
    /// it by id; a client then fetches it as a file transfer from channel 0. The
    /// icon id is the file's identity, so the same bytes uploaded twice are two
    /// icons unless the caller reuses the id.
    fn icon_upload(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        if !self.permits(client_id, crate::perm::known::b_icon_manage()) {
            out.push(missing_permission_packet(
                crate::perm::known::b_icon_manage(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let bytes = match command.get("data") {
            Some(data) => data.to_vec(),
            None => return ERROR_PARAMETER_MISSING,
        };
        // `i_max_icon_filesize` is the ceiling on what may be stored. `0` means
        // no limit, which is what an unset permission resolves to.
        let max = self.world.with_state(|state| {
            state
                .effective_permission(client_id, crate::perm::known::i_max_icon_filesize())
                .unwrap_or(0)
        });
        if max > 0 && bytes.len() as i64 > i64::from(max) {
            return ERROR_FILE_SERVER_QUOTA;
        }
        let icons = self.icon_files();
        let id = icons.next_id();
        if let Err(code) = icons.write(id, &bytes) {
            return code;
        }
        self.log.record(
            crate::log::Category::FileTransfer,
            format!("icon {id} stored ({} bytes)", bytes.len()),
        );
        let mut cmd = new_command("notifyiconuploaded");
        cmd.arg("iconid", id);
        cmd.arg("size", bytes.len() as u64);
        out.push(cmd.into_packet());
        0
    }

    /// `deleteicon` — remove a stored icon.
    fn icon_delete(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        if !self.permits(client_id, crate::perm::known::b_icon_manage()) {
            out.push(missing_permission_packet(
                crate::perm::known::b_icon_manage(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(id) = command.number::<i64>("iconid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if !self.icon_files().delete(id) {
            return ERROR_FILE_NOT_FOUND;
        }
        let mut cmd = new_command("notifyicondeleted");
        cmd.arg("iconid", id);
        out.push(cmd.into_packet());
        0
    }

    /// `iconlist` — every stored icon, with its size.
    fn icon_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let icons = self.icon_files().list();
        if icons.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = nameless();
        for (i, (id, size)) in icons.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("iconid", *id);
            cmd.arg("size", *size);
        }
        out.push(cmd.into_packet());
        0
    }

    fn icon_files(&self) -> crate::files::IconFiles {
        crate::files::IconFiles::new(self.files_base(), self.server_id)
    }

    fn avatar_files(&self) -> crate::files::AvatarFiles {
        crate::files::AvatarFiles::new(self.files_base(), self.server_id)
    }

    /// The uid whose avatar a channel-0 `path` names.
    ///
    /// The official `/avatar_<encoded>` form names it directly. The older bare
    /// `/avatar` names the caller unless `targetuid` says otherwise, which is
    /// how deleting someone else's avatar was already expressed.
    fn avatar_target(
        &self,
        client_id: u16,
        command: &Command,
        path: &str,
    ) -> Result<Option<String>, u32> {
        match crate::files::avatar_path_target(path)? {
            Some(Some(uid)) => Ok(Some(uid)),
            Some(None) => {
                let caller = self.caller_uid(client_id);
                let target = command.text("targetuid");
                Ok(Some(if target.is_empty() { caller } else { target }))
            }
            None => Ok(None),
        }
    }

    /// `ftgetfilelist` — the entries of one directory.
    fn file_list(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_browse_power(),
            known::i_ft_needed_file_browse_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // `cpw` is a required argument even when the channel is open, as a
        // stock query documents.
        if command.get("cpw").is_none() {
            return ERROR_PARAMETER_NOT_FOUND;
        }
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("path");
        let files = self.channel_files(channel);

        let entries = match files.list(&path, true) {
            Ok(entries) => entries,
            Err(code) => return code,
        };
        if entries.is_empty() {
            // A stock server answers an empty directory with
            // `database_empty_result` (0x0501), not `ok`. The TeamSpeak 3 file
            // browser treats that code as "the listing is empty" and opens the
            // folder; a success reply makes it wait for rows forever.
            return ERROR_DATABASE_EMPTY_RESULT;
        }

        if client_id == 0 {
            let mut cmd = nameless();
            for (i, entry) in entries.iter().enumerate() {
                if i > 0 {
                    cmd.start_new_part();
                }
                if i == 0 {
                    cmd.arg("cid", channel);
                    cmd.arg("path", &path);
                }
                cmd.arg("name", &entry.name);
                cmd.arg("size", entry.size);
                cmd.arg("datetime", entry.datetime);
                cmd.arg("type", u32::from(entry.is_file));
            }
            out.push(cmd.into_packet());
            return 0;
        }

        // The rows travel as `notifyfilelist` events, and the desktop client
        // correlates them with the request's `return_code`: a stock 3.13.9 puts
        // it on the first row (`notifyfilelist cid=… path=…
        // return_code=1:15 name=…`). Without it a TeamSpeak 3 client receives
        // the rows but never matches them to the folder it opened.
        let return_code = command.text("return_code");
        let mut listed = new_command("notifyfilelist");
        for (i, entry) in entries.iter().enumerate() {
            if i > 0 {
                listed.start_new_part();
            }
            listed.arg("cid", channel);
            listed.arg("path", &path);
            if i == 0 && !return_code.is_empty() {
                listed.arg("return_code", &return_code);
            }
            listed.arg("name", &entry.name);
            listed.arg("size", entry.size);
            listed.arg("datetime", entry.datetime);
            listed.arg("type", u32::from(entry.is_file));
        }
        out.push(listed.into_packet());

        // The protocol ends a listing with a second message; without it the
        // client keeps waiting for more rows. It carries the request's
        // `return_code` as well.
        let mut finished = new_command("notifyfilelistfinished");
        finished.arg("cid", channel);
        finished.arg("path", &path);
        if !return_code.is_empty() {
            finished.arg("return_code", &return_code);
        }
        out.push(finished.into_packet());
        0
    }

    /// `ftgetfileinfo` — the metadata of one file.
    fn file_info(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_browse_power(),
            known::i_ft_needed_file_browse_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if command.get("cpw").is_none() {
            return ERROR_PARAMETER_NOT_FOUND;
        }
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("name");
        // An icon is fetched from channel 0 at `/icon_<id>`: it is not a
        // channel's own file, so the download is served from the icon store.
        if channel == 0 {
            if let Some(id) = path
                .strip_prefix("/icon_")
                .and_then(|rest| rest.parse::<i64>().ok())
            {
                let icons = self.icon_files();
                let Some(size) = icons.size(id) else {
                    return ERROR_FILE_NOT_FOUND;
                };
                let uid = self.caller_uid(client_id);
                let Some((key, port)) = self.transfers.open_download(
                    client_id,
                    self.server_id,
                    uid,
                    0,
                    path.clone(),
                    size,
                ) else {
                    return ERROR_FILE_INVALID_TRANSFER_ID;
                };
                let clientftfid = command.number::<u32>("clientftfid").unwrap_or(0);
                let mut cmd = new_command("notifystartdownload");
                cmd.arg("clientftfid", clientftfid);
                cmd.arg("serverftfid", 1);
                cmd.arg("ftkey", &key);
                cmd.arg("port", port);
                cmd.arg("size", size);
                cmd.arg("proto", 1);
                out.push(cmd.into_packet());
                return 0;
            }
            // An avatar is also a channel-0 file, named by the client uid
            // rather than an icon id. The official `/avatar_<encoded>` path is
            // what a client uses to look up someone else's picture.
            match self.avatar_target(client_id, command, &path) {
                Ok(Some(target)) => {
                    let Some((size, datetime)) = self.avatar_files().info(&target) else {
                        return ERROR_FILE_NOT_FOUND;
                    };
                    let mut cmd = if client_id == 0 {
                        nameless()
                    } else {
                        new_command("notifyfileinfo")
                    };
                    cmd.arg("cid", 0);
                    if client_id != 0 {
                        cmd.arg("path", &path);
                    }
                    cmd.arg("name", path.trim_start_matches('/'));
                    cmd.arg("size", size);
                    cmd.arg("datetime", datetime);
                    out.push(cmd.into_packet());
                    return 0;
                }
                Ok(None) => {}
                Err(code) => return code,
            }
        }
        let files = self.channel_files(channel);
        let entry = match files.info(&path) {
            Ok(entry) => entry,
            Err(code) => return code,
        };

        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyfileinfo")
        };
        cmd.arg("cid", channel);
        if client_id != 0 {
            cmd.arg("path", &entry.path);
        }
        cmd.arg("name", &entry.name);
        cmd.arg("size", entry.size);
        cmd.arg("datetime", entry.datetime);
        out.push(cmd.into_packet());
        0
    }

    fn file_create_dir(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_directory_create_power(),
            known::i_ft_needed_directory_create_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("dirname");
        match self.channel_files(channel).create_dir(&path) {
            Ok(()) => 0,
            Err(code) => code,
        }
    }

    fn file_delete(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_delete_power(),
            known::i_ft_needed_file_delete_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("name");
        // An avatar is deleted at channel 0 as `/avatar` (older clients) or as
        // the official `/avatar_<encoded>`, which names the target directly.
        // Deleting *your own* avatar is part of editing yourself; deleting
        // *someone else's* needs `b_client_avatar_delete_other`, which a stock
        // Guest does not hold. `targetuid` still names a target for the bare
        // form.
        if channel == 0 {
            let target = match self.avatar_target(client_id, command, &path) {
                Ok(Some(target)) => target,
                Ok(None) => String::new(),
                Err(code) => return code,
            };
            if !target.is_empty() {
                let caller = self.caller_uid(client_id);
                if target != caller
                    && !self.world.with_state(|state| {
                        state.client_allows(
                            client_id,
                            crate::perm::known::b_client_avatar_delete_other(),
                        )
                    })
                {
                    out.push(missing_permission_packet(
                        crate::perm::known::b_client_avatar_delete_other(),
                        "",
                    ));
                    return ERROR_INSUFFICIENT_PERMISSIONS;
                }
                return if self.avatar_files().remove(&target) {
                    0
                } else {
                    ERROR_FILE_NOT_FOUND
                };
            }
        }
        match self.channel_files(channel).delete(&path) {
            Ok(()) => 0,
            Err(code) => code,
        }
    }

    fn file_rename(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_rename_power(),
            known::i_ft_needed_file_rename_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let from = command.text("oldname");
        let to = command.text("newname");
        match self.channel_files(channel).rename(&from, &to) {
            Ok(()) => 0,
            Err(code) => code,
        }
    }

    /// `ftlist` — the transfers the server has announced but not yet served.
    fn filetransfer_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let transfers = self.transfers.list();
        // No transfers means no list; a stock query answers `database empty
        // result set` rather than a bare `ok`.
        if transfers.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = new_command("notifyfiletransferlist");
        for (i, transfer) in transfers.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("clid", transfer.client_id);
            cmd.arg("path", &transfer.path);
            cmd.arg("name", &transfer.path);
            cmd.arg("size", transfer.size);
            cmd.arg("sizedone", 0);
            cmd.arg("clientftfid", 0);
            cmd.arg("serverftfid", 1);
            cmd.arg("sender", 0);
            // `status@ft`: 0 upload, 1 download.
            cmd.arg("status", u32::from(!transfer.upload));
            cmd.arg("current_speed", "0.0000");
            cmd.arg("average_speed", "0.0000");
            cmd.arg("runtime", 0);
        }
        out.push(cmd.into_packet());
        0
    }

    /// `ftinitupload` — open a TCP upload slot and hand the client its key.
    fn file_init_upload(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_upload_power(),
            known::i_ft_needed_file_upload_power(),
            // Upload compares the values only: a stock 3.13.9 allows a Guest
            // whose power is 0 against a needed power of 0. The other verbs
            // keep the presence rule.
            false,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("name");
        let size = command.number::<u64>("size").unwrap_or(0);
        let overwrite = command.flag("overwrite").unwrap_or(false);

        // An avatar is uploaded to channel 0 at `/avatar` (older clients) or at
        // the official `/avatar_<encoded>` path, capped by
        // `i_client_max_avatar_filesize`. A stock server grants 200000 bytes; 0
        // means no avatar at all. Checked before a key is issued, like the
        // quotas below.
        if channel == 0 {
            let target = match self.avatar_target(client_id, command, &path) {
                Ok(Some(target)) => target,
                Ok(None) => String::new(),
                Err(code) => return code,
            };
            if !target.is_empty() {
                let caller = self.caller_uid(client_id);
                // The official path names the uploader's own avatar. Refusing a
                // other uid stops an upload from overwriting another client's
                // picture; deleting someone else's is a separate permission.
                if target != caller {
                    return ERROR_FILE_INVALID_NAME;
                }
                let max = self.world.with_state(|state| {
                    state
                        .effective_permission(
                            client_id,
                            crate::perm::known::i_client_max_avatar_filesize(),
                        )
                        .unwrap_or(0)
                });
                if max <= 0 || size > max as u64 {
                    out.push(missing_permission_packet(
                        crate::perm::known::i_client_max_avatar_filesize(),
                        "",
                    ));
                    return ERROR_INSUFFICIENT_PERMISSIONS;
                }
                let Some((key, port)) = self.transfers.open_upload(
                    client_id,
                    self.server_id,
                    target,
                    0,
                    path.clone(),
                    size,
                ) else {
                    return ERROR_FILE_INVALID_TRANSFER_ID;
                };
                let clientftfid = command.number::<u32>("clientftfid").unwrap_or(0);
                let mut cmd = new_command("notifystartupload");
                cmd.arg("clientftfid", clientftfid);
                cmd.arg("serverftfid", 1);
                cmd.arg("ftkey", &key);
                cmd.arg("port", port);
                cmd.arg("seekpos", 0);
                out.push(cmd.into_packet());
                return 0;
            }
        }
        let files = self.channel_files(channel);
        if !overwrite && files.size(&path).is_some() {
            return ERROR_FILE_ALREADY_EXISTS;
        }
        // The server-wide upload quota, when one is set. `0` means unlimited,
        // which is what a stock server reports; a quota the operator set is a
        // limit, not a display field.
        let (quota, used) = self
            .world
            .with_state(|state| (state.settings.upload_quota, state.bytes_uploaded));
        if quota > 0 && used.saturating_add(size) > quota {
            return ERROR_FILE_SERVER_QUOTA;
        }
        // The per-client quota, in megabytes. `-1` (the stock value) means
        // unlimited; 0 means no uploads at all. A client over it is refused
        // before a key is issued, like the server-wide quota above.
        let per_client_mb = self.world.with_state(|state| {
            state
                .effective_permission(
                    client_id,
                    crate::perm::known::i_ft_quota_mb_upload_per_client(),
                )
                .unwrap_or(-1)
        });
        if per_client_mb >= 0 {
            let limit = per_client_mb as u64 * 1024 * 1024;
            let uploaded = self.transfers.client_uploaded(client_id);
            if uploaded.saturating_add(size) > limit {
                return ERROR_FILE_SERVER_QUOTA;
            }
        }
        // Validate the path before handing out a key: a refused path must not
        // produce a live transfer that fails later on the TCP side.
        if let Err(code) = files.resolve(&path) {
            return code;
        }

        let uid = self.caller_uid(client_id);
        let Some((key, port)) =
            self.transfers
                .open_upload(client_id, self.server_id, uid, channel, path.clone(), size)
        else {
            return ERROR_FILE_INVALID_TRANSFER_ID;
        };
        self.log.record(
            crate::log::Category::FileTransfer,
            format!("upload of `{path}` ({size} bytes) started in channel {channel}"),
        );
        let clientftfid = command.number::<u32>("clientftfid").unwrap_or(0);

        let mut cmd = new_command("notifystartupload");
        cmd.arg("clientftfid", clientftfid);
        cmd.arg("serverftfid", 1);
        cmd.arg("ftkey", &key);
        cmd.arg("port", port);
        cmd.arg("seekpos", 0);
        cmd.arg("proto", 1);
        out.push(cmd.into_packet());
        0
    }

    /// `ftinitdownload` — open a TCP download slot.
    fn file_init_download(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_download_power(),
            known::i_ft_needed_file_download_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("name");
        // A channel-0 avatar is keyed by the target uid, which the official
        // `/avatar_<encoded>` path names. That uid goes into the transfer slot
        // so the TCP half reads the right file, not the caller's own.
        if channel == 0 {
            match self.avatar_target(client_id, command, &path) {
                Ok(Some(target)) => {
                    let Some(size) = self.avatar_files().size(&target) else {
                        return ERROR_FILE_NOT_FOUND;
                    };
                    let Some((key, port)) = self.transfers.open_download(
                        client_id,
                        self.server_id,
                        target,
                        0,
                        path.clone(),
                        size,
                    ) else {
                        return ERROR_FILE_INVALID_TRANSFER_ID;
                    };
                    self.log.record(
                        crate::log::Category::FileTransfer,
                        format!("download of `{path}` ({size} bytes) started in channel 0"),
                    );
                    let clientftfid = command.number::<u32>("clientftfid").unwrap_or(0);
                    let mut cmd = new_command("notifystartdownload");
                    cmd.arg("clientftfid", clientftfid);
                    cmd.arg("serverftfid", 1);
                    cmd.arg("ftkey", &key);
                    cmd.arg("port", port);
                    cmd.arg("size", size);
                    cmd.arg("proto", 1);
                    out.push(cmd.into_packet());
                    return 0;
                }
                Ok(None) => {}
                Err(code) => return code,
            }
        }
        let files = self.channel_files(channel);
        let Some(size) = files.size(&path) else {
            return ERROR_FILE_NOT_FOUND;
        };
        // The download half of the quota, checked the same way the upload half
        // is: `0` means unlimited, and a quota the operator set refuses the
        // transfer instead of being reported and ignored.
        let (quota, used) = self
            .world
            .with_state(|state| (state.settings.download_quota, state.bytes_downloaded));
        if quota > 0 && used.saturating_add(size) > quota {
            return ERROR_FILE_SERVER_QUOTA;
        }
        // The per-client download quota, in megabytes; `-1` is unlimited.
        let per_client_mb = self.world.with_state(|state| {
            state
                .effective_permission(
                    client_id,
                    crate::perm::known::i_ft_quota_mb_download_per_client(),
                )
                .unwrap_or(-1)
        });
        if per_client_mb >= 0 {
            let limit = per_client_mb as u64 * 1024 * 1024;
            let downloaded = self.transfers.client_downloaded(client_id);
            if downloaded.saturating_add(size) > limit {
                return ERROR_FILE_SERVER_QUOTA;
            }
        }

        let uid = self.caller_uid(client_id);
        let Some((key, port)) = self.transfers.open_download(
            client_id,
            self.server_id,
            uid,
            channel,
            path.clone(),
            size,
        ) else {
            return ERROR_FILE_INVALID_TRANSFER_ID;
        };
        self.log.record(
            crate::log::Category::FileTransfer,
            format!("download of `{path}` ({size} bytes) started in channel {channel}"),
        );
        let clientftfid = command.number::<u32>("clientftfid").unwrap_or(0);

        let mut cmd = new_command("notifystartdownload");
        cmd.arg("clientftfid", clientftfid);
        cmd.arg("serverftfid", 1);
        cmd.arg("ftkey", &key);
        cmd.arg("port", port);
        cmd.arg("size", size);
        cmd.arg("proto", 1);
        out.push(cmd.into_packet());
        0
    }

    /// `ftstop` — cancel a transfer that has a key but has not started.
    ///
    /// A client asks for a key, changes its mind, and wants the slot released
    /// rather than left to time out. The key is the only handle: a transfer that
    /// has already connected is owned by the TCP task and is not in the table.
    fn file_stop(&self, command: &Command) -> u32 {
        let Some(key) = command.get("ftkey") else {
            return ERROR_PARAMETER_MISSING;
        };
        let key = String::from_utf8_lossy(key).into_owned();
        if !self.transfers.cancel(&key) {
            return ERROR_FILE_INVALID_TRANSFER_ID;
        }
        self.log.record(
            crate::log::Category::FileTransfer,
            "a pending file transfer was cancelled".to_string(),
        );
        0
    }

    /// `servergroupadd` — create a server group.
    fn server_group_add(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let name = command.text("name");
        if name.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        // `type` 0 template, 1 regular, 2 query; a missing type is regular.
        let kind = command.number::<u32>("type").unwrap_or(1);
        // A template or query group is an *instance* object, not a regular
        // server group: creating one needs the instance-level permission, which
        // is what `b_serverinstance_modify_templates` and
        // `b_serverinstance_modify_querygroup` gate. A regular group only needs
        // `b_virtualserver_servergroup_create` (checked before the handler).
        if kind == 0
            && !self.permits(
                client_id,
                crate::perm::known::b_serverinstance_modify_templates(),
            )
        {
            out.push(missing_permission_packet(
                crate::perm::known::b_serverinstance_modify_templates(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        if kind == 2
            && !self.permits(
                client_id,
                crate::perm::known::b_serverinstance_modify_querygroup(),
            )
        {
            out.push(missing_permission_packet(
                crate::perm::known::b_serverinstance_modify_querygroup(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let id = self.world.with_state(|state| {
            let id = state.server_groups.iter().map(|g| g.id).max().unwrap_or(0) + 1;
            let mut permissions = BTreeMap::new();
            // A group created this way is permanent (`savedb=1`), which is what
            // a real 3.13.9 reports for a freshly `servergroupadd`-ed group.
            permissions.insert(
                crate::perm::known::b_group_is_permanent(),
                crate::perm::Grant::allow(1),
            );
            state.server_groups.push(Group {
                id,
                name,
                kind,
                icon_id: 0,
                permissions,
            });
            id
        });
        if client_id == 0 {
            // A stock query answers with the new id only.
            let mut cmd = nameless();
            cmd.arg("sgid", id);
            out.push(cmd.into_packet());
        } else {
            // A client's book consumes the whole list and emits "created" from
            // the diff; a one-row reply leaves it thinking nothing was added.
            self.announce_server_group_list(client_id, out);
        }
        0
    }

    fn server_group_del(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(id) = command.number::<u64>("sgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let (guest, admin) = self
            .world
            .with_state(|state| (state.guest_group(), state.admin_group()));
        if id == guest || id == admin {
            return ERROR_GROUP_IS_DEFAULT;
        }
        // Without `force`, a group someone is still in is refused: deleting it
        // would silently strip their permissions. The client asks the operator
        // to confirm, then retries with `force`.
        let force = command.flag("force").unwrap_or(false);
        let members = self.world.with_state(|state| {
            state
                .database
                .values()
                .filter(|row| row.server_groups.contains(&id))
                .count()
        });
        if members > 0 && !force {
            return ERROR_GROUP_NOT_EMPTY;
        }
        let found = self.world.with_state(|state| {
            let before = state.server_groups.len();
            state.server_groups.retain(|g| g.id != id);
            if state.server_groups.len() == before {
                return false;
            }
            for row in state.database.values_mut() {
                row.server_groups.retain(|g| *g != id);
            }
            // Live connections carry their own copy too.
            for client in state.clients.values_mut() {
                client.server_groups.retain(|g| *g != id);
            }
            state.refresh_talk_power();
            true
        });
        if !found {
            // A group that does not exist is an invalid id, not an empty
            // result: "empty" means "there are none", which is a different
            // answer and the wrong one for a delete of one specific group.
            return ERROR_INVALID_GROUP_ID;
        }
        if client_id != 0 {
            // The updated list, so the book drops the group and emits the removal.
            self.announce_server_group_list(client_id, out);
        }
        0
    }

    fn server_group_rename(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(id) = command.number::<u64>("sgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let name = command.text("name");
        let found = self.world.with_state(|state| {
            let Some(group) = state.server_groups.iter_mut().find(|g| g.id == id) else {
                return false;
            };
            group.name = name;
            true
        });
        if !found {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        if client_id != 0 {
            self.announce_server_group_list(client_id, out);
        }
        0
    }

    fn server_group_copy(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(source) = command.number::<u64>("ssgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let name = command.text("name");
        // `type` says what kind of group to create: 0 regular, 1 query, 2
        // template. Without it the copy kept the source's kind, so copying a
        // regular group as a query group produced a regular one and the query
        // group never appeared where the caller expected it.
        let kind = command.number::<u32>("type");
        // A non-zero `tsgid` overwrites that group instead of creating a new
        // one. Ignoring it made "copy onto an existing group" append a duplicate.
        let target = command.number::<u64>("tsgid").filter(|id| *id != 0);
        let id = self.world.with_state(|state| {
            let original = state.server_groups.iter().find(|g| g.id == source)?.clone();
            if let Some(target) = target {
                let group = state.server_groups.iter_mut().find(|g| g.id == target)?;
                if !name.is_empty() {
                    group.name = name;
                }
                group.permissions = original.permissions;
                return Some(target);
            }
            let id = state.server_groups.iter().map(|g| g.id).max().unwrap_or(0) + 1;
            state.server_groups.push(Group {
                id,
                name: if name.is_empty() { original.name } else { name },
                kind: kind.unwrap_or(original.kind),
                icon_id: original.icon_id,
                permissions: original.permissions,
            });
            Some(id)
        });
        let Some(id) = id else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        if client_id == 0 {
            let mut cmd = nameless();
            cmd.arg("sgid", id);
            out.push(cmd.into_packet());
        } else {
            self.announce_server_group_list(client_id, out);
        }
        0
    }

    fn server_group_add_client(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(group) = command.number::<u64>("sgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if let Some(code) = self.membership_refusal(client_id, group, database_id, true, out) {
            return code;
        }
        let outcome = self.world.with_state(|state| {
            // A group id that names nothing would add a client to a group that
            // does not exist: the row then carries a dangling id, and the
            // permission resolver silently ignores it. Refuse it instead.
            if !state.server_groups.iter().any(|g| g.id == group) {
                return Err(ERROR_INVALID_GROUP_ID);
            }
            let Some(row) = state
                .database
                .values_mut()
                .find(|c| c.database_id == database_id)
            else {
                return Err(ERROR_DATABASE_EMPTY_RESULT);
            };
            if !row.server_groups.contains(&group) {
                row.server_groups.push(group);
            }
            for client in state.clients.values_mut() {
                if client.database_id == database_id && !client.server_groups.contains(&group) {
                    client.server_groups.push(group);
                }
            }
            Ok(())
        });
        match outcome {
            Ok(()) => {
                // A connected client's book was built from the join-time
                // `clientlist`; tell it its groups changed or it keeps showing
                // the old list while the server already grants the new one.
                self.announce_groups(database_id);
                0
            }
            Err(code) => code,
        }
    }

    fn server_group_del_client(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(group) = command.number::<u64>("sgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if let Some(code) = self.membership_refusal(client_id, group, database_id, false, out) {
            return code;
        }
        self.world.with_state(|state| {
            if let Some(row) = state
                .database
                .values_mut()
                .find(|c| c.database_id == database_id)
            {
                row.server_groups.retain(|g| *g != group);
            }
            for client in state.clients.values_mut() {
                if client.database_id == database_id {
                    client.server_groups.retain(|g| *g != group);
                }
            }
        });
        self.announce_groups(database_id);
        0
    }

    fn server_group_client_list(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(group) = command.number::<u64>("sgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let rows = self.world.with_state(|state| {
            state
                .database
                .values()
                .filter(|c| c.server_groups.contains(&group))
                .cloned()
                .collect::<Vec<_>>()
        });
        if rows.is_empty() {
            // A stock server ignores an empty member list for a voice client;
            // only ServerQuery answers `database_empty_result` (0x0501). The
            // desktop client shows that error as a message dialog instead of an
            // empty group, which made right-clicking an empty group fail.
            return if client_id == 0 {
                ERROR_DATABASE_EMPTY_RESULT
            } else {
                0
            };
        }
        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyservergroupclientlist")
        };
        for (i, row) in rows.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("sgid", group);
            cmd.arg("cldbid", row.database_id);
            cmd.arg("client_nickname", &row.nickname);
            cmd.arg("client_unique_identifier", &row.uid);
        }
        out.push(cmd.into_packet());
        0
    }

    fn server_groups_by_client(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let groups = self.world.with_state(|state| {
            let row = state
                .database
                .values()
                .find(|c| c.database_id == database_id)?;
            Some(
                row.server_groups
                    .iter()
                    .filter_map(|id| state.server_groups.iter().find(|g| g.id == *id))
                    .map(|g| (g.id, g.name.clone()))
                    .collect::<Vec<_>>(),
            )
        });
        let Some(groups) = groups else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyservergroupsbyclientid")
        };
        for (i, (id, name)) in groups.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("name", name);
            cmd.arg("sgid", id);
            cmd.arg("cldbid", database_id);
        }
        out.push(cmd.into_packet());
        0
    }

    fn channel_group_add(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let name = command.text("name");
        if name.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        // `type` 0 regular, 1 query, 2 template; a missing type is regular.
        let kind = command.number::<u32>("type").unwrap_or(1);
        let id = self.world.with_state(|state| {
            let id = state.channel_groups.iter().map(|g| g.id).max().unwrap_or(0) + 1;
            state.channel_groups.push(Group {
                id,
                name,
                kind,
                icon_id: 0,
                permissions: BTreeMap::new(),
            });
            id
        });
        if client_id == 0 {
            let mut cmd = nameless();
            cmd.arg("cgid", id);
            out.push(cmd.into_packet());
        } else {
            // The same shape as `servergroupadd`: the full list, which is what
            // the client's book consumes.
            self.announce_channel_group_list(client_id, out);
        }
        0
    }

    fn channel_group_del(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(id) = command.number::<u64>("cgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let guest = self.world.with_state(|state| state.guest_channel_group());
        if id == guest {
            return ERROR_GROUP_IS_DEFAULT;
        }
        let force = command.flag("force").unwrap_or(false);
        let members = self.world.with_state(|state| {
            state
                .database
                .values()
                .filter(|row| row.channel_group == id)
                .count()
        });
        if members > 0 && !force {
            return ERROR_GROUP_NOT_EMPTY;
        }
        let found = self.world.with_state(|state| {
            let guest = state.guest_channel_group();
            let before = state.channel_groups.len();
            state.channel_groups.retain(|g| g.id != id);
            if state.channel_groups.len() == before {
                return false;
            }
            for row in state.database.values_mut() {
                if row.channel_group == id {
                    row.channel_group = guest;
                }
            }
            // Live connections carry their own copy; leaving them on a deleted
            // group id resolves to no permissions at all.
            for client in state.clients.values_mut() {
                if client.channel_group == id {
                    client.channel_group = guest;
                }
            }
            state.refresh_talk_power();
            true
        });
        if !found {
            return ERROR_INVALID_GROUP_ID;
        }
        if client_id != 0 {
            self.announce_channel_group_list(client_id, out);
        }
        0
    }

    fn channel_group_rename(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(id) = command.number::<u64>("cgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let name = command.text("name");
        let found = self.world.with_state(|state| {
            let Some(group) = state.channel_groups.iter_mut().find(|g| g.id == id) else {
                return false;
            };
            group.name = name;
            true
        });
        if !found {
            return ERROR_INVALID_GROUP_ID;
        }
        if client_id != 0 {
            self.announce_channel_group_list(client_id, out);
        }
        0
    }

    fn channel_group_copy(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(source) = command.number::<u64>("scgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let name = command.text("name");
        // `type` on a channel group is 0 regular or 2 template; the same
        // reasoning as `servergroupcopy`.
        let kind = command.number::<u32>("type");
        // `tcgid` is the channel-group equivalent of `tsgid`: overwrite it
        // rather than create a copy.
        let target = command.number::<u64>("tcgid").filter(|id| *id != 0);
        let id = self.world.with_state(|state| {
            let original = state
                .channel_groups
                .iter()
                .find(|g| g.id == source)?
                .clone();
            if let Some(target) = target {
                let group = state.channel_groups.iter_mut().find(|g| g.id == target)?;
                if !name.is_empty() {
                    group.name = name;
                }
                group.permissions = original.permissions;
                return Some(target);
            }
            let id = state.channel_groups.iter().map(|g| g.id).max().unwrap_or(0) + 1;
            state.channel_groups.push(Group {
                id,
                name: if name.is_empty() { original.name } else { name },
                kind: kind.unwrap_or(original.kind),
                icon_id: original.icon_id,
                permissions: original.permissions,
            });
            Some(id)
        });
        let Some(id) = id else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        if client_id == 0 {
            let mut cmd = nameless();
            cmd.arg("cgid", id);
            out.push(cmd.into_packet());
        } else {
            self.announce_channel_group_list(client_id, out);
        }
        0
    }

    fn channel_group_client_list(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let channel = command.number::<u64>("cid");
        let group = command.number::<u64>("cgid");
        let database_id = command.number::<i64>("cldbid");
        let rows = self.world.with_state(|state| {
            state
                .database
                .values()
                .filter(|row| {
                    // The query account's channel group is not a voice
                    // membership; a stock `channelgroupclientlist` does not
                    // list it.
                    row.uid != "serveradmin"
                        && group.is_none_or(|g| row.channel_group == g)
                        && database_id.is_none_or(|id| row.database_id == id)
                })
                .map(|row| (row.database_id, row.channel_group))
                .collect::<Vec<_>>()
        });
        if rows.is_empty() {
            // Same split as the server-group list: an empty channel-group list
            // is an empty dialog for a voice client, not an error it shows.
            return if client_id == 0 {
                ERROR_DATABASE_EMPTY_RESULT
            } else {
                0
            };
        }
        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifychannelgroupclientlist")
        };
        for (i, (id, group)) in rows.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("cid", channel.unwrap_or(0));
            cmd.arg("cldbid", id);
            cmd.arg("cgid", group);
        }
        out.push(cmd.into_packet());
        0
    }

    /// `custominfo` / `customsearch` / `customset` / `customdelete`.
    ///
    /// Custom fields are arbitrary `ident`/`value` pairs per database row;
    /// `description` is the one the client UI always uses.
    fn custom_info(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let ident = command
            .get("ident")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let (query_account, description, fields) = self.world.with_state(|state| {
            let row = state
                .database
                .values()
                .find(|c| c.database_id == database_id);
            (
                row.is_some_and(|row| row.uid == "serveradmin"),
                row.map(|row| row.description.clone()).unwrap_or_default(),
                state
                    .custom_fields
                    .get(&database_id)
                    .cloned()
                    .unwrap_or_default(),
            )
        });
        if query_account {
            return ERROR_CLIENT_INVALID_ID;
        }
        if !self.world.with_state(|state| {
            state
                .database
                .values()
                .any(|row| row.database_id == database_id)
        }) {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut rows = Vec::new();
        if ident.as_deref().is_none_or(|ident| ident == "description") && !description.is_empty() {
            rows.push(("description".to_string(), description));
        }
        for (name, value) in fields {
            if ident.as_deref().is_none_or(|ident| ident == name) {
                rows.push((name, value));
            }
        }
        if rows.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = nameless();
        for (i, (ident, value)) in rows.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("cldbid", database_id);
            cmd.arg("ident", ident);
            cmd.arg("value", value);
        }
        out.push(cmd.into_packet());
        0
    }

    fn custom_search(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let pattern = command.text("pattern").to_lowercase();
        let wanted = command
            .get("ident")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let rows = self.world.with_state(|state| {
            let mut rows = Vec::new();
            for row in state.database.values() {
                if row.uid == "serveradmin" {
                    continue;
                }
                if wanted.as_deref().is_none_or(|ident| ident == "description")
                    && row.description.to_lowercase().contains(&pattern)
                {
                    rows.push((
                        row.database_id,
                        "description".to_string(),
                        row.description.clone(),
                    ));
                }
                if let Some(fields) = state.custom_fields.get(&row.database_id) {
                    for (ident, value) in fields {
                        if wanted.as_deref().is_none_or(|wanted| wanted == ident)
                            && value.to_lowercase().contains(&pattern)
                        {
                            rows.push((row.database_id, ident.clone(), value.clone()));
                        }
                    }
                }
            }
            rows
        });
        if rows.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = nameless();
        for (i, (database_id, ident, value)) in rows.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("cldbid", database_id);
            cmd.arg("ident", ident);
            cmd.arg("value", value);
        }
        out.push(cmd.into_packet());
        0
    }

    fn custom_set(&self, command: &Command) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let Some(ident) = command
            .get("ident")
            .map(|v| String::from_utf8_lossy(v).into_owned())
        else {
            return ERROR_PARAMETER_MISSING;
        };
        let value = command.text("value");
        let found = self.world.with_state(|state| {
            let Some(row) = state
                .database
                .values()
                .find(|c| c.database_id == database_id)
            else {
                return false;
            };
            row.uid != "serveradmin"
        });
        if !found {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        self.world.with_state(|state| {
            if ident == "description" {
                if let Some(row) = state
                    .database
                    .values_mut()
                    .find(|c| c.database_id == database_id)
                {
                    row.description = value.clone();
                }
            } else {
                state
                    .custom_fields
                    .entry(database_id)
                    .or_default()
                    .insert(ident.clone(), value.clone());
            }
        });
        0
    }

    fn custom_delete(&self, command: &Command) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let ident = command
            .get("ident")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        self.world.with_state(|state| {
            if ident.as_deref().is_none_or(|ident| ident == "description")
                && let Some(row) = state
                    .database
                    .values_mut()
                    .find(|c| c.database_id == database_id)
            {
                row.description.clear();
            }
            if let Some(ident) = ident {
                if ident != "description"
                    && let Some(fields) = state.custom_fields.get_mut(&database_id)
                {
                    fields.remove(&ident);
                }
            } else if let Some(fields) = state.custom_fields.get_mut(&database_id) {
                fields.clear();
            }
        });
        0
    }

    /// `version` — the server version, a nameless reply.
    fn version(&self, out: &mut Vec<OutPacket>) -> u32 {
        // The query `version` verb reports the same identity the client sees,
        // split into the name and build fields this verb declares.
        let mut cmd = nameless();
        cmd.arg("version", crate::server_version_name());
        cmd.arg("build", crate::server_build());
        cmd.arg("platform", platform_name());
        out.push(cmd.into_packet());
        0
    }

    /// `hostinfo` — the instance's uptime and totals.
    fn host_info(&self, out: &mut Vec<OutPacket>) -> u32 {
        let (servers, clients, channels) = self.world.with_state(|state| {
            (
                1u32,
                // The host totals count voice clients only; query clients have
                // their own `virtualserver_queryclientsonline` counter.
                state
                    .clients
                    .values()
                    .filter(|client| client.client_type == 0)
                    .count() as u32,
                state.channels.len() as u32,
            )
        });
        let mut cmd = nameless();
        cmd.arg(
            "instance_uptime",
            (time::OffsetDateTime::now_utc().unix_timestamp() - instance_started_at()).max(0),
        );
        cmd.arg(
            "host_timestamp_utc",
            time::OffsetDateTime::now_utc().unix_timestamp(),
        );
        cmd.arg("virtualservers_running_total", servers);
        cmd.arg("virtualservers_total_maxclients", self.config.max_clients);
        cmd.arg("virtualservers_total_clients_online", clients);
        cmd.arg("virtualservers_total_channels_online", channels);
        // `hostinfo` carries the 12 aggregate connection columns, not the
        // per-class breakdown `serverinfo` uses.
        for field in [
            "connection_filetransfer_bandwidth_sent",
            "connection_filetransfer_bandwidth_received",
            "connection_filetransfer_bytes_sent_total",
            "connection_filetransfer_bytes_received_total",
            "connection_packets_sent_total",
            "connection_bytes_sent_total",
            "connection_packets_received_total",
            "connection_bytes_received_total",
            "connection_bandwidth_sent_last_second_total",
            "connection_bandwidth_sent_last_minute_total",
            "connection_bandwidth_received_last_second_total",
            "connection_bandwidth_received_last_minute_total",
        ] {
            cmd.arg(field, 0);
        }
        out.push(cmd.into_packet());
        0
    }

    /// `instanceinfo` — the instance settings.
    fn instance_info(&self, out: &mut Vec<OutPacket>) -> u32 {
        let mut cmd = nameless();
        cmd.arg("serverinstance_database_version", 34);
        cmd.arg("serverinstance_filetransfer_port", self.transfers.port());
        cmd.arg("serverinstance_max_download_total_bandwidth", u64::MAX);
        cmd.arg("serverinstance_max_upload_total_bandwidth", u64::MAX);
        cmd.arg("serverinstance_guest_serverquery_group", 1);
        cmd.arg(
            "serverinstance_serverquery_flood_commands",
            self.config.query_flood_commands,
        );
        cmd.arg(
            "serverinstance_serverquery_flood_time",
            self.config.query_flood_time,
        );
        cmd.arg(
            "serverinstance_serverquery_ban_time",
            self.config.query_flood_ban_time,
        );
        // The template ids a stock 3.13.9 reports: server admin/normal 3/5,
        // channel admin/guest 1/4. The regular groups are separate.
        cmd.arg("serverinstance_template_serveradmin_group", 3);
        cmd.arg("serverinstance_template_serverdefault_group", 5);
        cmd.arg("serverinstance_template_channeladmin_group", 1);
        cmd.arg("serverinstance_template_channeldefault_group", 4);
        cmd.arg("serverinstance_permissions_version", 24);
        cmd.arg("serverinstance_pending_connections_per_ip", 0);
        // ServerQuery-only; a stock 3.13.9 writes it last, after the fields
        // every client declares.
        cmd.arg(
            "serverinstance_serverquery_max_connections_per_ip",
            self.config.query_max_connections_per_ip,
        );
        out.push(cmd.into_packet());
        0
    }

    /// `bindinglist` — the addresses this server listens on.
    ///
    /// The reply is a nameless list of `ip=` rows, one per binding. A real
    /// server answers with every interface it bound; this one binds one UDP
    /// socket, so it reports the wildcard it was configured with, which is what
    /// a client's "server is reachable at" view reads.
    fn binding_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let mut cmd = nameless();
        cmd.arg("ip", "0.0.0.0");
        cmd.start_new_part();
        cmd.arg("ip", "::");
        out.push(cmd.into_packet());
        0
    }

    fn server_id_by_port(&self, out: &mut Vec<OutPacket>) -> u32 {
        let mut cmd = nameless();
        cmd.arg("server_id", self.server_id);
        out.push(cmd.into_packet());
        0
    }

    /// `permissionlist` — the permission table the stock client builds from.
    ///
    /// The client-facing shape is not the ServerQuery table: a stock 3.13.9
    /// sends one `group_id_end` part per category, then the 248 regular
    /// permissions as `permname`/`permdesc` parts with no `permid`. The client
    /// numbers the rows from the category header and the row order, so the
    /// rows must be the official ids 1..248 in order; a `permid`-less row with
    /// a `group_id_end` on it (one per row, as this used to send) shifts the
    /// numbering and a permission value lands on the wrong name.
    fn permission_list(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
        if client_id == 0 {
            // A stock ServerQuery gets the full table: nameless rows with
            // `permid`, `permname` and `permdesc`, including the Grant-Powers.
            let mut cmd = nameless();
            let mut part = false;
            for (name, permid) in crate::official_ids::OFFICIAL_IDS {
                if part {
                    cmd.start_new_part();
                }
                part = true;
                cmd.arg("permid", permid);
                cmd.arg("permname", name);
                cmd.arg("permdesc", crate::permissions::description(name));
            }
            out.push(cmd.into_packet());
            return 0;
        }
        let mut cmd = new_command("notifypermissionlist");
        let mut part = false;
        for end in crate::permissions::CATEGORY_ENDS {
            if part {
                cmd.start_new_part();
            }
            part = true;
            cmd.arg("group_id_end", end);
        }
        for (name, permid) in crate::official_ids::OFFICIAL_IDS {
            if !(1..=crate::permissions::PERMISSION_TABLE_END).contains(permid) {
                continue;
            }
            cmd.start_new_part();
            cmd.arg("permname", name);
            cmd.arg("permdesc", "");
        }
        out.push(cmd.into_packet());
        0
    }

    /// `permfind` — where a permission is granted.
    fn perm_find(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let mut wanted = Vec::new();
        for (name, value) in &command.args {
            if *name == b"permid" {
                if let Some(internal) = std::str::from_utf8(value)
                    .ok()
                    .and_then(|value| value.parse::<u32>().ok())
                    .and_then(crate::permissions::internal_id)
                {
                    wanted.push(internal);
                }
            } else if *name == b"permsid" {
                let text = String::from_utf8_lossy(value);
                if let Some(internal) =
                    crate::permissions::id(&text).or_else(|| crate::world::grant_power_key(&text))
                {
                    wanted.push(internal);
                }
            }
        }
        if wanted.is_empty() {
            return ERROR_PARAMETER_NOT_FOUND;
        }
        let entries = self.world.with_state(|state| {
            let mut entries = Vec::new();
            for permid in wanted {
                for group in &state.server_groups {
                    if group.permissions.contains_key(&permid) {
                        entries.push((0u32, group.id, 0u64, permid));
                    }
                }
                for group in &state.channel_groups {
                    if group.permissions.contains_key(&permid) {
                        entries.push((1u32, group.id, 0u64, permid));
                    }
                }
                for channel in state.channels.values() {
                    if channel.permissions.contains_key(&permid) {
                        entries.push((2u32, channel.id, 0u64, permid));
                    }
                }
                for row in state.database.values() {
                    if stored_permissions(&row.permissions).contains_key(&permid) {
                        entries.push((3u32, row.database_id as u64, 0u64, permid));
                    }
                }
            }
            entries
        });
        if entries.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifypermfind")
        };
        for (i, (kind, id1, id2, permid)) in entries.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("t", kind);
            cmd.arg("id1", id1);
            cmd.arg("id2", id2);
            cmd.arg("p", crate::permissions::wire_id(*permid));
        }
        out.push(cmd.into_packet());
        0
    }

    /// `serverrequestconnectioninfo` — the instance's counters.
    fn server_connection_info(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
        // A stock ServerQuery answers this nameless; the client's declaration
        // expects the named notification.
        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyserverconnectioninfo")
        };
        let totals = connection_totals(&self.world);
        let averages = voice_averages(&self.world);
        // File-transfer bandwidth is not sampled here, so it stays zero; the
        // byte totals are the transfer code's running counters.
        cmd.arg("connection_filetransfer_bandwidth_sent", 0);
        cmd.arg("connection_filetransfer_bandwidth_received", 0);
        cmd.arg(
            "connection_filetransfer_bytes_sent_total",
            totals.filetransfer_bytes_sent,
        );
        cmd.arg(
            "connection_filetransfer_bytes_received_total",
            totals.filetransfer_bytes_received,
        );
        cmd.arg("connection_packets_sent_total", totals.packets_sent);
        cmd.arg("connection_bytes_sent_total", totals.bytes_sent);
        cmd.arg("connection_packets_received_total", totals.packets_received);
        cmd.arg("connection_bytes_received_total", totals.bytes_received);
        cmd.arg(
            "connection_bandwidth_sent_last_second_total",
            totals.bandwidth_sent_second,
        );
        cmd.arg(
            "connection_bandwidth_sent_last_minute_total",
            totals.bandwidth_sent_minute,
        );
        cmd.arg(
            "connection_bandwidth_received_last_second_total",
            totals.bandwidth_received_second,
        );
        cmd.arg(
            "connection_bandwidth_received_last_minute_total",
            totals.bandwidth_received_minute,
        );
        // This field is the server variant: the instance's uptime, in seconds.
        cmd.arg("connection_connected_time", self.uptime());
        // `connection_packetloss_total` is a float and `connection_ping` is a
        // duration; sending an integer for either makes the parser reject the
        // whole reply.
        cmd.arg(
            "connection_packetloss_total",
            format!("{:.4}", averages.total),
        );
        cmd.arg("connection_ping", format!("{:.4}", averages.ping));
        out.push(cmd.into_packet());
        0
    }

    /// `clientgetuidfromclid` — the uid behind a connection id.
    fn client_uid_from_clid(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(id) = command.number::<u16>("clid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let client = self
            .world
            .with_state(|state| state.clients.get(&id).cloned());
        let Some(client) = client else {
            return ERROR_CLIENT_INVALID_ID;
        };
        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyclientuidfromclid")
        };
        cmd.arg("clid", client.id);
        cmd.arg("cluid", &client.uid);
        cmd.arg("nickname", &client.nickname);
        cmd.arg("mytsid", "");
        out.push(cmd.into_packet());
        0
    }

    /// `clientgetnamefromuid` — the database row behind a uid.
    fn client_name_from_uid(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let uid = command.text("cluid");
        let row = self
            .world
            .with_state(|state| state.database.get(&uid).cloned());
        let Some(row) = row else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyclientnamefromuid")
        };
        cmd.arg("cluid", &row.uid);
        cmd.arg("cldbid", row.database_id);
        cmd.arg("name", &row.nickname);
        out.push(cmd.into_packet());
        0
    }

    /// `clientedit` — change a connected client's mutable fields.
    fn client_edit(&self, invoker: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(id) = command.number::<u16>("clid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let description = command
            .get("client_description")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let is_talker = command.flag("client_is_talker");
        // Turning a request into a grant is `b_client_set_flag_talker` — "set the
        // talker flag for clients and allow them to speak". `i_client_talk_power`
        // is the client's *own* talk power, a different thing; a guest holds
        // neither, so a guest cannot grant itself talker status this way.
        if is_talker.is_some() {
            let permid = crate::perm::known::b_client_set_flag_talker();
            if !self
                .world
                .with_state(|state| state.client_allows(invoker, permid))
            {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        let updated = self.world.with_state(|state| {
            let client = state.clients.get_mut(&id)?;
            if let Some(description) = description {
                client.description = description;
            }
            if let Some(talker) = is_talker {
                client.is_talker = talker;
                // A granted request is answered, so the pending request clears;
                // a revoked grant leaves nothing pending either.
                if talker {
                    client.talk_request = false;
                    client.talk_request_message.clear();
                }
            }
            Some(client.clone())
        });
        let Some(client) = updated else {
            return ERROR_CLIENT_INVALID_ID;
        };

        let mut cmd = new_command("notifyclientupdated");
        cmd.arg("clid", client.id);
        cmd.arg("invokerid", client.id);
        cmd.arg("invokername", &client.nickname);
        cmd.arg("client_description", &client.description);
        cmd.arg("client_is_talker", bool_int(client.is_talker));
        let packet = cmd.into_packet();
        out.push(packet.clone());
        self.world.broadcast(Some(id), &packet);
        0
    }

    /// `clientgetvariables` — the database-side variables of one client.
    fn client_get_variables(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(clid) = command.number::<u16>("clid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let (client, row) = self.world.with_state(|state| {
            let client = state.clients.get(&clid).cloned();
            let row = client.as_ref().and_then(|client| {
                state
                    .database
                    .values()
                    .find(|row| row.database_id == client.database_id)
                    .cloned()
            });
            (client, row)
        });
        let Some(client) = client else {
            return ERROR_CLIENT_INVALID_ID;
        };
        let mut cmd = new_command("notifyclientupdated");
        cmd.arg("clid", client.id);
        cmd.arg("client_version", &client.version);
        cmd.arg("client_platform", &client.platform);
        cmd.arg("client_login_name", "");
        cmd.arg(
            "client_created",
            row.as_ref().map(|row| row.first_connected).unwrap_or(0),
        );
        cmd.arg(
            "client_lastconnected",
            row.as_ref().map(|row| row.last_connected).unwrap_or(0),
        );
        cmd.arg(
            "client_totalconnections",
            row.as_ref().map(|row| row.total_connections).unwrap_or(0),
        );
        cmd.arg("client_month_bytes_uploaded", 0);
        cmd.arg("client_month_bytes_downloaded", 0);
        cmd.arg("client_total_bytes_uploaded", 0);
        cmd.arg("client_total_bytes_downloaded", 0);
        out.push(cmd.into_packet());
        0
    }

    fn client_db_delete(&self, command: &Command) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let found = self.world.with_state(|state| {
            let before = state.database.len();
            state
                .database
                .retain(|_, row| row.database_id != database_id);
            if state.database.len() == before {
                return false;
            }
            // Everything keyed by the database id goes with it: a stale
            // channel-client grant would apply to whatever client gets that id
            // next.
            state
                .channel_client_permissions
                .retain(|(_, id), _| *id != database_id);
            true
        });
        if found {
            0
        } else {
            ERROR_DATABASE_EMPTY_RESULT
        }
    }

    /// Complaints: one client reporting another.
    fn complain_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let complaints = self.world.with_state(|state| state.complaints.clone());
        if complaints.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = new_command("notifycomplainlist");
        for (i, entry) in complaints.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("tcldbid", entry.target);
            cmd.arg("tname", &entry.target_name);
            cmd.arg("fcldbid", entry.from);
            cmd.arg("fname", &entry.from_name);
            cmd.arg("message", &entry.message);
            cmd.arg("timestamp", entry.timestamp);
        }
        out.push(cmd.into_packet());
        0
    }

    fn complain_add(&self, invoker: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(target) = command.number::<i64>("tcldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let message = command.text("message");
        let from = self
            .world
            .with_state(|state| state.clients.get(&invoker).cloned());
        let Some(from) = from else {
            return ERROR_CLIENT_INVALID_ID;
        };
        // Filing a complaint is a power, and the target sets its own floor with
        // `i_client_needed_complain_power`. A client above that floor cannot be
        // complained about by someone weaker, which is what keeps complaints
        // from being a way to reach an admin.
        let (power, needed) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(invoker, crate::perm::known::i_client_complain_power())
                    .unwrap_or(0),
                state.permission(
                    target,
                    state.default_channel(),
                    crate::perm::known::i_client_needed_complain_power(),
                ),
            )
        });
        if power < needed {
            out.push(missing_permission_packet(
                crate::perm::known::i_client_complain_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let target_name = self.world.with_state(|state| {
            state
                .database
                .values()
                .find(|c| c.database_id == target)
                .map(|c| c.nickname.clone())
        });
        let Some(target_name) = target_name else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let autoban = self.world.with_state(|state| {
            // Drop complaints older than the removal window first: the
            // autoban count is "complaints still standing", not "ever filed".
            let window = i64::from(state.settings.complain_remove_time);
            if window > 0 {
                state.complaints.retain(|c| now - c.timestamp < window);
            }
            state.complaints.push(crate::world::Complaint {
                target,
                target_name: target_name.clone(),
                from: from.database_id,
                from_name: from.nickname.clone(),
                message,
                timestamp: now,
            });
            let count = state
                .complaints
                .iter()
                .filter(|c| c.target == target)
                .count();
            let threshold = state.settings.complain_autoban_count as usize;
            // A threshold of 0 disables the autoban.
            if threshold > 0 && count >= threshold {
                // The ban lasts as long as the complaints would have: the
                // autoban window, so it lifts on its own.
                let ban_seconds = i64::from(state.settings.complain_autoban_time);
                state.complaints.retain(|c| c.target != target);
                state.bans.push(crate::store::StoredBan {
                    id: state.next_ban_id,
                    ip: String::new(),
                    uid: state
                        .database
                        .values()
                        .find(|c| c.database_id == target)
                        .map(|c| c.uid.clone())
                        .unwrap_or_default(),
                    nickname: target_name,
                    reason: "too many complaints".to_string(),
                    created_at: now,
                    expires_at: if ban_seconds > 0 {
                        now + ban_seconds
                    } else {
                        0
                    },
                    // An automatic ban has no author; it is not anyone's to lift
                    // with the "own" permission.
                    creator: 0,
                });
                state.next_ban_id += 1;
                return true;
            }
            false
        });
        if autoban {
            // The target is dropped by its session on the next send; the world
            // has already removed it from the client list.
            let clients = self.world.with_state(|state| {
                state
                    .clients
                    .values()
                    .filter(|c| c.database_id == target)
                    .map(|c| c.id)
                    .collect::<Vec<_>>()
            });
            for id in clients {
                self.world.disconnect(id);
            }
        }
        0
    }

    /// `complaindel` — remove one complaint.
    ///
    /// Both ids are required: a delete with no target used to wipe *every*
    /// complaint, because the `retain` predicate was false for all of them when
    /// neither id was given. That is `complaindelall`'s job, and a command that
    /// silently deletes more than it names is how a list disappears.
    fn complain_del(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(target) = command.number::<i64>("tcldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // `fcldbid=0` is the protocol's "the caller's own complaint". The
        // official client sends 0, so treating it as a literal author would
        // match nothing and the delete would look broken.
        let from = match command.number::<i64>("fcldbid") {
            Some(0) | None => self.caller_database_id(client_id),
            Some(from) => from,
        };
        // Deleting your own complaint needs `b_client_complain_delete_own`;
        // deleting anyone else's needs `b_client_complain_delete`.
        let caller = self.caller_database_id(client_id);
        let own = from == caller;
        if !self.permits(client_id, crate::perm::known::b_client_complain_delete())
            && !(own
                && self.permits(
                    client_id,
                    crate::perm::known::b_client_complain_delete_own(),
                ))
        {
            let permid = if own {
                crate::perm::known::b_client_complain_delete_own()
            } else {
                crate::perm::known::b_client_complain_delete()
            };
            out.push(missing_permission_packet(permid, ""));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let removed = self.world.with_state(|state| {
            let before = state.complaints.len();
            state
                .complaints
                .retain(|c| !(c.target == target && c.from == from));
            state.complaints.len() != before
        });
        if removed {
            0
        } else {
            ERROR_DATABASE_EMPTY_RESULT
        }
    }

    /// `complaindelall` — remove every complaint about one client.
    fn complain_del_all(&self, command: &Command) -> u32 {
        let Some(target) = command.number::<i64>("tcldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        self.world.with_state(|state| {
            state.complaints.retain(|c| c.target != target);
        });
        0
    }

    /// Offline messages: stored per uid, delivered on the next connect.
    fn offline_add(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let uid = command.text("cluid");
        let subject = command.text("subject");
        let message = command.text("message");
        // An empty uid would store a message nobody can ever receive.
        if uid.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let (id, unread) = self.world.with_state(|state| {
            let id = state.next_message_id;
            state.next_message_id += 1;
            state.messages.push(crate::store::StoredMessage {
                id,
                uid: uid.clone(),
                subject,
                message,
                timestamp: time::OffsetDateTime::now_utc().unix_timestamp(),
                read: false,
            });
            (id, state.unread_for(&uid))
        });
        self.notify_unread(&uid, unread);
        let mut cmd = nameless();
        cmd.arg("msgid", id);
        out.push(cmd.into_packet());
        0
    }

    fn offline_del(&self, command: &Command) -> u32 {
        let Some(id) = command.number::<u64>("msgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let uid = self.world.with_state(|state| {
            let uid = state
                .messages
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.uid.clone())?;
            state.messages.retain(|m| m.id != id);
            Some(uid)
        });
        if let Some(uid) = uid {
            let unread = self.world.with_state(|state| state.unread_for(&uid));
            self.notify_unread(&uid, unread);
        }
        0
    }

    fn offline_get(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(id) = command.number::<u64>("msgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let message = self
            .world
            .with_state(|state| state.messages.iter().find(|m| m.id == id).cloned());
        let Some(message) = message else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        let mut cmd = new_command("notifymessage");
        cmd.arg("msgid", message.id);
        cmd.arg("cluid", &message.uid);
        cmd.arg("subject", &message.subject);
        cmd.arg("message", &message.message);
        cmd.arg("timestamp", message.timestamp);
        out.push(cmd.into_packet());
        0
    }

    fn offline_list(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let uid = command.text("cluid");
        let messages = self.world.with_state(|state| {
            state
                .messages
                .iter()
                .filter(|m| uid.is_empty() || m.uid == uid)
                .cloned()
                .collect::<Vec<_>>()
        });
        if messages.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = new_command("notifymessagelist");
        for (i, message) in messages.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("msgid", message.id);
            cmd.arg("cluid", &message.uid);
            cmd.arg("subject", &message.subject);
            cmd.arg("timestamp", message.timestamp);
            cmd.arg("flag_read", bool_int(message.read));
        }
        out.push(cmd.into_packet());
        0
    }

    fn offline_flag(&self, command: &Command) -> u32 {
        let Some(id) = command.number::<u64>("msgid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // The protocol spells the argument `flag` on the wire and `flag_read`
        // in the reply; accept both.
        let read = command
            .flag("flag")
            .or_else(|| command.flag("flag_read"))
            .unwrap_or(true);
        let uid = self.world.with_state(|state| {
            let message = state.messages.iter_mut().find(|m| m.id == id)?;
            message.read = read;
            Some(message.uid.clone())
        });
        if let Some(uid) = uid {
            let unread = self.world.with_state(|state| state.unread_for(&uid));
            self.notify_unread(&uid, unread);
        }
        0
    }

    /// Tells a connected client its groups changed.
    ///
    /// The book keeps `client_servergroups` from the join-time `clientlist`; a
    /// group added or removed on the server is invisible to the client until it
    /// reconnects, which looks like the command did nothing.
    fn announce_groups(&self, database_id: i64) {
        let targets = self.world.with_state(|state| {
            state
                .clients
                .values()
                .filter(|c| c.database_id == database_id)
                .map(|c| {
                    (
                        c.id,
                        c.server_groups.clone(),
                        c.channel_group,
                        c.nickname.clone(),
                        c.uid.clone(),
                    )
                })
                .collect::<Vec<_>>()
        });
        for (id, server_groups, channel_group, nickname, uid) in targets {
            let mut cmd = new_command("notifyclientupdated");
            cmd.arg("clid", id);
            cmd.arg("invokerid", id);
            cmd.arg("invokername", &nickname);
            cmd.arg("invokeruid", &uid);
            cmd.arg("client_servergroups", join_ids(&server_groups));
            cmd.arg("client_channel_group_id", channel_group);
            // Every client's book holds this client's groups. Sending the
            // notification only to the target left the acting client's user
            // list showing the old set until it reconnected.
            self.world.broadcast(None, &cmd.into_packet());
            if let Some(packet) = self.needed_permissions(id) {
                self.world.send_to(id, &packet);
            }
        }
    }

    /// The channel-group counterpart of [`Self::announce_groups`].
    ///
    /// `setchannelgroup` used to change the database row and the live client
    /// without telling anyone, so even the target kept the old group until it
    /// reconnected.
    fn announce_channel_group(&self, database_id: i64) {
        let targets = self.world.with_state(|state| {
            state
                .clients
                .values()
                .filter(|c| c.database_id == database_id)
                .map(|c| {
                    (
                        c.id,
                        c.channel_group,
                        c.channel,
                        c.nickname.clone(),
                        c.uid.clone(),
                    )
                })
                .collect::<Vec<_>>()
        });
        for (id, channel_group, channel, nickname, uid) in targets {
            let mut cmd = new_command("notifyclientupdated");
            cmd.arg("clid", id);
            cmd.arg("invokerid", id);
            cmd.arg("invokername", &nickname);
            cmd.arg("invokeruid", &uid);
            cmd.arg("client_channel_group_id", channel_group);
            cmd.arg("client_channel_group_inherited_channel_id", channel);
            self.world.broadcast(None, &cmd.into_packet());
            if let Some(packet) = self.needed_permissions(id) {
                self.world.send_to(id, &packet);
            }
        }
    }

    /// Tells a connected client how many messages are still unread.
    ///
    /// `messageadd`, `messagedel` and `messageupdateflag` all answer with
    /// `notifyclientupdated` carrying `client_unread_messages`, which is what a
    /// shell badges. A client that is not connected has nothing to tell; the
    /// count is sent on its next join.
    fn notify_unread(&self, uid: &str, unread: usize) {
        let target = self.world.with_state(|state| {
            state
                .clients
                .values()
                .find(|c| c.uid == uid)
                .map(|c| (c.id, c.nickname.clone(), c.uid.clone()))
        });
        let Some((id, nickname, uid)) = target else {
            return;
        };
        // The count lives on the connection too, or `clientinfo` would keep
        // reporting the value from when the client joined.
        self.world.with_state(|state| {
            if let Some(client) = state.clients.get_mut(&id) {
                client.unread_messages = unread;
            }
        });
        let mut cmd = new_command("notifyclientupdated");
        cmd.arg("clid", id);
        cmd.arg("invokerid", id);
        cmd.arg("invokername", &nickname);
        cmd.arg("invokeruid", &uid);
        cmd.arg("client_unread_messages", unread);
        self.world.send_to(id, &cmd.into_packet());
    }

    /// Temporary passwords: a password that works for a window of time.
    /// Whether the caller may manage *anyone's* temp passwords
    /// (`b_virtualserver_modify_temporary_passwords`) or only their own
    /// (`b_virtualserver_modify_temporary_passwords_own`).
    fn temp_password_scope(&self, client_id: u16, out: &mut Vec<OutPacket>) -> Option<bool> {
        let broad = crate::perm::known::b_virtualserver_modify_temporary_passwords();
        let own = crate::perm::known::b_virtualserver_modify_temporary_passwords_own();
        if self.permits(client_id, broad) {
            return Some(true);
        }
        if self.permits(client_id, own) {
            return Some(false);
        }
        out.push(missing_permission_packet(broad, ""));
        None
    }

    fn temp_password_list(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
        let Some(broad) = self.temp_password_scope(client_id, out) else {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        };
        let caller = self.caller_database_id(client_id);
        let entries = self.world.with_state(|state| {
            state
                .temp_passwords
                .iter()
                .filter(|e| broad || e.creator == caller)
                .cloned()
                .collect::<Vec<_>>()
        });
        if entries.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = new_command("notifyservertemppasswordlist");
        for (i, entry) in entries.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("nickname", "");
            cmd.arg("uid", "");
            cmd.arg("desc", &entry.description);
            cmd.arg("pw_clear", &entry.password);
            cmd.arg("start", entry.start);
            cmd.arg("end", entry.end);
            cmd.arg("tcid", entry.channel);
            cmd.arg("tcpw", "");
        }
        out.push(cmd.into_packet());
        0
    }

    fn temp_password_add(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        // Creating a temp password is "your own": either the broad right or the
        // own one lets you add one, and the creator is recorded so the own
        // delete/list rights find it later.
        if self.temp_password_scope(client_id, out).is_none() {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let password = command.text("pw");
        if password.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let creator = self.caller_database_id(client_id);
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let duration = command.number::<i64>("duration").unwrap_or(3600);
        self.world.with_state(|state| {
            state.temp_passwords.push(crate::world::TempPassword {
                password,
                description: command.text("desc"),
                channel: command.number::<u64>("tcid").unwrap_or(0),
                start: now,
                end: now + duration,
                creator,
            });
        });
        0
    }

    fn temp_password_del(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(broad) = self.temp_password_scope(client_id, out) else {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        };
        let password = command.text("pw");
        let caller = self.caller_database_id(client_id);
        let removed = self.world.with_state(|state| {
            let before = state.temp_passwords.len();
            state.temp_passwords.retain(|e| {
                // Only the broad right deletes someone else's; the own right
                // deletes only the caller's own.
                !(e.password == password && (broad || e.creator == caller))
            });
            state.temp_passwords.len() != before
        });
        if removed {
            0
        } else {
            ERROR_DATABASE_EMPTY_RESULT
        }
    }

    /// `logview` — the server log. This server keeps none, so the answer is an
    /// empty list rather than a refusal: a shell that draws a log pane should
    /// see "nothing" and not an error.
    /// `logview` — a window on the server log.
    ///
    /// The reply is the official shape: `last_pos`, `file_size`, `loglevel`, and
    /// one `lines` entry per line, with `\n` separating them. `file_size` is the
    /// byte length of that body, which is what a client uses to decide whether it
    /// already has everything.
    ///
    /// `lines` and `begin_pos` come from the query command. A client that has
    /// read up to `last_pos` asks from there; without them it gets the whole
    /// retained log, which is what a first read wants.
    fn log_view(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let begin = command.number::<usize>("begin_pos").unwrap_or(0);
        let count = command.number::<usize>("lines").unwrap_or(0);
        let window = self.log.window(begin, count);
        let body = window
            .iter()
            .map(|line| format_log_line(line, self.server_id))
            .collect::<Vec<_>>()
            .join("\n");

        if client_id == 0 {
            // A stock query reply is one `l` field per log line.
            let mut cmd = nameless();
            cmd.arg("last_pos", begin + window.len());
            cmd.arg("file_size", body.len());
            for (i, line) in window.iter().enumerate() {
                if i > 0 {
                    cmd.start_new_part();
                }
                cmd.arg("l", format_log_line(line, self.server_id));
            }
            out.push(cmd.into_packet());
            return 0;
        }
        let mut cmd = new_command("notifylogview");
        cmd.arg("last_pos", begin + window.len());
        cmd.arg("file_size", body.len());
        // 0 = the log the operator configured; the protocol's other values are
        // per-category files this server does not have.
        cmd.arg("loglevel", 0);
        cmd.arg("lines", &body);
        out.push(cmd.into_packet());
        0
    }

    /// `plugincmd` — relay a plugin command to the clients it targets.
    ///
    /// This server has no plugin host, but the protocol's plugin command is a
    /// *transport*: the server forwards it to the target clients with the
    /// invoker's identity, and each client's own plugin decides what to do. Not
    /// relaying it would mean two plugins on two clients could not talk, which is
    /// what the command exists for. A command no client understands is the
    /// client's business, not the server's.
    fn plugin_command(&self, invoker: u16, command: &Command) -> u32 {
        let name = command.text("name");
        if name.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let data = command.text("data");
        // `targetmode@plugin`: 0 current channel, 1 server, 2 named clients,
        // 3 subscribed clients of the current channel.
        let target_mode = command.number::<u32>("targetmode").unwrap_or(1);
        let Some((sender_name, sender_uid, channel)) = self.world.with_state(|state| {
            state
                .clients
                .get(&invoker)
                .map(|c| (c.nickname.clone(), c.uid.clone(), c.channel))
        }) else {
            return ERROR_CLIENT_INVALID_ID;
        };

        let recipients = self.world.with_state(|state| match target_mode {
            0 => state
                .clients
                .values()
                .filter(|c| c.channel == channel && c.id != invoker)
                .map(|c| c.id)
                .collect::<Vec<_>>(),
            1 => state
                .clients
                .values()
                .filter(|c| c.id != invoker)
                .map(|c| c.id)
                .collect(),
            2 => command
                .get("target")
                .map(|raw| {
                    String::from_utf8_lossy(raw)
                        .split(',')
                        .filter_map(|id| id.trim().parse::<u16>().ok())
                        .filter(|id| state.clients.contains_key(id) && *id != invoker)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
            3 => state
                .clients
                .values()
                .filter(|c| c.channel == channel && c.id != invoker)
                .map(|c| c.id)
                .collect(),
            _ => Vec::new(),
        });

        let mut cmd = new_command("notifyplugincmd");
        cmd.arg("name", &name);
        cmd.arg("data", &data);
        cmd.arg("invokerid", invoker);
        cmd.arg("invokername", &sender_name);
        cmd.arg("invokeruid", &sender_uid);
        let packet = cmd.into_packet();
        for id in recipients {
            self.world.send_to(id, &packet);
        }
        0
    }

    /// `clientsetserverquerylogin` — mint a ServerQuery login for a client.
    ///
    /// A regular client has no login name, so this creates one and returns the
    /// generated password. The login is stored in the world, which is what makes
    /// it work on the query port; answering with a password that authenticates
    /// nothing would be worse than refusing.
    fn set_query_login(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let login_name = command.text("client_login_name");
        if login_name.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let database_id = self
            .world
            .with_state(|state| state.clients.get(&client_id).map(|c| c.database_id));
        let Some(database_id) = database_id else {
            return ERROR_CLIENT_INVALID_ID;
        };
        // A password is generated unless one was supplied; the reply always
        // carries the one that now works.
        let password = match command.text("client_login_password") {
            supplied if !supplied.is_empty() => supplied,
            _ => random_token(),
        };
        self.world.with_state(|state| {
            state.query_logins.retain(|login| login.name != login_name);
            state.query_logins.push(crate::store::StoredQueryLogin {
                name: login_name,
                password: crate::store::password_hash(&password),
                database_id,
                hashed: true,
            });
        });

        let mut cmd = new_command("notifyclientserverqueryloginpassword");
        cmd.arg("client_login_password", &password);
        out.push(cmd.into_packet());
        0
    }

    /// `apikeyadd` — create an API key for a client.
    fn api_key_add(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let scope = command.text("scope");
        if !matches!(scope.as_str(), "manage" | "write" | "read") {
            return ERROR_PARAMETER_MISSING;
        }
        let lifetime = command.number::<i64>("lifetime").unwrap_or(14);
        let owner = match command.number::<i64>("cldbid") {
            Some(id) => id,
            None => {
                if client_id == 0 {
                    self.query_account_database_id().unwrap_or(0)
                } else {
                    self.world
                        .with_state(|state| state.clients.get(&client_id).map(|c| c.database_id))
                        .unwrap_or(0)
                }
            }
        };
        if owner != 0 {
            let own = self
                .world
                .with_state(|state| state.clients.get(&client_id).map(|c| c.database_id))
                .unwrap_or(-1);
            if owner != own
                && !self.permits(
                    client_id,
                    crate::perm::known::b_virtualserver_apikey_manage(),
                )
            {
                out.push(missing_permission_packet(
                    crate::perm::known::b_virtualserver_apikey_manage(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let expires_at = if lifetime > 0 {
            now + lifetime * 86_400
        } else {
            0
        };
        let key = random_token();
        let hash = hash_api_key(&key);
        let (id, time_left) = self.world.with_state(|state| {
            let id = state.next_api_key_id;
            state.next_api_key_id += 1;
            state.api_keys.push(crate::store::StoredApiKey {
                id,
                owner,
                scope: scope.clone(),
                scope_bits: crate::store::scope_bits_for_name(&scope),
                hash,
                created_at: now,
                expires_at,
            });
            (id, if expires_at > 0 { expires_at - now } else { -1 })
        });
        let mut cmd = nameless();
        cmd.arg("apikey", &key);
        cmd.arg("id", id);
        cmd.arg("sid", self.server_id);
        cmd.arg("cldbid", owner);
        cmd.arg("scope", &scope);
        cmd.arg("time_left", time_left);
        cmd.arg("created_at", now);
        cmd.arg("expires_at", expires_at);
        out.push(cmd.into_packet());
        0
    }

    /// `apikeydel` — remove a key. Own keys need no manage power.
    fn api_key_del(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(id) = command.number::<u64>("id") else {
            return ERROR_PARAMETER_MISSING;
        };
        let own = self
            .world
            .with_state(|state| state.clients.get(&client_id).map(|c| c.database_id))
            .unwrap_or(-1);
        let owner = self
            .world
            .with_state(|state| state.api_keys.iter().find(|k| k.id == id).map(|k| k.owner));
        let Some(owner) = owner else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };
        if owner != own
            && !self.permits(
                client_id,
                crate::perm::known::b_virtualserver_apikey_manage(),
            )
        {
            out.push(missing_permission_packet(
                crate::perm::known::b_virtualserver_apikey_manage(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        self.world
            .with_state(|state| state.api_keys.retain(|k| k.id != id));
        0
    }

    /// `apikeylist` — keys of the caller, or of a named/any client with manage.
    fn api_key_list(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let requested = command
            .get("cldbid")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let own = if client_id == 0 {
            self.query_account_database_id().unwrap_or(-1)
        } else {
            self.world
                .with_state(|state| state.clients.get(&client_id).map(|c| c.database_id))
                .unwrap_or(-1)
        };
        let manage = self.permits(
            client_id,
            crate::perm::known::b_virtualserver_apikey_manage(),
        );
        let filter = match requested.as_deref() {
            Some("*") if manage => None,
            Some(value) => match value.parse::<i64>() {
                Ok(id) if id == own || manage => Some(Some(id)),
                Ok(_) => {
                    out.push(missing_permission_packet(
                        crate::perm::known::b_virtualserver_apikey_manage(),
                        "",
                    ));
                    return ERROR_INSUFFICIENT_PERMISSIONS;
                }
                Err(_) => return ERROR_PARAMETER_MISSING,
            },
            None => Some(Some(own)),
        };
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let keys = self.world.with_state(|state| state.api_keys.clone());
        let mut selected: Vec<_> = keys
            .into_iter()
            .filter(|key| filter.is_none() || filter == Some(Some(key.owner)))
            .collect();
        selected.sort_by_key(|key| key.id);
        let start = command.number::<usize>("start").unwrap_or(0);
        let duration = command.number::<usize>("duration").unwrap_or(usize::MAX);
        let count = selected.len();
        if selected.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = nameless();
        for (i, key) in selected.into_iter().skip(start).take(duration).enumerate() {
            if i > 0 {
                cmd.start_new_part();
            } else if command.flag("count").unwrap_or(false) {
                cmd.arg("count", count);
            }
            cmd.arg("id", key.id);
            cmd.arg("sid", self.server_id);
            cmd.arg("cldbid", key.owner);
            cmd.arg("scope", &key.scope);
            cmd.arg(
                "time_left",
                if key.expires_at > 0 {
                    (key.expires_at - now).max(0)
                } else {
                    -1
                },
            );
            cmd.arg("created_at", key.created_at);
            cmd.arg("expires_at", key.expires_at);
        }
        out.push(cmd.into_packet());
        0
    }

    /// `queryloginadd` — create or replace a ServerQuery login.
    fn query_login_add(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let name = command.text("client_login_name");
        if name.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let database_id = match command.number::<i64>("cldbid") {
            Some(id) => id,
            None => self
                .world
                .with_state(|state| state.clients.get(&client_id).map(|c| c.database_id))
                .unwrap_or(0),
        };
        let supplied = command.text("client_login_password");
        let password = if supplied.is_empty() {
            random_token()
        } else {
            supplied
        };
        self.world.with_state(|state| {
            state.query_logins.retain(|login| login.name != name);
            state.query_logins.push(crate::store::StoredQueryLogin {
                name: name.clone(),
                password: crate::store::password_hash(&password),
                database_id,
                hashed: true,
            });
        });
        let mut cmd = nameless();
        cmd.arg("cldbid", database_id);
        cmd.arg("sid", self.server_id);
        cmd.arg("client_login_name", &name);
        cmd.arg("client_login_password", &password);
        out.push(cmd.into_packet());
        0
    }

    /// `querylogindel` — remove every login for one client.
    fn query_login_del(&self, command: &Command, _out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        self.world.with_state(|state| {
            state
                .query_logins
                .retain(|login| login.database_id != database_id)
        });
        0
    }

    /// `queryloginlist` — list logins, optionally filtered by name.
    fn query_login_list(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let pattern = command.text("pattern");
        let start = command.number::<usize>("start").unwrap_or(0);
        let duration = command.number::<usize>("duration").unwrap_or(usize::MAX);
        let logins = self.world.with_state(|state| state.query_logins.clone());
        let selected: Vec<_> = logins
            .into_iter()
            .filter(|login| pattern.is_empty() || wildcard(&pattern, &login.name))
            .skip(start)
            .take(duration)
            .collect();
        if selected.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let count = selected.len();
        let mut cmd = nameless();
        for (i, login) in selected.into_iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            } else if command.flag("count").unwrap_or(false) {
                cmd.arg("count", count);
            }
            cmd.arg("cldbid", login.database_id);
            cmd.arg("sid", self.server_id);
            cmd.arg("client_login_name", &login.name);
        }
        out.push(cmd.into_packet());
        0
    }

    fn log_add(&self, command: &Command) -> u32 {
        log::info!("query log: {}", command.text("logmsg"));
        0
    }

    /// `gm` — a message from the server to everyone.
    fn global_message(&self, invoker: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let message = command.text("msg");
        let sender = self
            .world
            .with_state(|state| state.clients.get(&invoker).cloned());
        if message.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let mut cmd = new_command("notifytextmessage");
        cmd.arg("targetmode", 3);
        cmd.arg("msg", &message);
        cmd.arg("invokerid", sender.as_ref().map(|c| c.id).unwrap_or(0));
        cmd.arg(
            "invokername",
            sender
                .as_ref()
                .map(|c| c.nickname.as_str())
                .unwrap_or("Server"),
        );
        cmd.arg(
            "invokeruid",
            sender.as_ref().map(|c| c.uid.as_str()).unwrap_or(""),
        );
        cmd.arg(
            "timestamp",
            time::OffsetDateTime::now_utc().unix_timestamp(),
        );
        let packet = cmd.into_packet();
        out.push(packet.clone());
        self.world.broadcast(None, &packet);
        0
    }

    /// `instanceedit` — the instance settings a shell can change.
    /// `instanceedit` — the instance settings a shell can change.
    ///
    /// The file-transfer port is the one property with an effect: it rebinds the
    /// listener, so the next `ftinit*` reply advertises the new port. A port that
    /// cannot be bound is refused with `unable to bind network port` and the old
    /// port keeps serving, which is what a script needs to see rather than a
    /// silent move to nothing.
    fn instance_edit(&self, command: &Command) -> u32 {
        if let Some(port) = command.number::<u16>("serverinstance_filetransfer_port")
            && port != self.transfers.port()
        {
            match self.transfers.rebind(port) {
                Ok(bound) => log::info!("file transfer moved to port {bound}"),
                Err(e) => {
                    log::warn!("could not bind the file port {port}: {e}");
                    return ERROR_UNABLE_TO_BIND_PORT;
                }
            }
        }
        0
    }

    /// `permreset` — restore the default groups and their permissions.
    fn perm_reset(&self) -> u32 {
        self.world.with_state(|state| {
            state.server_groups = crate::world::default_server_groups();
            state.channel_groups = crate::world::default_channel_groups();
        });
        0
    }

    /// `serversnapshotcreate` — the server serialised into the snapshot format.
    ///
    /// The format is the same line syntax a client sees, which is why this is
    /// assembled from the world rather than from the reply types.
    fn snapshot_create(&self, out: &mut Vec<OutPacket>) -> u32 {
        let snapshot = self
            .world
            .with_state(|state| crate::snapshot::encode(state, &self.config));
        let mut cmd = nameless();
        cmd.arg("version", 3);
        cmd.arg("data", &snapshot);
        out.push(cmd.into_packet());
        0
    }

    /// `serversnapshotdeploy` — restore a snapshot `serversnapshotcreate` wrote.
    ///
    /// The body is `data=<snapshot>`; `-mapping` asks for the channel-id pairs
    /// the deploy produced, because a restore renumbers channels and a caller
    /// holding the old ids needs the new ones.
    ///
    /// This is the one command the docs warn can be abused to gain privileges,
    /// because the official server does not check permissions while deploying.
    /// This one still goes through the normal permission check — the caller
    /// needs `b_virtualserver_snapshot_deploy` — so a guest cannot redeploy a
    /// snapshot that hands them admin.
    fn snapshot_deploy(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let data = command.text("data");
        if data.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let mapping = self.world.with_state(|state| {
            if let Some(text) = crate::snapshot::decode_payload(&data) {
                crate::snapshot::deploy(state, &text, &self.config)
            } else {
                state.deploy_snapshot(&data, &self.config)
            }
        });
        self.log.record(
            crate::log::Category::Server,
            "server snapshot deployed".to_string(),
        );
        // A `-mapping` option arrives with the dash in the name; the parser only
        // strips it for flags the protocol declares as bare options. Accept
        // both spellings so a client that writes `mapping=1` works too.
        let wants_mapping =
            command.flag("-mapping") == Some(true) || command.flag("mapping") == Some(true);
        if wants_mapping {
            let mut cmd = nameless();
            let body = mapping
                .iter()
                .map(|(old, new)| format!("ocid={old} ncid={new}"))
                .collect::<Vec<_>>()
                .join("|");
            if !body.is_empty() {
                cmd.arg("mapping", &body);
            }
            out.push(cmd.into_packet());
        }
        let _ = out;
        0
    }

    /// The nickname and uid of a client, for invoker fields.
    fn invoker(&self, client_id: u16) -> (String, String) {
        self.world.with_state(|state| {
            state
                .clients
                .get(&client_id)
                .map(|c| (c.nickname.clone(), c.uid.clone()))
                .unwrap_or_default()
        })
    }
}

/// One line in the format `logview` exposes: the same shape a stock server's
/// log file uses, with pipes escaped as `\p` by the command writer.
fn format_log_line(line: &crate::log::Line, server_id: u64) -> String {
    let datetime = time::OffsetDateTime::from_unix_timestamp(line.timestamp)
        .map(|time| {
            format!(
                "{} {}.{:06}",
                time.format(&time::macros::format_description!("[year]-[month]-[day]"))
                    .unwrap_or_default(),
                time.format(&time::macros::format_description!(
                    "[hour]:[minute]:[second]"
                ))
                .unwrap_or_default(),
                time.microsecond()
            )
        })
        .unwrap_or_default();
    let category = match line.category {
        crate::log::Category::Server => "VirtualServerBase",
        crate::log::Category::Client => "VirtualServerClient",
        crate::log::Category::Query => "VirtualServerQuery",
        crate::log::Category::Channel => "VirtualServerChannel",
        crate::log::Category::Permissions => "VirtualServerPermission",
        crate::log::Category::FileTransfer => "VirtualServerFileTransfer",
    };
    format!("{datetime}|INFO    |{category}|{server_id}  |{}", line.text)
}

/// The file errors `files.rs` returns, mirrored here so that module does not
/// depend on this one.
pub mod error {
    pub const FILE_INVALID_NAME: u32 = 0x0800;
    pub const FILE_ALREADY_EXISTS: u32 = 0x0802;
    pub const FILE_NOT_FOUND: u32 = 0x0803;
    pub const FILE_NOT_EMPTY: u32 = 0x0804;
}

/// TeamSpeak error codes, named so the handlers read as intent.
pub const ERROR_OK: u32 = 0;
pub const ERROR_COMMAND_NOT_FOUND: u32 = 0x0100;
pub const ERROR_UNABLE_TO_BIND_PORT: u32 = 0x0101;
pub const ERROR_CLIENT_INVALID_ID: u32 = 0x0200;
/// The caller sent commands faster than the antiflood threshold allows.
pub const ERROR_CLIENT_IS_FLOODING: u32 = 0x020c;
pub const ERROR_CLIENT_INVALID_TYPE: u32 = 0x0204;
pub const ERROR_CHANNEL_INVALID_ID: u32 = 0x0300;
/// `channel_already_in` — the client is already in the channel it asked to
/// move to.
pub const ERROR_CHANNEL_ALREADY_IN: u32 = 0x0302;
pub const ERROR_CHANNEL_INVALID_PASSWORD: u32 = 0x030d;
pub const ERROR_CHANNEL_MAX_CLIENTS: u32 = 0x0309;
/// A channel that still has clients (or children) cannot be deleted without
/// `force`.
pub const ERROR_CHANNEL_NOT_EMPTY: u32 = 0x0304;
/// The client's talk power is below the channel's requirement.
///
/// The error table has no dedicated talk-power code; talk power *is* a
/// permission, so "insufficient client permissions" is the honest answer and the
/// one a shell already knows how to show.
pub const ERROR_CHANNEL_INSUFFICIENT_TALK_POWER: u32 = 0x0a08;
pub const ERROR_PARAMETER_QUOTE: u32 = 0x0600;
pub const ERROR_PARAMETER_MISSING: u32 = 0x0606;
pub const ERROR_PARAMETER_INVALID: u32 = 0x0602;
pub const ERROR_DATABASE_EMPTY_RESULT: u32 = 0x0501;
pub const ERROR_INVALID_PERMISSION_ID: u32 = 2562;
pub const ERROR_PARAMETER_NOT_FOUND: u32 = 0x0603;
pub const ERROR_FILE_INVALID_NAME: u32 = 0x0800;
pub const ERROR_FILE_ALREADY_EXISTS: u32 = 0x0802;
pub const ERROR_FILE_NOT_FOUND: u32 = 0x0803;
pub const ERROR_FILE_INVALID_TRANSFER_ID: u32 = 0x0805;
/// A directory still has entries, so it cannot be removed.
///
/// `Errors.csv` has no "file not empty" code; the closest is
/// `file_already_in_use`, and a client shows that string either way. Inventing a
/// code outside the table is worse than reusing the nearest one: an unknown id is
/// printed as a number, not a sentence.
pub const ERROR_FILE_NOT_EMPTY: u32 = 0x080a;
pub const ERROR_FILE_NO_FILES: u32 = 0x0807;
/// The upload would exceed the server's quota.
pub const ERROR_FILE_SERVER_QUOTA: u32 = 0x0814;
/// The group is one of the templates and cannot be removed.
///
/// This is `permission_default_group_forbidden`; there is no separate
/// "group is default" code in the table.
pub const ERROR_GROUP_IS_DEFAULT: u32 = 0x0a04;
/// A group that still has members cannot be deleted without `force`.
pub const ERROR_GROUP_NOT_EMPTY: u32 = 0x0a07;
pub const ERROR_INVALID_GROUP_ID: u32 = 0x0a00;
pub const ERROR_NOT_IMPLEMENTED: u32 = 0x0002;
/// The unlicensed 3.13.9 slot cap: 32 concurrent clients per virtual server.
pub const UNLICENSED_SLOT_LIMIT: u16 = 32;
/// `accounting_slot_limit_reached` — a limit that only a licence raises.
pub const ERROR_SLOT_LIMIT: u32 = 0x0b01;
/// No virtual server has that id.
pub const ERROR_SERVER_INVALID_ID: u32 = 0x0400;
pub const ERROR_INSUFFICIENT_PERMISSIONS: u32 = 0x0a08;

/// The `error` packet for a refused command, carrying the permission.
fn missing_permission_packet(permid: u32, return_code: &str) -> OutPacket {
    let mut cmd = new_command("error");
    cmd.arg("id", ERROR_INSUFFICIENT_PERMISSIONS);
    cmd.arg("msg", "insufficient client permissions");
    cmd.arg("failed_permid", permissions::wire_id(permid));
    if !return_code.is_empty() {
        cmd.arg("return_code", return_code);
    }
    cmd.into_packet()
}

/// The `error` packet that ends every reply.
pub(crate) fn error_packet(code: u32, return_code: &str) -> OutPacket {
    let mut cmd = new_command("error");
    cmd.arg("id", code);
    cmd.arg(
        "msg",
        match code {
            ERROR_OK => "ok",
            ERROR_COMMAND_NOT_FOUND => "command not found",
            ERROR_UNABLE_TO_BIND_PORT => "unable to bind network port",
            ERROR_DATABASE_EMPTY_RESULT => "database empty result set",
            ERROR_CLIENT_INVALID_ID => "invalid clientID",
            ERROR_CLIENT_INVALID_TYPE => "invalid client type",
            ERROR_CHANNEL_INVALID_ID => "invalid channelID",
            ERROR_CHANNEL_ALREADY_IN => "already member of channel",
            ERROR_CHANNEL_INVALID_PASSWORD => "invalid channel password",
            ERROR_CHANNEL_MAX_CLIENTS => "channel maxclient reached",
            ERROR_CHANNEL_NOT_EMPTY => "channel not empty",
            ERROR_GROUP_NOT_EMPTY => "group is not empty",
            ERROR_FILE_SERVER_QUOTA => "file transfer server quota exceeded",
            ERROR_FILE_NO_FILES => "no files available",
            ERROR_CHANNEL_INSUFFICIENT_TALK_POWER => "insufficient client permissions",
            ERROR_INVALID_GROUP_ID => "invalid group ID",
            ERROR_SERVER_INVALID_ID => "invalid serverID",
            ERROR_PARAMETER_MISSING => "missing required parameter",
            ERROR_PARAMETER_NOT_FOUND => "parameter not found",
            ERROR_INVALID_PERMISSION_ID => "invalid permission ID",
            _ => "invalid id",
        },
    );
    if !return_code.is_empty() {
        cmd.arg("return_code", return_code);
    }
    cmd.into_packet()
}

fn bool_int(value: bool) -> &'static str {
    if value { "1" } else { "0" }
}

fn push_group_list(name: Option<&str>, id_field: &str, groups: &[Group], out: &mut Vec<OutPacket>) {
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
struct ClientListOptions {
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
    fn from_command(command: &Command) -> Self {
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
fn write_client_list_query_part(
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
fn write_client_db_info_part(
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
fn write_client_list_part(cmd: &mut OutCommand, client: &Client) {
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
struct ChannelListOptions {
    topic: bool,
    flags: bool,
    voice: bool,
    icon: bool,
    limits: bool,
    seconds_empty: bool,
}

impl ChannelListOptions {
    fn from_command(command: &Command) -> Self {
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
fn channel_family_clients(channel: u64, channels: &[Channel], counts: &BTreeMap<u64, u32>) -> u32 {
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
fn write_channel_list_query_part(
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
pub(crate) fn write_channel_list_part(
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
fn write_channel_info_part(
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
fn grant_power_name(name: &str) -> String {
    format!("i_needed_modify_power_{name}")
}

/// One row of a ServerQuery `clientinfo`.
///
/// A stock query reply is nameless and in the query order, which starts with
/// `cid` and puts the connection counters at the end. The desktop client's
/// `ClientInfo` declaration uses a different order (the one
/// [`write_client_info_part`] writes), so the two shapes stay separate.
fn write_client_info_query_part(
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

fn stats_sent_packets(stats: &crate::world::ConnectionStats) -> u64 {
    stats.packets_sent_speech + stats.packets_sent_keepalive + stats.packets_sent_control
}

fn stats_sent_bytes(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bytes_sent_speech + stats.bytes_sent_keepalive + stats.bytes_sent_control
}

fn stats_received_packets(stats: &crate::world::ConnectionStats) -> u64 {
    stats.packets_received_speech
        + stats.packets_received_keepalive
        + stats.packets_received_control
}

fn stats_received_bytes(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bytes_received_speech + stats.bytes_received_keepalive + stats.bytes_received_control
}

fn stats_sent_second(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bandwidth_sent_second_speech
        + stats.bandwidth_sent_second_keepalive
        + stats.bandwidth_sent_second_control
}

fn stats_sent_minute(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bandwidth_sent_minute_speech
        + stats.bandwidth_sent_minute_keepalive
        + stats.bandwidth_sent_minute_control
}

fn stats_received_second(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bandwidth_received_second_speech
        + stats.bandwidth_received_second_keepalive
        + stats.bandwidth_received_second_control
}

fn stats_received_minute(stats: &crate::world::ConnectionStats) -> u64 {
    stats.bandwidth_received_minute_speech
        + stats.bandwidth_received_minute_keepalive
        + stats.bandwidth_received_minute_control
}

fn write_client_info_part(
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
pub(crate) fn channel_created_packet(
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
fn stored_permissions(rows: &[(u32, i32, bool, bool)]) -> crate::perm::Grants {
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
fn write_perm_part(cmd: &mut OutCommand, permid: u32, grant: crate::perm::Grant, with_names: bool) {
    cmd.arg("permid", permissions::wire_id(permid));
    if with_names {
        cmd.arg("permsid", permissions::name(permid));
    }
    cmd.arg("permvalue", grant.value);
    cmd.arg("permnegated", bool_int(grant.negated));
    cmd.arg("permskip", bool_int(grant.skip));
}

/// `-permsid` asks for the permission names in a list reply.
fn wants_permsid(command: &Command) -> bool {
    command.flag("-permsid") == Some(true) || command.flag("permsid") == Some(true)
}

/// A permission list reply, one part per grant.
fn push_perm_list(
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

fn hash_api_key(key: &str) -> String {
    // The official server stores base64(SHA-256(key)) in `api_keys`. SHA-1 is
    // only what the *query login* password uses; an API key written the old way
    // is rejected by a stock server's WebQuery.
    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;
    use sha2::{Digest, Sha256};
    BASE64_STANDARD.encode(Sha256::digest(key.as_bytes()))
}

/// SQL-style `%` wildcard, used by `queryloginlist`.
fn wildcard(pattern: &str, value: &str) -> bool {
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

/// A random privilege key: 20 bytes, base64, no padding — the shape the client
/// expects to paste.
pub fn random_token() -> String {
    use base64::prelude::*;
    use rand::RngExt;
    let bytes: [u8; 20] = rand::rng().random();
    BASE64_STANDARD
        .encode(bytes)
        .trim_end_matches('=')
        .to_string()
}

fn join_ids(ids: &[u64]) -> String {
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
fn myts_badge_ids(blob: &[u8]) -> Vec<String> {
    fn is_uuid(bytes: &[u8]) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn dispatcher() -> Dispatcher {
        let world = World::new();
        let client = world.with_state(|state| {
            let (id, database_id) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            // A promoted admin, so the list commands below are not refused by
            // the permission layer: these tests are about the *format* of a
            // reply, not about who may ask for it.
            state.promote_to_admin(database_id);
            state.clients[&id].clone()
        });
        assert_eq!(client.id, 1);
        Dispatcher::new(world, ServerConfig::default())
    }

    /// Every command is answered, and the answer carries the request's code.
    ///
    /// A reply without it leaves the caller waiting for its timeout, which looks
    /// like a lost packet rather than a missing feature.
    #[test]
    fn every_command_ends_with_an_error_carrying_the_return_code() {
        let dispatcher = dispatcher();
        let packets = dispatcher.handle(1, b"clientlist return_code=7");
        let last = packets.last().expect("an error packet");
        let content = last.content();
        assert!(
            content.starts_with(b"error "),
            "got {:?}",
            String::from_utf8_lossy(content)
        );
        assert!(content.windows(13).any(|w| w == b"return_code=7"));
    }

    #[test]
    fn an_unknown_command_is_reported_not_ignored() {
        let dispatcher = dispatcher();
        let packets = dispatcher.handle(1, b"frobnicate return_code=1");
        let last = packets.last().expect("an error packet");
        let content = String::from_utf8_lossy(last.content()).into_owned();
        assert!(content.contains("id=256"), "got {content}");
    }

    #[test]
    fn clientlist_lists_the_connected_clients() {
        let dispatcher = dispatcher();
        let packets = dispatcher.handle(1, b"clientlist");
        let list = String::from_utf8_lossy(packets[0].content()).into_owned();
        // The reply is nameless on the wire: a `response=true` message without a
        // notify name is sent as a bare argument list, and the client matches it
        // by the name it asked for.
        assert!(!list.starts_with("clientlist"), "got {list}");
        assert!(list.contains("client_nickname=probe"), "got {list}");
    }

    #[test]
    fn channellist_lists_the_default_channel() {
        let dispatcher = dispatcher();
        let packets = dispatcher.handle(1, b"channellist");
        let list = String::from_utf8_lossy(packets[0].content()).into_owned();
        assert!(list.starts_with("channellist "), "got {list}");
        assert!(list.contains("channel_name=Default"), "got {list}");
        assert!(list.contains("channel_flag_default=1"), "got {list}");
    }

    /// A move reaches everyone, including the client that moved.
    #[test]
    fn a_move_is_announced() {
        let world = World::new();
        world.with_state(|state| {
            let (_id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            let channel = state.next_channel_id();
            state.channels.insert(
                channel,
                Channel {
                    id: channel,
                    ..Channel::default_channel()
                },
            );
        });
        let dispatcher = Dispatcher::new(world, ServerConfig::default());
        // Moving yourself needs no permission, which is what a client does when
        // it joins a channel.
        let packets = dispatcher.handle(1, b"clientmove cid=2");
        let moved = String::from_utf8_lossy(packets[0].content()).into_owned();
        assert!(moved.starts_with("notifyclientmoved "), "got {moved}");
        assert!(moved.contains("ctid=2"), "got {moved}");
    }

    /// Talk power is resolved from `i_client_talk_power`, not a fixed number.
    ///
    /// The field used to be hard-coded to 75, so a channel that asked for more
    /// than that turned away everyone — including an admin, whose `i_client_talk_power`
    /// is 75 only if nobody raised it. This pins the resolution: a client with no
    /// grant cannot enter, and granting the permission lets it in.
    #[test]
    fn talk_power_comes_from_the_permission_not_a_fixed_number() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            let channel = state.next_channel_id();
            let mut created = Channel {
                id: channel,
                ..Channel::default_channel()
            };
            created.needed_talk_power = 100;
            state.channels.insert(channel, created);
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        // The Guest grant is 75, below the channel's 100: refused. The refusal
        // has to be a packet, not an empty reply — `ERROR_CHANNEL_INSUFFICIENT_TALK_POWER`
        // shares its numeric value with `ERROR_INSUFFICIENT_PERMISSIONS`, and an
        // early return keyed on the code alone used to swallow it.
        let reply = dispatcher.handle(id, b"clientmove cid=2");
        assert!(!reply.is_empty(), "the refusal produced no packet");
        let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
        assert!(
            body.contains("id=2568"),
            "a 75-power client entered a 100 channel: {body}"
        );

        // Raise the client's talk power through its server group; the same move
        // now succeeds, which proves the gate reads the permission.
        world.with_state(|state| {
            let guest = state
                .server_groups
                .iter_mut()
                .find(|g| g.id == crate::world::GUEST_SERVER_GROUP)
                .expect("guest group");
            guest.permissions.insert(
                crate::perm::known::i_client_talk_power(),
                crate::perm::Grant::allow(120),
            );
            state.refresh_talk_power();
            assert_eq!(state.clients[&id].talk_power, 120);
        });
        let reply = dispatcher.handle(id, b"clientmove cid=2");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.starts_with("notifyclientmoved "),
            "the move was refused: {body}"
        );
    }

    /// Raising a channel's needed talk power needs its own permission.
    #[test]
    fn raising_needed_talk_power_needs_the_permission() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        let reply = dispatcher.handle(id, b"channeledit cid=1 channel_needed_talk_power=100");
        let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
        assert!(body.contains("id=2568"), "a guest raised the bar: {body}");
        assert_eq!(
            world.with_state(|state| state.channels[&1].needed_talk_power),
            0,
            "the value was written despite the refusal"
        );

        // Creating a channel that asks for talk power is the same permission.
        let reply = dispatcher.handle(
            id,
            b"channelcreate channel_name=Locked channel_needed_talk_power=100",
        );
        let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
        assert!(
            body.contains("id=2568"),
            "a guest created a locked channel: {body}"
        );
    }

    /// Only a holder of `i_client_talk_power` can grant talker status.
    #[test]
    fn granting_talker_status_needs_talk_power() {
        let world = World::new();
        let ids = world.with_state(|state| {
            let (guest, _) =
                state.add_client("guest".into(), "guest".into(), String::new(), String::new());
            let (target, _) = state.add_client(
                "target".into(),
                "target".into(),
                String::new(),
                String::new(),
            );
            (guest, target)
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let (guest, target) = ids;

        let reply = dispatcher.handle(
            guest,
            format!("clientedit clid={target} client_is_talker=1").as_bytes(),
        );
        let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
        assert!(
            body.contains("id=2568"),
            "a guest granted talker status: {body}"
        );
        assert!(
            !world.with_state(|state| state.clients[&target].is_talker),
            "the grant was stored despite the refusal"
        );

        // A client with `i_client_talk_power` may grant it, and granting clears
        // the pending request.
        world.with_state(|state| {
            let admin = state
                .server_groups
                .iter_mut()
                .find(|g| g.id == crate::world::SERVER_ADMIN_GROUP)
                .expect("admin group");
            admin.permissions.insert(
                crate::perm::known::i_client_talk_power(),
                crate::perm::Grant::allow(75),
            );
            let database_id = state.clients[&guest].database_id;
            if let Some(client) = state.clients.get_mut(&guest) {
                client.server_groups.push(crate::world::SERVER_ADMIN_GROUP);
            }
            let _ = database_id;
        });
        world.with_state(|state| {
            if let Some(client) = state.clients.get_mut(&target) {
                client.talk_request = true;
                client.talk_request_message = "please".into();
            }
        });
        let reply = dispatcher.handle(
            guest,
            format!("clientedit clid={target} client_is_talker=1").as_bytes(),
        );
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("client_is_talker=1"),
            "the grant did not land: {body}"
        );
        let (granted, pending) = world.with_state(|state| {
            let c = &state.clients[&target];
            (c.is_talker, c.talk_request)
        });
        assert!(granted, "talker status was not stored");
        assert!(!pending, "the answered request was left pending");
    }

    /// A client cannot make itself a talker through `clientupdate`.
    #[test]
    fn clientupdate_cannot_grant_itself_talker_status() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        dispatcher.handle(id, b"clientupdate client_is_talker=1");
        assert!(
            !world.with_state(|state| state.clients[&id].is_talker),
            "a client granted itself talker status through clientupdate"
        );
    }

    /// A priority speaker and a granted talker keep their voice over the limit.
    ///
    /// `min_clients_in_channel_before_forced_silence` exists to quiet a crowded
    /// channel, and both flags exist to be heard in one. This drives the same
    /// relay the session uses and checks the exemption, so the flags are not
    /// decorative.
    #[tokio::test]
    async fn a_priority_speaker_is_heard_over_the_forced_silence_limit() {
        use tokio::sync::mpsc;

        let world = World::new();
        let (speaker, listener, bystander) = world.with_state(|state| {
            let (a, _) =
                state.add_client("a".into(), "speaker".into(), String::new(), String::new());
            let (b, _) =
                state.add_client("b".into(), "listener".into(), String::new(), String::new());
            let (c, _) = state.add_client("c".into(), "third".into(), String::new(), String::new());
            state.settings.min_clients_in_channel_before_forced_silence = 2;
            (a, b, c)
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        world.register(listener, tx);
        let _ = bystander;

        let audio = tsproto_packets::packets::AudioData::C2S {
            id: 1,
            codec: tsproto_packets::packets::CodecType::OpusVoice,
            data: &[0u8; 4],
        };
        // Three in the channel, threshold 2: normal speech is dropped.
        crate::session::relay_audio(&dispatcher, speaker, &audio);
        assert!(rx.try_recv().is_err(), "forced silence did not apply");

        // A priority speaker is exempt.
        world.with_state(|state| {
            state.clients.get_mut(&speaker).unwrap().is_priority_speaker = true;
        });
        crate::session::relay_audio(&dispatcher, speaker, &audio);
        assert!(rx.try_recv().is_ok(), "a priority speaker was silenced");
    }

    /// The multi-server commands create, stop, start and delete real servers.
    #[test]
    fn the_virtual_server_commands_manage_the_registry() {
        let stored = crate::store::Stored::fresh(9987);
        let registry = crate::registry::Registry::with_initial(stored);
        let default = registry.default_server().expect("one server");
        let dispatcher = Dispatcher::for_server(
            registry.clone(),
            default.id,
            default.world.clone(),
            ServerConfig::default(),
            std::path::PathBuf::from("files"),
            crate::transfer::Transfers::new(30033, std::path::PathBuf::from("files")),
        );

        // Create a second server; the reply names its id. The caller is a real
        // client and is promoted first, because `servercreate` needs
        // `b_virtualserver_create`.
        default.world.with_state(|state| {
            let (id, database_id) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            assert_eq!(id, 1);
            // Group membership resolves through the database row, so a client
            // promoted before it has one is still a Guest.
            state.database.insert(
                "uid".into(),
                crate::store::StoredClient {
                    database_id,
                    uid: "uid".into(),
                    nickname: "probe".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: vec![
                        (
                            crate::perm::known::b_virtualserver_create(),
                            1,
                            false,
                            false,
                        ),
                        (
                            crate::perm::known::b_virtualserver_delete(),
                            1,
                            false,
                            false,
                        ),
                        (
                            crate::perm::known::b_virtualserver_start_any(),
                            1,
                            false,
                            false,
                        ),
                        (
                            crate::perm::known::b_virtualserver_stop_any(),
                            1,
                            false,
                            false,
                        ),
                    ],
                },
            );
            state.promote_to_admin(database_id);
        });
        let packets = dispatcher.handle(1, b"servercreate virtualserver_name=Second");
        let body = String::from_utf8_lossy(packets[0].content()).into_owned();
        assert!(body.contains("sid=2"), "got {body}");
        assert_eq!(registry.len(), 2);

        // Stop it, then start it.
        let ok = |packets: Vec<OutPacket>| {
            let last = packets.last().expect("an error packet");
            String::from_utf8_lossy(last.content()).starts_with("error id=0")
        };
        assert!(ok(dispatcher.handle(1, b"serverstop sid=2")));
        assert!(!registry.get(2).expect("server").is_running());
        assert!(ok(dispatcher.handle(1, b"serverstart sid=2")));
        assert!(registry.get(2).expect("server").is_running());

        // Deleting the server this dispatcher serves is refused.
        let refused = dispatcher.handle(1, b"serverdelete sid=1");
        let body = String::from_utf8_lossy(refused[0].content()).into_owned();
        // The wire escapes the space in the message.
        assert!(body.contains("invalid\\sserverID"), "got {body}");
        assert_eq!(registry.len(), 2);

        // Deleting another server removes it.
        assert!(ok(dispatcher.handle(1, b"serverdelete sid=2")));
        assert_eq!(registry.len(), 1);
    }

    /// `tokenuse` redeems a key for a client that is already connected.
    ///
    /// It used to call `admit` with an empty nickname, which was refused for a
    /// missing parameter before the token was ever looked at, so the command
    /// could never succeed.
    #[test]
    fn tokenuse_grants_a_group_to_a_connected_client() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, database_id) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            state.database.insert(
                "uid".into(),
                crate::store::StoredClient {
                    database_id,
                    uid: "uid".into(),
                    nickname: "probe".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            state.clients.get_mut(&id).expect("client").database_id = database_id;
            state.tokens.push(crate::store::StoredToken {
                token: "key".into(),
                description: String::new(),
                group: crate::world::SERVER_ADMIN_GROUP,
                channel_group: 0,
                channel: 0,
                token_type: 0,
                created_at: 0,
                uses_left: 1,
            });
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        let reply = dispatcher.handle(id, b"tokenuse token=key");
        let bodies: Vec<String> = reply
            .iter()
            .map(|p| String::from_utf8_lossy(p.content()).into_owned())
            .collect();
        assert!(
            bodies.iter().any(|b| b.starts_with("notifytokenused")),
            "the token was refused: {bodies:?}"
        );

        let groups = world.with_state(|state| state.clients[&id].server_groups.clone());
        assert!(
            groups.contains(&crate::world::SERVER_ADMIN_GROUP),
            "the live client did not get the group: {groups:?}"
        );
        // Single use: the key is gone.
        let left = world.with_state(|state| state.tokens.len());
        assert_eq!(left, 0);
    }

    /// A channel token is reported as one, and grants only a channel group.
    #[test]
    fn a_channel_token_grants_a_channel_group() {
        let world = World::new();
        world.with_state(|state| {
            state.database.insert(
                "uid".into(),
                crate::store::StoredClient {
                    database_id: 1,
                    uid: "uid".into(),
                    nickname: "probe".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            state.tokens.push(crate::store::StoredToken {
                token: "chan".into(),
                description: String::new(),
                group: 3,
                channel_group: 5,
                channel: 0,
                token_type: 1,
                created_at: 0,
                uses_left: 1,
            });
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        // `tokenlist` reports the type.
        let reply = dispatcher.handle(0, b"tokenlist");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("token_type=1"),
            "a channel token was listed as a server token: {body}"
        );

        // Redeeming it changes the channel group and adds no server group.
        world.with_state(|state| {
            crate::admission::redeem_token(state, "uid", "chan").expect("redeemed");
        });
        world.with_state(|state| {
            let row = state.database.get("uid").expect("row");
            assert_eq!(row.channel_group, 5);
            assert!(
                !row.server_groups.contains(&3),
                "the channel id was added as a server group: {:?}",
                row.server_groups
            );
        });
    }

    /// `clientupdate` stores the hardware, recording and commander flags.
    #[test]
    fn clientupdate_stores_the_declared_flags() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, database_id) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            // `client_is_channel_commander` needs no permission, so the fresh
            // guest sets it; the other flags are stored regardless.
            state.promote_to_admin(database_id);
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        dispatcher.handle(
            id,
            b"clientupdate client_input_hardware=0 client_output_hardware=0               client_is_recording=1 client_is_channel_commander=1 client_nickname_phonetic=p",
        );

        world.with_state(|state| {
            let client = &state.clients[&id];
            assert!(!client.input_hardware, "input hardware was dropped");
            assert!(!client.output_hardware, "output hardware was dropped");
            assert!(client.is_recording, "recording was dropped");
            assert!(client.is_channel_commander, "channel commander was dropped");
            assert_eq!(client.name_phonetic, "p");
        });
    }

    /// `instanceedit` really moves the file port, and a port it cannot bind is
    /// refused without losing the old one.
    #[test]
    fn instanceedit_moves_the_file_port() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world, ServerConfig::default());
        // A port the OS chose: guaranteed free, unlike a fixed one another test
        // or process may hold.
        let free = {
            let probe = std::net::TcpListener::bind(("0.0.0.0", 0)).expect("probe");
            probe.local_addr().expect("addr").port()
        };
        let reply = dispatcher.handle(
            0,
            format!("instanceedit serverinstance_filetransfer_port={free}").as_bytes(),
        );
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(body.contains("id=0"), "a valid move was refused: {body}");
        assert_eq!(dispatcher.transfers.port(), free, "the port was not moved");
        // What a client is told is the port it will actually reach.
        assert_eq!(dispatcher.transfers.port(), free);

        // A port already bound by someone else cannot be taken. The dispatcher
        // keeps serving on the port it had, and says why.
        let taken = std::net::TcpListener::bind(("0.0.0.0", 0)).expect("taken");
        let taken_port = taken.local_addr().expect("addr").port();
        let reply = dispatcher.handle(
            0,
            format!("instanceedit serverinstance_filetransfer_port={taken_port}").as_bytes(),
        );
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(body.contains("id=257"), "a taken port was accepted: {body}");
        assert_eq!(
            dispatcher.transfers.port(),
            free,
            "a failed move dropped the working port"
        );
    }

    /// A permission on a group that does not exist is refused, not dropped.
    #[test]
    fn a_permission_on_an_unknown_group_is_refused() {
        // A caller that holds the grant powers, so the unknown group is what the
        // command reaches — not a permission refusal first.
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, database_id) = state.add_client(
                "grantor".into(),
                "grantor".into(),
                String::new(),
                String::new(),
            );
            state.database.insert(
                "grantor".into(),
                crate::store::StoredClient {
                    database_id,
                    uid: "grantor".into(),
                    nickname: "grantor".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::SERVER_ADMIN_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            state.promote_to_admin(database_id);
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let reply = dispatcher.handle(
            id,
            b"servergroupaddperm sgid=4242 permsid=b_virtualserver_channel_list permvalue=1",
        );
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("invalid\\sgroup\\sID"),
            "the grant was silently dropped: {body}"
        );
    }

    /// The myTeamSpeak fields travel on the official client rows once the
    /// connection's account ID verified; an absent account leaves them bare.
    #[test]
    fn client_rows_carry_the_verified_account_fields() {
        let world = World::new();
        let (self_id, self_dbid, other_id) = world.with_state(|state| {
            let (self_id, self_dbid) = state.add_client(
                "self-uid".into(),
                "self".into(),
                String::new(),
                String::new(),
            );
            let client = state.clients.get_mut(&self_id).expect("client");
            client.myteamspeak_id = "account-id=".into();
            client.myteamspeak_avatar = "avatar-value".into();
            client.integrations = "twitch".into();
            client.active_integrations_info = "subscription".into();
            client.signed_badges = "badge-one".into();
            state.database.insert(
                "self-uid".into(),
                crate::store::StoredClient {
                    database_id: self_dbid,
                    uid: "self-uid".into(),
                    nickname: "self".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            state.promote_to_admin(self_dbid);
            let (other_id, _) = state.add_client(
                "other-uid".into(),
                "other".into(),
                String::new(),
                String::new(),
            );
            (self_id, self_dbid, other_id)
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let first =
            |packets: Vec<OutPacket>| String::from_utf8_lossy(packets[0].content()).into_owned();

        // The row is the same for the account holder and for someone else.
        for viewer in [self_id, other_id] {
            let body =
                first(dispatcher.handle(viewer, format!("clientinfo clid={self_id}").as_bytes()));
            for field in [
                "client_myteamspeak_id=account-id=",
                "client_myteamspeak_avatar=avatar-value",
                "client_integrations=twitch",
                "client_active_integrations_info=subscription",
                "client_signed_badges=badge-one",
            ] {
                assert!(body.contains(field), "{field} missing from {body}");
            }
        }

        // A client without a verified account keeps the fields empty.
        let body =
            first(dispatcher.handle(other_id, format!("clientinfo clid={other_id}").as_bytes()));
        for field in [
            "client_myteamspeak_id",
            "client_myteamspeak_avatar",
            "client_integrations",
            "client_active_integrations_info",
        ] {
            assert!(
                body.contains(&format!(" {field} ")),
                "an empty {field} is not the bare name: {body}"
            );
            assert!(
                !body.contains(&format!("{field}=")),
                "an empty {field} was written with `=`: {body}"
            );
        }

        // `clientdbinfo` carries the account id but not the per-connection
        // avatar/integrations, matching its official row.
        let body =
            first(dispatcher.handle(0, format!("clientdbinfo cldbid={self_dbid}").as_bytes()));
        assert!(
            body.contains("client_myteamspeak_id=account-id="),
            "the account id is missing from clientdbinfo: {body}"
        );
        assert!(
            !body.contains("client_myteamspeak_avatar="),
            "clientdbinfo invented an avatar field: {body}"
        );
    }

    /// An upload over the configured quota is refused before a key is issued.
    #[test]
    fn an_upload_over_the_quota_is_refused() {
        let dir = std::env::temp_dir().join(format!("litespeak-quota-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let world = World::new();
        world.with_state(|state| {
            state.settings.upload_quota = 10;
            state.bytes_uploaded = 8;
        });
        let dispatcher = Dispatcher::with_files(
            world.clone(),
            ServerConfig::default(),
            dir.clone(),
            crate::transfer::Transfers::new(30033, dir),
        );

        // 8 + 5 is over 10.
        let reply = dispatcher.handle(0, b"ftinitupload cid=1 name=big.bin size=5");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("quota"),
            "an over-quota upload was accepted: {body}"
        );

        // 8 + 2 fits.
        let reply = dispatcher.handle(0, b"ftinitupload cid=1 name=small.bin size=2");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.starts_with("notifystartupload"),
            "a within-quota upload was refused: {body}"
        );
    }

    /// `clientinfo` and `clientdbinfo` carry the official avatar name (`a`..`p`
    /// of the uid) and the avatar file's MD5.
    #[test]
    fn client_info_exposes_the_official_avatar_name_and_hash() {
        const UID: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        const ENCODED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let dir =
            std::env::temp_dir().join(format!("litespeak-avatar-info-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        crate::files::AvatarFiles::new(&dir, 1)
            .write(UID, b"picture")
            .expect("avatar fixture");
        let hash = format!("{:x}", md5::compute(b"picture"));

        let world = World::new();
        let (id, database_id) = world.with_state(|state| {
            let (id, database_id) =
                state.add_client(UID.into(), "probe".into(), String::new(), String::new());
            state.database.insert(
                UID.into(),
                crate::store::StoredClient {
                    database_id,
                    uid: UID.into(),
                    nickname: "probe".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            state.promote_to_admin(database_id);
            (id, database_id)
        });
        let dispatcher = Dispatcher::with_files(
            world.clone(),
            ServerConfig::default(),
            dir.clone(),
            crate::transfer::Transfers::new(30033, dir),
        );

        let first =
            |packets: Vec<OutPacket>| String::from_utf8_lossy(packets[0].content()).into_owned();
        // The query shape and the desktop-client shape both carry the fields.
        for viewer in [0, id] {
            let body = first(dispatcher.handle(viewer, format!("clientinfo clid={id}").as_bytes()));
            assert!(
                body.contains(&format!("client_base64HashClientUID={ENCODED}")),
                "clientinfo did not expose the official avatar name: {body}"
            );
            assert!(
                body.contains(&format!("client_flag_avatar={hash}")),
                "clientinfo did not expose the avatar MD5: {body}"
            );
        }
        let body =
            first(dispatcher.handle(0, format!("clientdbinfo cldbid={database_id}").as_bytes()));
        assert!(
            body.contains(&format!("client_base64HashClientUID={ENCODED}")),
            "clientdbinfo did not expose the official avatar name: {body}"
        );
        assert!(
            body.contains(&format!("client_flag_avatar={hash}")),
            "clientdbinfo did not expose the avatar MD5: {body}"
        );

        // A uid that is not a TeamSpeak identity keeps both fields in the row
        // but sends them empty.
        let invalid_id = world.with_state(|state| {
            let (id, _) = state.add_client(
                "not-a-uid".into(),
                "no-avatar".into(),
                String::new(),
                String::new(),
            );
            id
        });
        let body = first(dispatcher.handle(0, format!("clientinfo clid={invalid_id}").as_bytes()));
        assert!(
            body.contains("client_base64HashClientUID connection_"),
            "an invalid uid did not leave the field empty: {body}"
        );
        assert!(
            body.contains("client_flag_avatar client_talk_power"),
            "an invalid uid did not leave the avatar flag empty: {body}"
        );
    }

    /// The official `/avatar_<encoded>` path reaches the target's file for
    /// lookup, download and delete, while a foreign uid is refused for upload.
    #[test]
    fn an_encoded_avatar_path_resolves_the_target_uid() {
        const UID: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        const ENCODED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let dir =
            std::env::temp_dir().join(format!("litespeak-avatar-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let avatars = crate::files::AvatarFiles::new(&dir, 1);
        avatars.write(UID, b"picture").expect("avatar fixture");

        let world = World::new();
        let id = world.with_state(|state| {
            let (id, database_id) =
                state.add_client(UID.into(), "probe".into(), String::new(), String::new());
            state.database.insert(
                UID.into(),
                crate::store::StoredClient {
                    database_id,
                    uid: UID.into(),
                    nickname: "probe".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            state.promote_to_admin(database_id);
            id
        });
        let dispatcher = Dispatcher::with_files(
            world,
            ServerConfig::default(),
            dir.clone(),
            crate::transfer::Transfers::new(30033, dir),
        );

        let first =
            |packets: Vec<OutPacket>| String::from_utf8_lossy(packets[0].content()).into_owned();
        // Lookup and download use the encoded path and report the file's size.
        let body = first(dispatcher.handle(
            0,
            format!("ftgetfileinfo cid=0 cpw= name=/avatar_{ENCODED}").as_bytes(),
        ));
        // A query reply is nameless, so it is only the row itself.
        assert!(body.contains("cid=0"), "{body}");
        assert!(body.contains("size=7"), "{body}");
        assert!(body.contains(&format!("name=avatar_{ENCODED}")), "{body}");
        // The desktop-client shape is a notification.
        let body = first(dispatcher.handle(
            id,
            format!("ftgetfileinfo cid=0 cpw= name=/avatar_{ENCODED}").as_bytes(),
        ));
        assert!(body.contains("notifyfileinfo"), "{body}");
        assert!(body.contains("size=7"), "{body}");

        let body = first(dispatcher.handle(
            0,
            format!("ftinitdownload cid=0 name=/avatar_{ENCODED}").as_bytes(),
        ));
        assert!(body.contains("notifystartdownload"), "{body}");
        assert!(body.contains("ftkey="), "{body}");
        assert!(body.contains("size=7"), "{body}");

        // The uploader may upload its own path ...
        let body = first(dispatcher.handle(
            id,
            format!("ftinitupload cid=0 name=/avatar_{ENCODED} size=1000").as_bytes(),
        ));
        assert!(body.contains("notifystartupload"), "{body}");

        // ... but not claim someone else's, which would overwrite it.
        let other = crate::files::encode_uid("dWlkLTMAAAAAAAAAAAAAAAAAAAA=").expect("encoded");
        let body = first(dispatcher.handle(
            id,
            format!("ftinitupload cid=0 name=/avatar_{other} size=1000").as_bytes(),
        ));
        assert!(body.contains("error id=2048"), "{body}");

        // The uploader's own delete through the encoded path removes the file.
        let body = first(dispatcher.handle(
            id,
            format!("ftdeletefile cid=0 cpw= name=/avatar_{ENCODED}").as_bytes(),
        ));
        assert!(body.contains("error id=0"), "{body}");
        assert_eq!(avatars.read(UID), None, "the encoded delete left the file");

        // A malformed suffix is refused, not searched for in a channel tree.
        let body =
            first(dispatcher.handle(0, b"ftgetfileinfo cid=0 cpw= name=/avatar_not-an-avatar"));
        assert!(body.contains("error id=2048"), "{body}");
    }

    /// An empty channel reports its age in `channellist -secondsempty`, and an
    /// occupied one reports -1.
    #[test]
    fn seconds_empty_reports_channel_age() {
        let world = World::new();
        world.with_state(|state| {
            state
                .empty_since
                .insert(1, time::OffsetDateTime::now_utc().unix_timestamp() - 5);
        });
        let dispatcher = Dispatcher::new(world, ServerConfig::default());
        let reply = dispatcher.handle(0, b"channellist -secondsempty");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        let seconds: i64 = body
            .split("seconds_empty=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("no seconds_empty in {body}"));
        assert!(
            (5..=7).contains(&seconds),
            "an empty channel did not report its age: {seconds} in {body}"
        );
    }

    /// The codec encryption mode decides whether a channel is reported
    /// encrypted.
    #[test]
    fn codec_encryption_mode_reaches_the_channel_reply() {
        let world = World::new();
        // The mode is live state, not the config snapshot the dispatcher was
        // built with; setting it on the world is what a `serveredit` does.
        world.with_state(|state| {
            state.settings.codec_encryption_mode = 2;
            // The client shape is only sent to a real client; id 0 is the
            // query, which gets the stock query columns instead.
            let (_, database_id) =
                state.add_client("a".into(), "a".into(), String::new(), String::new());
            state.promote_to_admin(database_id);
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        let reply = dispatcher.handle(1, b"channelinfo cid=1");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("channel_codec_is_unencrypted=0"),
            "forced encryption still reported the channel unencrypted: {body}"
        );

        let reply = dispatcher.handle(1, b"channellist");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(body.contains("channel_codec_is_unencrypted=0"), "{body}");
    }

    /// `i_group_auto_update_type` and the maximum itself are capped by the
    /// caller's `i_group_auto_update_max_value`; the cap is not lifted by
    /// `b_permission_modify_power_ignore`.
    #[test]
    fn auto_update_values_are_capped_by_the_callers_max_value() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, database_id) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            state.promote_to_admin(database_id);
            // A lower ceiling than the stock 45, so setting 46 is visibly over.
            state
                .server_groups
                .iter_mut()
                .find(|g| g.id == 211)
                .expect("Server Admin")
                .permissions
                .insert(
                    crate::perm::known::i_group_auto_update_max_value(),
                    crate::perm::Grant::allow(10),
                );
            state
                .server_groups
                .iter_mut()
                .find(|g| g.id == 211)
                .expect("Server Admin")
                .permissions
                .insert(
                    crate::world::grant_power_key("i_group_auto_update_max_value")
                        .expect("grant power"),
                    crate::perm::Grant::allow(75),
                );
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        let denied = |command: &str| {
            let reply = dispatcher.handle(id, command.as_bytes());
            let body = String::from_utf8_lossy(reply.last().expect("error").content()).into_owned();
            body.contains("error id=2568")
        };

        // Raising the auto-update class above the ceiling is refused ...
        assert!(denied(
            "servergroupaddperm sgid=212 permsid=i_group_auto_update_type permvalue=46"
        ));
        // ... and the same value at the ceiling is allowed.
        let reply = dispatcher.handle(
            id,
            b"servergroupaddperm sgid=212 permsid=i_group_auto_update_type permvalue=10",
        );
        let body = String::from_utf8_lossy(reply.last().expect("error").content()).into_owned();
        assert!(body.contains("error id=0"), "{body}");

        // The maximum itself cannot be raised above the caller's own.
        assert!(denied(
            "servergroupaddperm sgid=212 permsid=i_group_auto_update_max_value permvalue=46"
        ));
        let reply = dispatcher.handle(
            id,
            b"servergroupaddperm sgid=212 permsid=i_group_auto_update_max_value permvalue=10",
        );
        let body = String::from_utf8_lossy(reply.last().expect("error").content()).into_owned();
        assert!(body.contains("error id=0"), "{body}");
    }

    /// The stock client batches permission edits into one `|`-separated command
    /// and repeats only `permid` in the later parts. Every part has to land; a
    /// handler that reads only the first part replies `ok` and changes one row,
    /// which is the "Apply does nothing" the group editor shows.
    #[test]
    fn a_batched_permission_edit_applies_every_part() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, database_id) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            state.promote_to_admin(database_id);
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        let reply = dispatcher.handle(
            id,
            b"channelgroupaddperm cgid=202 continueonerror \
              permid=181 permvalue=1|permid=204 permvalue=50|permid=200 permvalue=30",
        );
        let body = String::from_utf8_lossy(reply.last().expect("error").content()).into_owned();
        assert!(body.contains("error id=0"), "{body}");

        let grants = world.with_state(|state| {
            let group = state
                .channel_groups
                .iter()
                .find(|g| g.id == 202)
                .expect("guest channel group");
            (
                group
                    .permissions
                    .get(&crate::perm::known::b_client_skip_channelgroup_permissions())
                    .map(|g| g.value),
                group
                    .permissions
                    .get(&crate::perm::known::i_client_move_power())
                    .map(|g| g.value),
                group
                    .permissions
                    .get(&crate::perm::known::i_client_kick_from_channel_power())
                    .map(|g| g.value),
            )
        });
        assert_eq!(
            grants,
            (Some(1), Some(50), Some(30)),
            "a later part of the batch did not land"
        );
    }

    /// A client with the permission can mark itself a priority speaker.
    #[test]
    fn a_priority_speaker_flag_is_stored_and_reported() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            // The flag is gated, so grant the permission first; without it the
            // update is refused (see the test below). The test client is a Guest,
            // and a live client with no database row resolves from its server
            // groups, so the grant goes on the Guest group.
            let permid = crate::perm::known::b_client_is_priority_speaker();
            let guest = state
                .server_groups
                .iter_mut()
                .find(|g| g.id == crate::world::GUEST_SERVER_GROUP)
                .expect("guest group");
            guest
                .permissions
                .insert(permid, crate::perm::Grant::allow(1));
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        dispatcher.handle(id, b"clientupdate clid=1 client_is_priority_speaker=1");

        let stored = world.with_state(|state| state.clients[&id].is_priority_speaker);
        assert!(stored, "the flag was not stored");

        let reply = dispatcher.handle(0, b"clientinfo clid=1");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("client_is_priority_speaker=1"),
            "the flag was not reported: {body}"
        );
    }

    /// A guest cannot make itself a priority speaker.
    ///
    /// The flag exempts it from forced silence, so granting it is an operator
    /// action. A client that sets the field without the permission must be
    /// refused and the flag must stay false.
    #[test]
    fn a_guest_cannot_make_itself_a_priority_speaker() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let reply = dispatcher.handle(id, b"clientupdate clid=1 client_is_priority_speaker=1");
        let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
        assert!(body.contains("id=2568"), "not refused: {body}");
        let stored = world.with_state(|state| state.clients[&id].is_priority_speaker);
        assert!(!stored, "the flag was stored despite the refusal");
    }

    /// A runtime rename becomes the account's new base, so a later reconnect
    /// does not append a suffix to the old assigned name.
    #[test]
    fn a_clientupdate_rename_updates_the_stored_base() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, database_id) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            state.promote_to_admin(database_id);
            state.database.insert(
                "uid".into(),
                crate::store::StoredClient {
                    database_id,
                    uid: "uid".into(),
                    nickname: "probe".into(),
                    base_nickname: "probe".into(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: Vec::new(),
                    channel_group: 0,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let reply = dispatcher.handle(id, b"clientupdate client_nickname=Renamed");
        let body = String::from_utf8_lossy(reply.last().unwrap().content()).into_owned();
        assert!(!body.contains("id=2568"), "the rename was refused: {body}");

        let row = world
            .with_state(|state| state.database.get("uid").cloned())
            .expect("the row");
        assert_eq!(row.nickname, "Renamed");
        assert_eq!(
            row.base_nickname, "Renamed",
            "a runtime rename did not become the new base"
        );
    }

    /// `logview` answers with the lines the server recorded, and a category that
    /// is switched off is not among them.
    #[test]
    fn logview_reports_what_was_recorded() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world, ServerConfig::default());
        // Only channel logging on; a client change must not appear.
        dispatcher.log.set_enabled(crate::log::Enabled {
            channel: true,
            ..crate::log::Enabled::default()
        });

        dispatcher.handle(0, b"channelcreate channel_name=Logged");
        dispatcher.handle(1, b"clientupdate clid=1 client_nickname=x");

        let reply = dispatcher.handle(0, b"logview");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        // The wire escapes spaces and pipes; the text is what matters.
        let unescaped = crate::query::to_command_body(&body);
        assert!(
            unescaped.contains("channel `Logged`"),
            "the channel change was not logged: {unescaped}"
        );
        assert!(
            unescaped.contains("VirtualServerChannel"),
            "the line does not name its category: {unescaped}"
        );
        assert!(
            body.contains("last_pos="),
            "the reply must report how far it read: {body}"
        );

        // Turning the switch off stops further recording.
        dispatcher.log.set_enabled(crate::log::Enabled::default());
        dispatcher.handle(0, b"channelcreate channel_name=Silent");
        let reply = dispatcher.handle(0, b"logview");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            !body.contains("Silent"),
            "a disabled category was still recorded: {body}"
        );
    }

    /// `clientchatclosed` reaches the peer it names, by id or by uid, and a
    /// missing or unknown target is refused rather than silently dropped.
    #[test]
    fn clientchatclosed_is_relayed_to_the_peer() {
        let world = World::new();
        let (sender, peer) = world.with_state(|state| {
            let (a, _) = state.add_client("ua".into(), "a".into(), String::new(), String::new());
            let (b, _) = state.add_client("ub".into(), "b".into(), String::new(), String::new());
            (a, b)
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        world.register(peer, tx);
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        let reply = dispatcher.handle(sender, format!("clientchatclosed clid={peer}").as_bytes());
        let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
        assert!(body.contains("id=0"), "the relay was refused: {body}");

        let packet = rx.try_recv().expect("the peer receives it");
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        assert!(body.starts_with("notifyclientchatclosed"), "got {body}");
        assert!(body.contains(&format!("clid={sender}")), "got {body}");
        assert!(body.contains("cluid=ua"), "got {body}");

        // Naming the peer by uid works too.
        let reply = dispatcher.handle(sender, b"clientchatclosed cluid=ub");
        let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
        assert!(body.contains("id=0"), "the uid form was refused: {body}");
        assert!(rx.try_recv().is_ok(), "the uid form delivered nothing");

        // An unknown target is an error, not a quiet success.
        let reply = dispatcher.handle(sender, b"clientchatclosed clid=999");
        let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
        assert!(
            body.contains("id=512"),
            "an unknown target was accepted: {body}"
        );
    }

    /// `serversnapshotcreate` then `serversnapshotdeploy` restores the layout.
    ///
    /// The two commands are one contract: the `data` a create writes is what a
    /// deploy reads. This builds a server with several channels, snapshots it,
    /// wrecks the layout, deploys, and checks the channels came back — including
    /// names with a space, which exercises the escaping.
    #[test]
    fn a_snapshot_round_trips_through_deploy() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        dispatcher.handle(0, b"serveredit virtualserver_name=Before");
        dispatcher.handle(0, b"channelcreate channel_name=Alpha channel_codec=4");
        dispatcher.handle(0, b"channelcreate channel_name=Two\\sWords");

        let before = world.with_state(|state| {
            state
                .channels
                .values()
                .map(|c| c.name.clone())
                .collect::<Vec<_>>()
        });
        assert!(before.iter().any(|n| n == "Two Words"), "setup: {before:?}");

        let reply = dispatcher.handle(0, b"serversnapshotcreate");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        let data = body
            .split("data=")
            .nth(1)
            .expect("the snapshot is in the reply")
            .trim()
            .to_string();

        // Wreck the layout: delete every non-default channel.
        let ids: Vec<u64> = world.with_state(|state| {
            state
                .channels
                .values()
                .filter(|c| !c.is_default)
                .map(|c| c.id)
                .collect()
        });
        for id in ids {
            dispatcher.handle(0, format!("channeldelete cid={id} force=1").as_bytes());
        }
        assert_eq!(world.with_state(|state| state.channels.len()), 1);

        let reply = dispatcher.handle(0, format!("serversnapshotdeploy data={data}").as_bytes());
        let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
        assert!(body.contains("id=0"), "the deploy was refused: {body}");

        let after = world.with_state(|state| {
            state
                .channels
                .values()
                .map(|c| c.name.clone())
                .collect::<Vec<_>>()
        });
        assert!(
            after.iter().any(|n| n == "Alpha"),
            "Alpha did not return: {after:?}"
        );
        assert!(
            after.iter().any(|n| n == "Two Words"),
            "the escaped name did not return: {after:?}"
        );
        assert_eq!(
            world.with_state(|state| state.name.clone()),
            "Before",
            "the server name was not restored"
        );
    }

    /// Deploying a snapshot onto its own server keeps every channel id.
    ///
    /// Renumbering a channel silently breaks a client holding the old `cid`, so
    /// a restore that does not have to move anything must not move anything —
    /// and must not report a mapping that says it did.
    #[test]
    fn a_snapshot_deploy_keeps_the_ids_when_it_can() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        dispatcher.handle(0, b"channelcreate channel_name=Kept");
        let before = world.with_state(|state| {
            state
                .channels
                .values()
                .map(|c| (c.name.clone(), c.id))
                .collect::<Vec<_>>()
        });

        let reply = dispatcher.handle(0, b"serversnapshotcreate");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        let data =
            crate::query::to_command_body(body.split("data=").nth(1).expect("the snapshot").trim());

        let reply = dispatcher.handle(
            0,
            format!("serversnapshotdeploy -mapping data={data}").as_bytes(),
        );
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            !body.contains("ocid="),
            "an unchanged deploy reported a mapping: {body}"
        );

        let after = world.with_state(|state| {
            state
                .channels
                .values()
                .map(|c| (c.name.clone(), c.id))
                .collect::<Vec<_>>()
        });
        assert_eq!(after, before, "a restore changed channel ids");
    }

    /// Two rows claiming the same id must both survive, with the second moved.
    #[test]
    fn a_snapshot_with_duplicate_ids_keeps_both_channels() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        // A snapshot travels as one escaped value: `\s` for the spaces and
        // `\p` for the row separators, because a literal `|` ends an argument.
        let data = "virtualserver_name=Snap\\svirtualserver_maxclients=32\\svirtualserver_port=9987\\pchannel_name=First\\scid=1\\scpid=0\\schannel_order=0\\schannel_codec=5\\schannel_codec_quality=10\\schannel_flag_permanent=1\\pchannel_name=Second\\scid=1\\scpid=0\\schannel_order=1\\schannel_codec=5\\schannel_codec_quality=10\\schannel_flag_permanent=1";
        dispatcher.handle(0, format!("serversnapshotdeploy data={data}").as_bytes());
        let names = world.with_state(|state| {
            state
                .channels
                .values()
                .map(|c| c.name.clone())
                .collect::<Vec<_>>()
        });
        assert!(names.iter().any(|n| n == "First"), "{names:?}");
        assert!(
            names.iter().any(|n| n == "Second"),
            "the duplicate id dropped a channel: {names:?}"
        );
    }

    /// A guest may not deploy a snapshot, because the docs warn it can be used
    /// to gain privileges.
    #[test]
    fn a_snapshot_deploy_needs_permission() {
        let world = World::new();
        let guest = world.with_state(|state| {
            let (id, _) =
                state.add_client("guest".into(), "guest".into(), String::new(), String::new());
            id
        });
        let dispatcher = Dispatcher::new(world, ServerConfig::default());
        let reply = dispatcher.handle(guest, b"serversnapshotdeploy data=x");
        let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
        assert!(
            body.contains("id=256"),
            "a guest was allowed to deploy a snapshot: {body}"
        );
    }

    /// A deploy without data is refused rather than clearing the server.
    #[test]
    fn a_snapshot_deploy_without_data_is_refused() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let reply = dispatcher.handle(0, b"serversnapshotdeploy");
        let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
        assert!(body.contains("id=1542"), "got {body}");
        assert_eq!(
            world.with_state(|state| state.channels.len()),
            1,
            "a refused deploy changed the layout"
        );
    }

    /// `ftstop` cancels a key, and a second cancel reports the key is gone.
    #[test]
    fn ftstop_cancels_a_pending_transfer() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world, ServerConfig::default());
        let (key, _) = dispatcher
            .transfers
            .open_download(1, 1, String::new(), 1, "/x".into(), 1)
            .expect("a slot");

        let reply = dispatcher.handle(0, format!("ftstop ftkey={key}").as_bytes());
        let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
        assert!(body.contains("id=0"), "the cancel was refused: {body}");
        assert!(
            dispatcher.transfers.list().is_empty(),
            "the slot survived the cancel"
        );

        let reply = dispatcher.handle(0, format!("ftstop ftkey={key}").as_bytes());
        let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
        assert!(body.contains("id=2053"), "a dead key was accepted: {body}");
    }

    /// `clientdblist` pages, and an unpaged reply is capped.
    ///
    /// A reply the client cannot reassemble is fatal to its connection, and this
    /// list grows with every identity the server has ever seen. Paging is what
    /// keeps a long-lived server's reply deliverable; the cap covers a caller
    /// that asks for everything.
    #[test]
    fn clientdblist_pages_and_caps_its_reply() {
        let world = World::new();
        world.with_state(|state| {
            for i in 0..400u64 {
                let uid = format!("uid{i}");
                state.database.insert(
                    uid.clone(),
                    crate::store::StoredClient {
                        database_id: i as i64 + 1,
                        uid,
                        nickname: format!("client{i}"),
                        base_nickname: String::new(),
                        description: String::new(),
                        icon_id: 0,
                        name_phonetic: String::new(),
                        server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                        channel_group: crate::world::GUEST_CHANNEL_GROUP,
                        first_connected: 1,
                        last_connected: 1,
                        total_connections: 1,
                        permissions: Vec::new(),
                    },
                );
            }
        });
        let dispatcher = Dispatcher::new(world, ServerConfig::default());

        let rows = |command: &str| {
            let reply = dispatcher.handle(0, command.as_bytes());
            let body = String::from_utf8_lossy(reply[0].content()).into_owned();
            body.matches("cldbid=").count()
        };

        // Unpaged: capped, not the whole 400.
        let all = rows("clientdblist");
        assert!(all > 0 && all <= 150, "unpaged returned {all} rows");

        // A page is exactly what was asked for.
        assert_eq!(rows("clientdblist start=0 duration=10"), 10);
        assert_eq!(rows("clientdblist start=100 duration=10"), 10);
    }

    /// `channelunsubscribe` confirms with the matching notification.
    #[test]
    fn channelunsubscribe_answers_with_its_notification() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world, ServerConfig::default());
        let reply = dispatcher.handle(0, b"channelunsubscribe cid=1");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(body.starts_with("notifychannelunsubscribed"), "got {body}");
        assert!(body.contains("cid=1"), "got {body}");
    }

    /// `client_talk_request` is stored and reported, and so is the message.
    ///
    /// The client sends this when it asks to speak; it is a statement for the
    /// member list, not a permission the server grants. What the server owes the
    /// client is to keep it and hand it back, which is what a shell shows.
    #[test]
    fn a_talk_power_request_is_stored_and_reported() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        let reply = dispatcher.handle(
            id,
            b"clientupdate clid=1 client_talk_request=1 client_talk_request_msg=please",
        );
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("client_talk_request=1"),
            "the request was not echoed in notifyclientupdated: {body}"
        );

        let stored = world.with_state(|state| {
            (
                state.clients[&id].talk_request,
                state.clients[&id].talk_request_message.clone(),
            )
        });
        assert_eq!(
            stored,
            (true, "please".to_string()),
            "the request was not stored"
        );

        let reply = dispatcher.handle(0, b"clientinfo clid=1");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(body.contains("client_talk_request=1"), "{body}");
        assert!(body.contains("client_talk_request_msg=please"), "{body}");

        // Clearing it works the same way.
        dispatcher.handle(id, b"clientupdate clid=1 client_talk_request=0");
        assert!(!world.with_state(|state| state.clients[&id].talk_request));
    }

    /// `priority_speaker_dimm_modificator` is stored and reported, and the
    /// priority-speaker flag it applies to is relayed.
    ///
    /// The server relays encoded audio, so it cannot scale a speaker's volume —
    /// the *client* applies this factor. What the server owes the client is the
    /// value and the flag; this pins both, so "informational" means "the client
    /// acts on it", not "nobody reads it".
    #[test]
    fn the_priority_speaker_dimm_factor_round_trips() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            // The flag is gated; grant it so the relay half of this test can set
            // it. The permission itself is covered by its own tests.
            let permid = crate::perm::known::b_client_is_priority_speaker();
            let guest = state
                .server_groups
                .iter_mut()
                .find(|g| g.id == crate::world::GUEST_SERVER_GROUP)
                .expect("guest group");
            guest
                .permissions
                .insert(permid, crate::perm::Grant::allow(1));
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        let reply = dispatcher.handle(
            0,
            b"serveredit virtualserver_priority_speaker_dimm_modificator=-12.5",
        );
        let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
        assert!(body.contains("id=0"), "the edit was refused: {body}");

        let reply = dispatcher.handle(0, b"serverinfo");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("virtualserver_priority_speaker_dimm_modificator=-12.5000"),
            "the factor did not come back: {body}"
        );

        // The flag the factor applies to is relayed to the other clients.
        dispatcher.handle(id, b"clientupdate clid=1 client_is_priority_speaker=1");
        let reply = dispatcher.handle(0, b"clientinfo clid=1");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("client_is_priority_speaker=1"),
            "the priority-speaker flag was not reported: {body}"
        );
    }

    /// Every presentation field `serveredit` accepts comes back in
    /// `serverinfo`.
    ///
    /// These are the settings the "informational" list calls presentation-only.
    /// Storing them and never reporting them would be the same defect as not
    /// storing them at all: an operator sets a banner and the client never
    /// learns it. This pins the whole set in one place, so a field added to
    /// `serveredit` and forgotten in `serverinfo` fails here.
    #[test]
    fn presentation_settings_round_trip_through_serverinfo() {
        let world = World::new();
        // An icon has to exist before `serveredit` will name it: the id is a
        // reference into the icon store, not a free number.
        let dir = std::env::temp_dir().join(format!("litespeak-icons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        crate::files::IconFiles::new(&dir, 1)
            .write(12345, b"icon bytes")
            .expect("store the icon");
        let dispatcher = Dispatcher::with_files(
            world,
            ServerConfig::default(),
            dir,
            crate::transfer::Transfers::new(30033, std::path::PathBuf::from("files")),
        );
        dispatcher.handle(
            0,
            b"serveredit virtualserver_hostmessage=Hello virtualserver_hostmessage_mode=3 \
              virtualserver_hostbanner_url=https://example.com/ \
              virtualserver_hostbanner_gfx_url=https://example.com/b.png \
              virtualserver_hostbanner_gfx_interval=5 virtualserver_hostbanner_mode=2 \
              virtualserver_hostbutton_tooltip=Site virtualserver_hostbutton_url=https://example.com/ \
              virtualserver_hostbutton_gfx_url=https://example.com/i.png \
              virtualserver_icon_id=12345 virtualserver_nickname=Nick \
              virtualserver_name_phonetic=phon",
        );

        let reply = dispatcher.handle(0, b"serverinfo");
        // The wire escapes `/` and spaces; the values are what matter.
        let body = crate::query::to_command_body(&String::from_utf8_lossy(reply[0].content()));
        for expected in [
            "virtualserver_hostmessage=Hello",
            "virtualserver_hostmessage_mode=3",
            "virtualserver_hostbanner_url=https://example.com/",
            "virtualserver_hostbanner_gfx_url=https://example.com/b.png",
            "virtualserver_hostbanner_gfx_interval=5",
            "virtualserver_hostbanner_mode=2",
            "virtualserver_hostbutton_tooltip=Site",
            "virtualserver_hostbutton_url=https://example.com/",
            "virtualserver_hostbutton_gfx_url=https://example.com/i.png",
            "virtualserver_icon_id=12345",
            "virtualserver_nickname=Nick",
            "virtualserver_name_phonetic=phon",
        ] {
            assert!(
                body.contains(expected),
                "{expected} did not come back in serverinfo: {body}"
            );
        }
    }

    /// A temporary channel with no explicit delay inherits the server default;
    /// a permanent or semi-permanent one does not. With neither lifetime flag
    /// a create is temporary, which is what a "name only" create sends.
    /// A temporary channel is deleted once it has been empty for its delay; a
    /// semi-permanent one survives being empty.
    #[test]
    fn temporary_channels_are_reaped_and_semi_ones_are_not() {
        let world = World::new();
        world.with_state(|state| {
            let base = state.channels.get(&1).expect("default").clone();
            let mut empty = base.clone();
            empty.id = 2;
            empty.name = "Temp".into();
            empty.is_default = false;
            empty.is_permanent = false;
            empty.is_semi = false;
            empty.delete_delay = 0;
            state.channels.insert(2, empty);

            let mut semi = base.clone();
            semi.id = 3;
            semi.name = "Semi".into();
            semi.is_default = false;
            semi.is_permanent = false;
            semi.is_semi = true;
            state.channels.insert(3, semi);

            let mut occupied = base.clone();
            occupied.id = 4;
            occupied.name = "Occupied".into();
            occupied.is_default = false;
            occupied.is_permanent = false;
            occupied.is_semi = false;
            state.channels.insert(4, occupied);
            state.add_client("u".into(), "u".into(), String::new(), String::new());
            let id = state.clients.keys().next().copied().expect("client");
            state.clients.get_mut(&id).expect("client").channel = 4;
        });

        sweep_temp_channels(&world);
        world.with_state(|state| {
            assert!(
                !state.channels.contains_key(&2),
                "an empty temporary channel survived"
            );
            assert!(
                state.channels.contains_key(&3),
                "a semi-permanent channel was deleted"
            );
            assert!(
                state.channels.contains_key(&4),
                "an occupied temporary channel was deleted"
            );
            assert!(
                !state.empty_since.contains_key(&4),
                "an occupied channel kept its empty clock"
            );
        });
    }

    #[test]
    fn a_temporary_channel_inherits_the_delete_delay_default() {
        let world = World::new();
        world.with_state(|state| {
            state.settings.channel_temp_delete_delay_default = 120;
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        dispatcher.handle(0, b"channelcreate channel_name=Temp");
        dispatcher.handle(
            0,
            b"channelcreate channel_name=Kept channel_flag_permanent=1",
        );
        dispatcher.handle(
            0,
            b"channelcreate channel_name=Semi channel_flag_semi_permanent=1",
        );

        let delays = world.with_state(|state| {
            state
                .channels
                .values()
                .map(|c| (c.name.clone(), c.delete_delay))
                .collect::<Vec<_>>()
        });
        let temp = delays
            .iter()
            .find(|(name, _)| name == "Temp")
            .expect("the temporary channel");
        assert_eq!(temp.1, 120, "the default was not copied");
        let kept = delays
            .iter()
            .find(|(name, _)| name == "Kept")
            .expect("the permanent channel");
        assert_eq!(kept.1, 0, "a permanent channel inherited a delay");
        let semi = delays
            .iter()
            .find(|(name, _)| name == "Semi")
            .expect("the semi-permanent channel");
        assert_eq!(semi.1, 0, "a semi-permanent channel inherited a delay");
    }

    /// The forced-silence flag follows the channel's population and the server
    /// setting, in both replies.
    #[test]
    fn forced_silence_reaches_the_channel_replies() {
        let world = World::new();
        world.with_state(|state| {
            state.settings.min_clients_in_channel_before_forced_silence = 1;
            // Two clients in the default channel is one over the limit of one.
            let (_, database_id) =
                state.add_client("a".into(), "a".into(), String::new(), String::new());
            state.promote_to_admin(database_id);
            state.add_client("b".into(), "b".into(), String::new(), String::new());
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        let reply = dispatcher.handle(0, b"channelinfo cid=1");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("channel_forced_silence=1"),
            "an over-limit channel was not silenced: {body}"
        );

        let reply = dispatcher.handle(1, b"channellist");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(body.contains("channel_forced_silence=1"), "{body}");

        // Raising the limit to 100 (the stock value) clears it.
        world.with_state(|state| {
            state.settings.min_clients_in_channel_before_forced_silence = 100;
        });
        let reply = dispatcher.handle(0, b"channelinfo cid=1");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("channel_forced_silence=0"),
            "a two-person channel was silenced under the stock limit: {body}"
        );
    }

    /// `setconnectioninfo` stores what the client measured, and
    /// `getconnectioninfo` reports it.
    #[test]
    fn connection_info_round_trips_through_the_client_report() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            state.clients.get_mut(&id).unwrap().port = 4242;
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        world.with_state(|state| state.promote_to_admin(1));
        dispatcher.handle(
            id,
            b"setconnectioninfo connection_ping=42.5 connection_ping_deviation=1.25 \
              connection_packets_sent_speech=7 connection_bytes_received_control=99",
        );

        let stats = world.with_state(|state| state.clients[&id].connection.clone());
        assert!((stats.ping - 42.5).abs() < f32::EPSILON, "ping was dropped");
        assert_eq!(stats.packets_sent_speech, 7);
        assert_eq!(stats.bytes_received_control, 99);

        let reply = dispatcher.handle(id, b"getconnectioninfo clid=1");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("connection_ping=43"),
            "the reported ping did not come back as a whole millisecond: {body}"
        );
        assert!(body.contains("connection_packets_sent_speech=7"), "{body}");
        assert!(
            body.contains("connection_client_port=4242"),
            "the peer port was not reported: {body}"
        );
    }

    /// The periodic `connectioninfoautoupdate` carries the client's measured
    /// server-to-client loss and must be stored, not just acknowledged.
    #[test]
    fn connectioninfo_autoupdate_stores_the_client_report() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        world.with_state(|state| state.promote_to_admin(1));
        dispatcher.handle(
            id,
            b"connectioninfoautoupdate connection_server2client_packetloss_speech=0.25 \
              connection_server2client_packetloss_total=0.375",
        );

        let stats = world.with_state(|state| state.clients[&id].connection.clone());
        assert!((stats.packetloss_s2c_speech - 0.25).abs() < f32::EPSILON);
        assert!((stats.packetloss_s2c_total - 0.375).abs() < f32::EPSILON);
        assert_eq!(
            stats.packetloss_c2s_total, 0.0,
            "an autoupdate only reports the client's direction"
        );
    }

    /// Each direction of packet loss has its own source.
    ///
    /// Server→client loss is what the client reported, because only the client
    /// can see gaps in the packets it receives. Client→server loss is measured
    /// by the server's resender, so it must not echo the client's report.
    #[test]
    fn packet_loss_is_reported_per_direction() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        world.with_state(|state| state.promote_to_admin(1));
        dispatcher.handle(
            id,
            b"setconnectioninfo connection_server2client_packetloss_total=0.25 \
              connection_server2client_packetloss_speech=0.125",
        );

        let stats = world.with_state(|state| state.clients[&id].connection.clone());
        assert!((stats.packetloss_s2c_total - 0.25).abs() < f32::EPSILON);
        assert_eq!(
            stats.packetloss_c2s_total, 0.0,
            "the server must not copy the client's report into the other direction"
        );

        let reply = dispatcher.handle(id, b"getconnectioninfo clid=1");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("connection_server2client_packetloss_total=0.2500"),
            "{body}"
        );
        assert!(
            body.contains("connection_client2server_packetloss_total=0.0000"),
            "{body}"
        );
    }

    /// The server-wide totals average the voice clients, not the query ones.
    #[test]
    fn server_wide_stats_average_the_voice_clients() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            let (query, _) =
                state.add_client("query".into(), "query".into(), String::new(), String::new());
            state.clients.get_mut(&query).unwrap().client_type = 1;
            state.clients.get_mut(&query).unwrap().connection.ping = 999.0;
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        world.with_state(|state| state.promote_to_admin(1));
        dispatcher.handle(
            id,
            b"setconnectioninfo connection_ping=40 \
              connection_packets_sent_speech=3 \
              connection_server2client_packetloss_speech=0.1 \
              connection_server2client_packetloss_total=0.2",
        );
        world.with_state(|state| {
            let stats = &mut state.clients.get_mut(&id).unwrap().connection;
            stats.packetloss_c2s_speech = 0.1;
            stats.packetloss_c2s_total = 0.4;
        });

        let reply = dispatcher.handle(id, b"serverinfo");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("virtualserver_total_packetloss_speech=0.1000"),
            "{body}"
        );
        assert!(
            body.contains("virtualserver_total_packetloss_total=0.3000"),
            "the two directions were not averaged: {body}"
        );
        assert!(
            body.contains("virtualserver_total_ping=40.0000"),
            "a query client must not dilute the ping: {body}"
        );

        let reply = dispatcher.handle(id, b"serverrequestconnectioninfo");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(body.contains("connection_packets_sent_total=3"), "{body}");
        assert!(
            body.contains("connection_packetloss_total=0.3000"),
            "{body}"
        );
        assert!(body.contains("connection_ping=40.0000"), "{body}");
    }

    /// A download over the configured quota is refused before a key is issued.
    ///
    /// The upload half was enforced first and the download half was not, so a
    /// server that set `virtualserver_download_quota` accepted any download.
    #[test]
    fn a_download_over_the_quota_is_refused() {
        let dir = std::env::temp_dir().join(format!("litespeak-dlquota-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let channel_dir = dir.join("virtualserver_1").join("channel_1");
        std::fs::create_dir_all(&channel_dir).expect("dir");
        std::fs::write(channel_dir.join("big.bin"), b"0123456789").expect("file");
        std::fs::write(channel_dir.join("small.bin"), b"01").expect("file");

        let world = World::new();
        world.with_state(|state| {
            state.settings.download_quota = 10;
            state.bytes_downloaded = 8;
        });
        let dispatcher = Dispatcher::with_files(
            world.clone(),
            ServerConfig::default(),
            dir.clone(),
            crate::transfer::Transfers::new(30033, dir),
        );

        // 8 + 10 is over 10.
        let reply = dispatcher.handle(0, b"ftinitdownload cid=1 name=big.bin");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("quota"),
            "an over-quota download was accepted: {body}"
        );

        // 8 + 2 fits.
        let reply = dispatcher.handle(0, b"ftinitdownload cid=1 name=small.bin");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.starts_with("notifystartdownload"),
            "a within-quota download was refused: {body}"
        );
    }

    /// Complaints accumulate into an automatic ban at the configured count.
    #[test]
    fn complaints_autoban_at_the_threshold() {
        let world = World::new();
        world.with_state(|state| {
            state.settings.complain_autoban_count = 2;
            state.settings.complain_autoban_time = 60;
            state.settings.complain_remove_time = 3600;
            // The target and an admin to file the complaints.
            for (database_id, uid, nickname) in [(1, "target", "victim"), (2, "admin", "admin")] {
                state.database.insert(
                    uid.into(),
                    crate::store::StoredClient {
                        database_id,
                        uid: uid.into(),
                        nickname: nickname.into(),
                        base_nickname: String::new(),
                        description: String::new(),
                        icon_id: 0,
                        name_phonetic: String::new(),
                        server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                        channel_group: crate::world::GUEST_CHANNEL_GROUP,
                        first_connected: 0,
                        last_connected: 0,
                        total_connections: 1,
                        permissions: Vec::new(),
                    },
                );
                state.add_client(uid.into(), nickname.into(), String::new(), String::new());
            }
            for client in state.clients.values_mut() {
                if client.uid == "admin" {
                    client.database_id = 2;
                } else {
                    client.database_id = 1;
                }
            }
            // Filing a complaint is a power a Guest does not hold.
            state.promote_to_admin(2);
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let admin_id = world.with_state(|state| {
            state
                .clients
                .values()
                .find(|c| c.uid == "admin")
                .map(|c| c.id)
                .expect("admin")
        });

        dispatcher.handle(admin_id, b"complainadd tcldbid=1 message=one");
        assert!(world.with_state(|state| state.bans.is_empty()));
        dispatcher.handle(admin_id, b"complainadd tcldbid=1 message=two");

        let bans = world.with_state(|state| state.bans.clone());
        assert_eq!(bans.len(), 1, "the autoban did not fire");
        assert_eq!(bans[0].uid, "target");
        assert!(bans[0].expires_at > 0, "the autoban was permanent");
        // The complaints were cleared with the ban.
        assert!(world.with_state(|state| state.complaints.is_empty()));
    }

    /// `clientdbedit` stores the icon and phonetic name it declares.
    #[test]
    fn clientdbedit_stores_icon_and_phonetic_name() {
        let world = World::new();
        world.with_state(|state| {
            state.database.insert(
                "uid".into(),
                crate::store::StoredClient {
                    database_id: 1,
                    uid: "uid".into(),
                    nickname: "probe".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        dispatcher.handle(
            0,
            b"clientdbedit cldbid=1 client_icon_id=1234 client_nickname_phonetic=probeh",
        );

        let row = world
            .with_state(|state| state.database.get("uid").cloned())
            .expect("row");
        assert_eq!(row.icon_id, 1234, "the icon id was dropped");
        assert_eq!(row.name_phonetic, "probeh", "the phonetic name was dropped");
    }

    /// Adding a client to a group tells that client.
    #[test]
    fn servergroupaddclient_tells_the_client() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, database_id) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            state.database.insert(
                "uid".into(),
                crate::store::StoredClient {
                    database_id,
                    uid: "uid".into(),
                    nickname: "probe".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            state.clients.get_mut(&id).expect("client").database_id = database_id;
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        // A registered peer, so `send_to` has somewhere to deliver.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        world.register(id, tx);

        // Adding a client to a group is now gated on the member-add power and the
        // caller's permission-modify power; give the caller both.
        let caller = world.with_state(|state| {
            let (caller, database_id) = state.add_client(
                "caller".into(),
                "caller".into(),
                String::new(),
                String::new(),
            );
            state.database.insert(
                "caller".into(),
                crate::store::StoredClient {
                    database_id,
                    uid: "caller".into(),
                    nickname: "caller".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::SERVER_ADMIN_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            state.promote_to_admin(database_id);
            caller
        });

        dispatcher.handle(caller, b"servergroupaddclient sgid=211 cldbid=1");

        // The notification is delivered through the world, not the reply.
        let packet = rx.try_recv().expect("the client was told");
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        assert!(body.starts_with("notifyclientupdated"), "{body}");
        assert!(
            body.contains("client_servergroups=213,211"),
            "the notification did not carry the new group: {body}"
        );
    }

    /// Redeeming a token announces the new groups to the connected client.
    #[test]
    fn tokenuse_tells_the_client_about_its_new_groups() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, database_id) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            state.database.insert(
                "uid".into(),
                crate::store::StoredClient {
                    database_id,
                    uid: "uid".into(),
                    nickname: "probe".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            state.clients.get_mut(&id).expect("client").database_id = database_id;
            state.tokens.push(crate::store::StoredToken {
                token: "key".into(),
                description: String::new(),
                group: 10,
                channel_group: 0,
                channel: 0,
                token_type: 0,
                created_at: 0,
                uses_left: 1,
            });
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let packets = dispatcher.handle(id, b"tokenuse token=key");
        let bodies: Vec<String> = packets
            .iter()
            .map(|p| String::from_utf8_lossy(p.content()).into_owned())
            .collect();
        assert!(
            bodies.iter().any(|b| b.starts_with("notifytokenused")),
            "no `notifytokenused`: {bodies:?}"
        );
        // The client's own view of its groups is updated too.
        let updated = world.with_state(|state| state.clients[&id].server_groups.clone());
        assert!(updated.contains(&10));
    }

    /// `complaindel` removes one complaint and `complaindelall` removes them
    /// all; neither may widen into the other.
    #[test]
    fn complaint_deletes_are_scoped() {
        let world = World::new();
        world.with_state(|state| {
            state.complaints.push(crate::world::Complaint {
                target: 7,
                target_name: "target".into(),
                from: 2,
                from_name: "a".into(),
                message: "one".into(),
                timestamp: 1,
            });
            state.complaints.push(crate::world::Complaint {
                target: 7,
                target_name: "target".into(),
                from: 3,
                from_name: "b".into(),
                message: "two".into(),
                timestamp: 2,
            });
            state.complaints.push(crate::world::Complaint {
                target: 8,
                target_name: "other".into(),
                from: 2,
                from_name: "a".into(),
                message: "three".into(),
                timestamp: 3,
            });
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        // No ids: refused, and nothing is deleted.
        let reply = dispatcher.handle(0, b"complaindel");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("missing"),
            "an empty delete was accepted: {body}"
        );
        assert_eq!(world.with_state(|state| state.complaints.len()), 3);

        // One target, one author: exactly that row.
        dispatcher.handle(0, b"complaindel tcldbid=7 fcldbid=2");
        let left = world.with_state(|state| {
            state
                .complaints
                .iter()
                .map(|c| (c.target, c.from))
                .collect::<Vec<_>>()
        });
        assert_eq!(left, vec![(7, 3), (8, 2)]);

        // `delall` for one target removes both of its complaints, not the third.
        dispatcher.handle(0, b"complaindelall tcldbid=7");
        let left = world.with_state(|state| {
            state
                .complaints
                .iter()
                .map(|c| (c.target, c.from))
                .collect::<Vec<_>>()
        });
        assert_eq!(left, vec![(8, 2)]);
    }

    /// `messageadd` bumps the recipient's unread count, and the flag lowers it.
    #[test]
    fn an_offline_message_updates_the_unread_count() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        // `messageadd` is a database write; a Guest may not make one.
        world.with_state(|state| state.promote_to_admin(1));

        let reply = dispatcher.handle(1, b"messageadd cluid=uid subject=s message=m");
        let message_id = String::from_utf8_lossy(reply[0].content())
            .split("msgid=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|id| id.parse::<u64>().ok())
            .expect("the reply names the message id");

        let unread = world.with_state(|state| state.clients[&id].unread_messages);
        assert_eq!(unread, 1, "the unread count was not bumped");

        // Marking it read lowers the count again.
        dispatcher.handle(
            1,
            format!("messageupdateflag msgid={message_id} flag=1").as_bytes(),
        );
        let unread = world.with_state(|state| state.clients[&id].unread_messages);
        assert_eq!(unread, 0, "marking a message read did not lower the count");
    }

    /// `messageadd` refuses a message with no recipient.
    #[test]
    fn an_offline_message_needs_a_recipient() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let reply = dispatcher.handle(0, b"messageadd subject=s message=m");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("missing"),
            "a message with no uid was stored: {body}"
        );
        let stored = world.with_state(|state| state.messages.len());
        assert_eq!(stored, 0);
    }

    /// Deleting a group that still has members needs `force`.
    #[test]
    fn servergroupdel_refuses_a_group_with_members() {
        let world = World::new();
        world.with_state(|state| {
            state.database.insert(
                "uid".into(),
                crate::store::StoredClient {
                    database_id: 1,
                    uid: "uid".into(),
                    nickname: "probe".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        // Make a group, put the client in it, then try to delete it.
        dispatcher.handle(0, b"servergroupadd name=Members");
        let group = world.with_state(|state| {
            state
                .server_groups
                .iter()
                .find(|g| g.name == "Members")
                .map(|g| g.id)
        });
        let group = group.expect("the group was created");
        dispatcher.handle(
            0,
            format!("servergroupaddclient sgid={group} cldbid=1").as_bytes(),
        );

        let reply = dispatcher.handle(0, format!("servergroupdel sgid={group}").as_bytes());
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("group\\sis\\snot\\sempty"),
            "deleting an occupied group was allowed: {body}"
        );

        let reply = dispatcher.handle(0, format!("servergroupdel sgid={group} force=1").as_bytes());
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            !body.contains("not\\sempty"),
            "the forced delete was still refused: {body}"
        );
        let gone = world.with_state(|state| !state.server_groups.iter().any(|g| g.id == group));
        assert!(gone, "the forced delete did not remove the group");
    }

    /// Adding a client to a group that does not exist is refused.
    ///
    /// Accepting it would leave a dangling id on the row that the permission
    /// resolver silently ignores — the client looks like a member and holds
    /// nothing.
    #[test]
    fn servergroupaddclient_refuses_an_unknown_group() {
        let world = World::new();
        world.with_state(|state| {
            state.database.insert(
                "uid".into(),
                crate::store::StoredClient {
                    database_id: 1,
                    uid: "uid".into(),
                    nickname: "probe".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        let reply = dispatcher.handle(0, b"servergroupaddclient sgid=4242 cldbid=1");
        let body = String::from_utf8_lossy(reply[0].content()).into_owned();
        assert!(
            body.contains("invalid\\sgroup\\sID"),
            "the unknown group was accepted: {body}"
        );
        let groups = world.with_state(|state| {
            state
                .database
                .values()
                .next()
                .map(|row| row.server_groups.clone())
                .unwrap_or_default()
        });
        assert!(
            !groups.contains(&4242),
            "a dangling group id was written to the row"
        );
    }

    /// `servergroupcopy` honours `type` and `tsgid`.
    #[test]
    fn servergroupcopy_respects_type_and_target() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

        // Copy the Guest group (8) as a query group (type 2).
        dispatcher.handle(0, b"servergroupcopy ssgid=213 tsgid=0 name=Copied type=2");
        let copied = world.with_state(|state| {
            state
                .server_groups
                .iter()
                .find(|g| g.name == "Copied")
                .cloned()
        });
        let copied = copied.expect("the copy was made");
        assert_eq!(copied.kind, 2, "the copy ignored `type`");

        // Copy onto an existing group instead of creating one.
        let before = world.with_state(|state| state.server_groups.len());
        dispatcher.handle(
            0,
            format!("servergroupcopy ssgid=213 tsgid={} name=Renamed", copied.id).as_bytes(),
        );
        let after = world.with_state(|state| state.server_groups.len());
        assert_eq!(after, before, "an overwrite created a second group");
        let renamed = world.with_state(|state| {
            state
                .server_groups
                .iter()
                .find(|g| g.id == copied.id)
                .map(|g| g.name.clone())
        });
        assert_eq!(renamed.as_deref(), Some("Renamed"));
    }

    /// `servergroupadd type=` sets the group kind.
    #[test]
    fn servergroupadd_respects_the_group_type() {
        let world = World::new();
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        dispatcher.handle(0, b"servergroupadd name=Query type=2");
        let kind = world.with_state(|state| {
            state
                .server_groups
                .iter()
                .find(|g| g.name == "Query")
                .map(|g| g.kind)
        });
        assert_eq!(kind, Some(2));
    }

    /// `banclient` records the address, so the ban cannot be evaded with a new
    /// identity.
    #[test]
    fn banclient_records_the_address() {
        let world = World::new();
        let id = world.with_state(|state| {
            let (id, database_id) =
                state.add_client("uid".into(), "victim".into(), String::new(), String::new());
            state.clients.get_mut(&id).expect("client").database_id = database_id;
            state.clients.get_mut(&id).expect("client").ip = "10.0.0.7".into();
            // The caller needs the ban power to reach the handler.
            state.database.insert(
                "admin".into(),
                crate::store::StoredClient {
                    database_id: 99,
                    uid: "admin".into(),
                    nickname: "admin".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::SERVER_ADMIN_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: Vec::new(),
                },
            );
            let (admin, _) =
                state.add_client("admin".into(), "admin".into(), String::new(), String::new());
            state.clients.get_mut(&admin).expect("client").database_id = 99;
            id
        });
        let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());
        dispatcher.handle(2, format!("banclient clid={id}").as_bytes());

        let ban = world
            .with_state(|state| state.bans.first().cloned())
            .expect("a ban was recorded");
        assert_eq!(ban.ip, "10.0.0.7", "the ban recorded no address");
        assert_eq!(ban.uid, "uid");
        assert!(
            world.with_state(|state| state.is_banned("other", "10.0.0.7", "sneaky")),
            "a new identity from the banned address is not refused"
        );
    }

    /// `serveredit sid=` edits the named server, not the caller's.
    #[test]
    fn serveredit_with_a_sid_edits_the_other_server() {
        let stored = crate::store::Stored::fresh(9987);
        let registry = crate::registry::Registry::with_initial(stored);
        let default = registry.default_server().expect("one server");
        let first_world = default.world.clone();
        // A client with the edit permission, so the command is not refused
        // before it runs.
        first_world.with_state(|state| {
            // A database row is what carries the groups the permission check
            // reads; `add_client` alone gives a connection with no row and so no
            // permissions.
            let database_id = state.next_database_id;
            state.database.insert(
                "admin-uid".into(),
                crate::store::StoredClient {
                    database_id,
                    uid: "admin-uid".into(),
                    nickname: "admin".into(),
                    base_nickname: String::new(),
                    description: String::new(),
                    icon_id: 0,
                    name_phonetic: String::new(),
                    server_groups: vec![crate::world::GUEST_SERVER_GROUP],
                    channel_group: crate::world::GUEST_CHANNEL_GROUP,
                    first_connected: 0,
                    last_connected: 0,
                    total_connections: 1,
                    permissions: vec![(
                        crate::perm::known::b_virtualserver_create(),
                        1,
                        false,
                        false,
                    )],
                },
            );
            state.promote_to_admin(database_id);
            let (id, _) = state.add_client(
                "admin-uid".into(),
                "admin".into(),
                String::new(),
                String::new(),
            );
            state.clients.get_mut(&id).expect("client").database_id = database_id;
        });
        let dispatcher = Dispatcher::for_server(
            registry.clone(),
            default.id,
            first_world.clone(),
            ServerConfig::default(),
            std::path::PathBuf::from("files"),
            crate::transfer::Transfers::new(30033, std::path::PathBuf::from("files")),
        );

        // Create a second server and rename it by sid.
        dispatcher.handle(1, b"servercreate virtualserver_name=Second");
        dispatcher.handle(1, b"serveredit sid=2 virtualserver_name=Renamed");

        let second = registry.get(2).expect("the second server");
        let second_name = second.world.with_state(|state| state.name.clone());
        assert_eq!(second_name, "Renamed", "the second server was not renamed");

        // The first server is untouched.
        let first_name = first_world.with_state(|state| state.name.clone());
        assert_eq!(first_name, "litespeak", "the first server changed too");

        // An id no server has is refused rather than silently editing the
        // caller's server.
        let refused = dispatcher.handle(1, b"serveredit sid=99 virtualserver_name=X");
        let body = String::from_utf8_lossy(refused[0].content()).into_owned();
        assert!(body.contains("invalid\\sserverID"), "got {body}");
        assert_eq!(
            first_world.with_state(|state| state.name.clone()),
            "litespeak",
            "a refused edit must not touch the caller's server"
        );
    }

    /// A plugin command reaches the clients it names, with the invoker's identity.
    #[test]
    fn a_plugin_command_is_relayed_to_its_targets() {
        let world = World::new();
        world.with_state(|state| {
            state.add_client("a".into(), "sender".into(), String::new(), String::new());
            state.add_client("b".into(), "target".into(), String::new(), String::new());
            state.add_client("c".into(), "other".into(), String::new(), String::new());
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        world.register(2, tx);
        let (other_tx, mut other_rx) = tokio::sync::mpsc::unbounded_channel();
        world.register(3, other_tx);
        let dispatcher = Dispatcher::new(world, ServerConfig::default());

        // `targetmode=2` names the clients; `target` is the id list.
        dispatcher.handle(1, b"plugincmd name=ping data=hi targetmode=2 target=2");

        let packet = rx.try_recv().expect("the named client receives it");
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        assert!(body.starts_with("notifyplugincmd "), "got {body}");
        assert!(body.contains("name=ping"), "got {body}");
        assert!(body.contains("data=hi"), "got {body}");
        assert!(body.contains("invokername=sender"), "got {body}");
        assert!(
            other_rx.try_recv().is_err(),
            "a client the command did not name must not receive it"
        );
    }
}
