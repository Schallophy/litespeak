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

mod channels;
mod clients;
mod custom;
mod files;
mod groups;
mod messages;
mod perms;
mod server;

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
    pub(super) fn server_edit_permission(name: &[u8]) -> Option<u32> {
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
    pub(super) fn codec_create_permission(codec: u32) -> Option<u32> {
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
    pub(super) fn channel_create_permission(name: &[u8]) -> Option<u32> {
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
    pub(super) fn channel_field_permission(name: &[u8]) -> Option<u32> {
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
    pub(super) fn client_field_permission(name: &[u8]) -> Option<u32> {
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
    pub(super) fn create_field_matters(command: &Command, name: &str) -> bool {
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

    pub(super) fn field_permissions(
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
    pub(super) fn field_refusal(&self, client_id: u16, command: &Command) -> Option<(u32, String)> {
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
    pub(super) fn codec_encryption_mode(&self) -> u32 {
        self.world
            .with_state(|state| state.settings.codec_encryption_mode)
    }

    /// Seconds this virtual server has been running, as `virtualserver_uptime`.
    pub(super) fn uptime(&self) -> i64 {
        (time::OffsetDateTime::now_utc().unix_timestamp() - self.config.started_at).max(0)
    }

    pub(super) fn permits(&self, client_id: u16, permid: u32) -> bool {
        client_id == 0
            || self
                .world
                .with_state(|state| state.client_allows(client_id, permid))
    }

    /// The tier check for editing a channel's permissions.
    ///
    /// `permissiondoc.txt` Tier 3: the caller's `i_channel_permission_modify_power`
    /// must meet the channel's `i_channel_needed_permission_modify_power`.
    pub(super) fn channel_perm_tier_refusal(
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
    pub(super) fn membership_refusal(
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
    pub(super) fn grant_refusal(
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
    pub(super) fn group_edit_refusal(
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
    pub(super) fn channel_group_edit_refusal(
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

    pub(super) fn group_tier_refusal(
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
    pub(super) fn ft_gate(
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
    pub(super) fn ft_channel_open(&self, client_id: u16, channel: u64, given: &str) -> bool {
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
    pub(super) fn targets_self(
        state: &crate::world::State,
        client_id: u16,
        command: &Command,
    ) -> bool {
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

    pub(super) fn required_permission(&self, client_id: u16, command: &Command) -> Option<u32> {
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
    pub(super) fn dispatch(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn whoami(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn needed_permissions(&self, client_id: u16) -> Option<OutPacket> {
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

    /// `banadd` — add a ban on an ip, a uid, or both.
    /// The caller's database id, or 0 for the query / an unknown client.
    pub(super) fn caller_database_id(&self, client_id: u16) -> i64 {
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
    pub(super) fn query_account_database_id(&self) -> Option<i64> {
        self.world.with_state(|state| {
            state
                .database
                .values()
                .find(|row| row.uid == "serveradmin")
                .map(|row| row.database_id)
        })
    }

    /// The caller's uid, or empty when it is not a live client (the query).
    pub(super) fn caller_uid(&self, client_id: u16) -> String {
        self.world
            .with_state(|state| state.clients.get(&client_id).map(|c| c.uid.clone()))
            .unwrap_or_default()
    }

    /// An optional text argument: `None` when it was not sent.
    ///
    /// `Command::text` returns an empty string for an absent argument, which is
    /// wrong for a setting: an absent property must stay as it was, while a
    /// property sent as empty must clear the value.
    pub(super) fn optional_text(command: &Command, name: &str) -> Option<String> {
        command
            .get(name)
            .map(|v| String::from_utf8_lossy(v).into_owned())
    }

    /// The nickname and uid of a client, for invoker fields.
    pub(super) fn invoker(&self, client_id: u16) -> (String, String) {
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
