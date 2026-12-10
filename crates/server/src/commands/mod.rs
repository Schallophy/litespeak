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

mod bans;
mod channels;
mod clients;
mod files;
mod grants;
mod groups;
mod messages;
mod myts;
mod server;
mod tokens;
mod views;
use views::*;
pub(crate) use views::{channel_created_packet, write_channel_list_part};
pub use views::{
    client_enter_view, client_enter_view_with_avatar, client_left_view, join, random_token,
    sweep_temp_channels,
};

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
        if command.get("client_description").is_some() {
            let own = self
                .world
                .with_state(|state| Self::targets_self(state, client_id, command));
            let permid = if own {
                crate::perm::known::b_client_modify_own_description()
            } else {
                crate::perm::known::b_client_modify_description()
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
    /// compared the same way as the client powers: strictly, and against the
    /// *file server's* needed power, which is a virtual-server permission rather
    /// than a per-client one. A caller whose power does not exceed it is refused
    /// with the power it lacks, so the client sees which permission to ask for.
    fn ft_gate(&self, client_id: u16, power: u32, needed: u32, out: &mut Vec<OutPacket>) -> bool {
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
        // File transfer needs the power to be *granted*, not merely to reach the
        // threshold. A stock Guest holds no `i_ft_file_upload_power` at all
        // (resolves to 0) and a real 3.13.9 refuses it an upload even though the
        // needed power is also 0 — so presence is part of the rule here. The
        // comparison then follows the documented "equal or greater" on top.
        if caller >= 1 && caller >= threshold {
            return true;
        }
        out.push(missing_permission_packet(power, ""));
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
            b"channeledit" => known::i_channel_modify_power(),
            b"channeldelete" => known::b_channel_delete_permanent(),
            b"channelmove" => known::i_channel_modify_power(),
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
            b"clientedit" => known::b_client_modify_dbproperties(),
            b"clientdbedit" => known::b_client_modify_dbproperties(),
            b"clientdbdelete" => known::b_client_delete_dbproperties(),
            b"setclientchannelgroup" => known::i_client_permission_modify_power(),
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
            b"complainadd" => known::i_client_complain_power(),
            // `complaindel` splits own-vs-any in the handler.
            b"complaindelall" => known::b_client_complain_delete(),
            b"complainlist" => known::b_client_complain_list(),

            // ---- Messages ----
            b"sendtextmessage" => {
                // The target decides the permission: server-wide chat, channel
                // chat, or a private message each have their own.
                match command.number::<u32>("targetmode") {
                    Some(3) => known::b_client_server_textmessage_send(),
                    Some(1) => known::i_client_private_textmessage_power(),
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
            b"permidgetbyname" | b"permidbyname" => known::b_serverinstance_permission_find(),
            b"permfind" => known::b_virtualserver_permission_find(),
            b"serverrequestconnectioninfo" | b"getconnectioninfo" => {
                known::b_virtualserver_connectioninfo_view()
            }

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
            b"servergroupclientlist" => known::b_virtualserver_servergroup_client_list(),
            b"channelgroupclientlist" => known::b_virtualserver_channelgroup_client_list(),
            b"servergrouplist" => known::b_virtualserver_servergroup_list(),
            b"channelgrouplist" => known::b_virtualserver_channelgroup_list(),
            b"channelinfo" => known::b_channel_info_view(),
            b"clientinfo" => known::b_client_info_view(),
            //
            // `client_info` additionally hides a peer's address from a caller
            // without `b_client_remoteaddress_view`, which is a field rule the
            // handler applies on top of the list permission above.

            // ---- Permission lists ----
            // `servergrouppermlist` and the batch auto-update verbs share the
            // server-group permission-list right. (The query documentation names
            // `b_permission_modify_power_ignore` for the batch form, but that is
            // an Admin Server Query grant this single-admin server does not give
            // its voice admins; using it here would lock them out of a verb they
            // can otherwise reach.)
            b"servergrouppermlist" | b"servergroupautoaddperm" | b"servergroupautodelperm" => {
                known::b_virtualserver_servergroup_permission_list()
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

#[cfg(test)]
mod tests;
