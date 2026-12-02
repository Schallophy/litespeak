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

use std::collections::BTreeMap;
use std::sync::Arc;

use tsproto_packets::commands::{CommandItem, CommandParser};
use tsproto_packets::packets::{OutCommand, OutPacket};
use tsproto_types::crypto::EccKeyPrivP256;

use crate::wire::{command as new_command, nameless, WriteArg};
use crate::world::{Channel, Client, Group, State, World};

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
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: "litespeak".to_string(),
            welcome_message: String::new(),
            port: 9987,
            max_clients: 32,
            identity: EccKeyPrivP256::create(),
        }
    }
}

/// Handles commands for one server instance.
pub struct Dispatcher {
    pub world: Arc<World>,
    pub config: ServerConfig,
}

/// A command body, split into its name and its arguments.
///
/// Values are kept raw: an argument may be a number, a flag with no value, or
/// text that the parser already unescaped, and only the handler knows which it
/// is expecting.
pub struct Command<'a> {
    pub name: &'a [u8],
    pub args: Vec<(&'a [u8], &'a [u8])>,
}

impl<'a> Command<'a> {
    pub fn parse(content: &'a [u8]) -> Self {
        let (name, mut items) = CommandParser::new(content);
        let mut args = Vec::new();
        for item in &mut items {
            if let CommandItem::Argument(arg) = item {
                args.push((arg.name(), arg.value().get_raw()));
            }
        }
        Self { name, args }
    }

    pub fn get(&self, name: &str) -> Option<&'a [u8]> {
        self.args
            .iter()
            .find(|(k, _)| *k == name.as_bytes())
            .map(|(_, v)| *v)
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
}

impl Dispatcher {
    pub fn new(world: Arc<World>, config: ServerConfig) -> Self {
        Self { world, config }
    }

    /// Handles one command and returns the packets to send back to its sender.
    ///
    /// Broadcasts are sent from here through the world; the returned packets are
    /// only for the client that asked.
    pub fn handle(&self, client_id: u16, content: &[u8]) -> Vec<OutPacket> {
        let command = Command::parse(content);
        let return_code = command.text("return_code");

        let mut out = Vec::new();
        let result = self.dispatch(client_id, &command, &mut out);

        out.push(error_packet(result, &return_code));
        out
    }

    /// Returns the error code the command ended with, `0` meaning success.
    fn dispatch(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        match command.name {
            b"clientinit" => 0, // answered during the handshake
            b"whoami" => self.whoami(client_id, out),
            b"clientlist" => self.client_list(out),
            b"channellist" => self.channel_list(out),
            b"channelinfo" => self.channel_info(client_id, command, out),
            b"clientinfo" => self.client_info(command, out),
            b"serverinfo" => self.server_info(out),
            b"servervariables" => self.server_info(out),
            b"servergrouplist" => self.server_group_list(out),
            b"channelgrouplist" => self.channel_group_list(out),
            b"clientupdate" => self.client_update(client_id, command, out),
            b"clientmove" => self.client_move(client_id, command, out),
            b"channelcreate" => self.channel_create(client_id, command, out),
            b"channeledit" => self.channel_edit(client_id, command, out),
            b"channeldelete" => self.channel_delete(client_id, command, out),
            b"channelsubscribe" | b"channelsubscribeall" => self.subscribe(command, out),
            b"channelunsubscribe" | b"channelunsubscribeall" => 0,
            b"clientdbinfo" => self.client_db_info(command, out),
            b"clientgetdbidfromuid" => self.client_db_id_from_uid(command, out),
            b"clientgetids" => self.client_ids_from_uid(command, out),
            b"clientgetnamefromdbid" => self.client_name_from_db_id(command, out),
            b"serverlist" => self.server_list(out),
            b"sendtextmessage" => self.send_text(client_id, command, out),
            b"clientfind" => self.client_find(command, out),
            b"channelfind" => self.channel_find(command, out),
            b"complainlist" => 0,
            b"banlist" => 0,
            b"bindinglist" => 0,
            b"quit" => 0,
            _ => ERROR_COMMAND_NOT_FOUND,
        }
    }

    fn whoami(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
        let (client, channel) = self.world.with_state(|state| {
            let client = state.clients.get(&client_id).cloned();
            let channel = client.as_ref().map(|c| c.channel);
            (client, channel)
        });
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
        cmd.arg("virtualserver_id", 1);
        cmd.arg(
            "virtualserver_unique_identifier",
            self.config.identity.to_pub().get_uid(),
        );
        cmd.arg("virtualserver_port", self.config.port);
        cmd.arg("virtualserver_status", "online");
        cmd.arg("client_unique_identifier", &client.uid);
        cmd.arg("client_type", client.client_type);
        let _ = channel;
        out.push(cmd.into_packet());
        0
    }

    fn client_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let clients = self
            .world
            .with_state(|state| state.clients.values().cloned().collect::<Vec<_>>());
        if clients.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }

        let mut cmd = nameless();
        for (i, client) in clients.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            write_client_list_part(&mut cmd, client);
        }
        out.push(cmd.into_packet());
        0
    }

    fn channel_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let (channels, counts) = self.world.with_state(|state| {
            let counts: BTreeMap<u64, u32> =
                state.clients.values().fold(BTreeMap::new(), |mut acc, c| {
                    *acc.entry(c.channel).or_insert(0) += 1;
                    acc
                });
            (state.channels.values().cloned().collect::<Vec<_>>(), counts)
        });
        if channels.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }

        let mut cmd = new_command("channellist");
        for (i, channel) in channels.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            write_channel_list_part(
                &mut cmd,
                channel,
                counts.get(&channel.id).copied().unwrap_or(0),
            );
        }
        out.push(cmd.into_packet());
        0
    }

    fn channel_info(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(channel_id) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        let channel = self
            .world
            .with_state(|state| state.channels.get(&channel_id).cloned());
        let Some(channel) = channel else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        let _ = client_id;

        let mut cmd = nameless();
        write_channel_info_part(&mut cmd, &channel);
        out.push(cmd.into_packet());
        0
    }

    fn client_info(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(client_id) = command.number::<u16>("clid") else {
            return ERROR_CLIENT_INVALID_ID;
        };
        let client = self
            .world
            .with_state(|state| state.clients.get(&client_id).cloned());
        let Some(client) = client else {
            return ERROR_CLIENT_INVALID_ID;
        };

        let mut cmd = nameless();
        write_client_info_part(&mut cmd, &client);
        out.push(cmd.into_packet());
        0
    }

    fn server_info(&self, out: &mut Vec<OutPacket>) -> u32 {
        let (clients_online, channels_online, created) = self.world.with_state(|state| {
            let created = state
                .channels
                .get(&crate::world::DEFAULT_CHANNEL)
                .map(|c| c.created_at)
                .unwrap_or(0);
            (
                state.clients.len() as u32,
                state.channels.len() as u32,
                created,
            )
        });

        let mut cmd = nameless();
        cmd.arg("virtualserver_name", &self.config.name);
        cmd.arg("virtualserver_welcomemessage", &self.config.welcome_message);
        cmd.arg("virtualserver_platform", std::env::consts::OS);
        cmd.arg("virtualserver_version", env!("CARGO_PKG_VERSION"));
        cmd.arg("virtualserver_maxclients", self.config.max_clients);
        cmd.arg("virtualserver_password", 0);
        cmd.arg("virtualserver_clientsonline", clients_online);
        cmd.arg("virtualserver_channelsonline", channels_online);
        cmd.arg("virtualserver_created", created);
        cmd.arg("virtualserver_uptime", 0);
        cmd.arg("virtualserver_codec_encryption_mode", 0);
        cmd.arg("virtualserver_hostmessage", "");
        cmd.arg("virtualserver_hostmessage_mode", 0);
        cmd.arg("virtualserver_filebase", "");
        cmd.arg(
            "virtualserver_default_server_group",
            crate::world::GUEST_SERVER_GROUP,
        );
        cmd.arg(
            "virtualserver_default_channel_group",
            crate::world::GUEST_CHANNEL_GROUP,
        );
        cmd.arg("virtualserver_flag_password", 0);
        cmd.arg("virtualserver_default_channel_admin_group", 0);
        cmd.arg("virtualserver_max_download_total_bandwidth", 0);
        cmd.arg("virtualserver_max_upload_total_bandwidth", 0);
        cmd.arg("virtualserver_hostbanner_url", "");
        cmd.arg("virtualserver_hostbanner_gfx_url", "");
        cmd.arg("virtualserver_hostbanner_gfx_interval", 0);
        cmd.arg("virtualserver_complain_autoban_count", 5);
        cmd.arg("virtualserver_complain_autoban_time", 1200);
        cmd.arg("virtualserver_complain_remove_time", 3600);
        cmd.arg(
            "virtualserver_min_clients_in_channel_before_forced_silence",
            100,
        );
        cmd.arg(
            "virtualserver_priority_speaker_dimm_modificator",
            "-18.0000",
        );
        cmd.arg("virtualserver_id", 1);
        cmd.arg("virtualserver_antiflood_points_tick_reduce", 5);
        cmd.arg("virtualserver_antiflood_points_needed_command_block", 150);
        cmd.arg("virtualserver_antiflood_points_needed_ip_block", 250);
        cmd.arg("virtualserver_client_connections", 0);
        cmd.arg("virtualserver_query_client_connections", 0);
        cmd.arg("virtualserver_hostbutton_tooltip", "");
        cmd.arg("virtualserver_hostbutton_url", "");
        cmd.arg("virtualserver_hostbutton_gfx_url", "");
        cmd.arg("virtualserver_queryclientsonline", 0);
        cmd.arg("virtualserver_download_quota", 0);
        cmd.arg("virtualserver_upload_quota", 0);
        cmd.arg("virtualserver_month_bytes_downloaded", 0);
        cmd.arg("virtualserver_month_bytes_uploaded", 0);
        cmd.arg("virtualserver_total_bytes_downloaded", 0);
        cmd.arg("virtualserver_total_bytes_uploaded", 0);
        cmd.arg("virtualserver_port", self.config.port);
        cmd.arg("virtualserver_autostart", 0);
        cmd.arg("virtualserver_machine_id", "");
        cmd.arg("virtualserver_needed_identity_security_level", 0);
        cmd.arg("virtualserver_log_client", 0);
        cmd.arg("virtualserver_log_query", 0);
        cmd.arg("virtualserver_log_channel", 0);
        cmd.arg("virtualserver_log_permissions", 0);
        cmd.arg("virtualserver_log_server", 0);
        cmd.arg("virtualserver_log_filetransfer", 0);
        cmd.arg("virtualserver_min_client_version", 0);
        cmd.arg("virtualserver_name_phonetic", "");
        cmd.arg("virtualserver_icon_id", 0);
        cmd.arg("virtualserver_reserved_slots", 0);
        cmd.arg("virtualserver_total_packetloss_speech", "0.0000");
        cmd.arg("virtualserver_total_packetloss_keepalive", "0.0000");
        cmd.arg("virtualserver_total_packetloss_control", "0.0000");
        cmd.arg("virtualserver_total_packetloss_total", "0.0000");
        cmd.arg("virtualserver_total_ping", "0.0000");
        cmd.arg("virtualserver_ip", "");
        cmd.arg("virtualserver_weblist_enabled", 0);
        cmd.arg("virtualserver_ask_for_privilegekey", 0);
        cmd.arg("virtualserver_hostbanner_mode", 0);
        cmd.arg("virtualserver_channel_temp_delete_delay_default", 0);
        cmd.arg("virtualserver_min_android_version", 0);
        cmd.arg("virtualserver_min_ios_version", 0);
        cmd.arg("virtualserver_nickname", "");
        cmd.arg("virtualserver_antiflood_points_needed_plugin_block", 0);
        cmd.arg("virtualserver_status", "online");
        out.push(cmd.into_packet());
        0
    }

    fn server_group_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let groups = self.world.with_state(|state| state.server_groups.clone());
        push_group_list("notifyservergrouplist", "sgid", &groups, out);
        0
    }

    fn channel_group_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let groups = self.world.with_state(|state| state.channel_groups.clone());
        push_group_list("notifychannelgrouplist", "cgid", &groups, out);
        0
    }

    fn client_update(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let nickname = command
            .get("client_nickname")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let description = command
            .get("client_description")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let input_muted = command.flag("client_input_muted");
        let output_muted = command.flag("client_output_muted");
        let away = command.flag("client_away");
        let away_message = command
            .get("client_away_message")
            .map(|v| String::from_utf8_lossy(v).into_owned());

        let updated = self.world.with_state(|state| {
            let client = state.clients.get_mut(&client_id)?;
            if let Some(nickname) = nickname {
                if !nickname.is_empty() {
                    client.nickname = nickname;
                }
            }
            if let Some(description) = description {
                client.description = description;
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
            Some(client.clone())
        });
        let Some(client) = updated else {
            return ERROR_CLIENT_INVALID_ID;
        };

        let mut cmd = new_command("notifyclientupdated");
        cmd.arg("clid", client.id);
        cmd.arg("invokerid", client.id);
        cmd.arg("invokername", &client.nickname);
        cmd.arg("invokeruid", &client.uid);
        cmd.arg("client_nickname", &client.nickname);
        cmd.arg("client_input_muted", bool_int(client.input_muted));
        cmd.arg("client_output_muted", bool_int(client.output_muted));
        cmd.arg("client_away", bool_int(client.is_away));
        cmd.arg("client_away_message", &client.away_message);
        cmd.arg("client_description", &client.description);
        let packet = cmd.into_packet();

        // The client that changed is told too: it does not assume its write was
        // accepted, and the book is updated from the notification.
        out.push(packet.clone());
        self.world.broadcast(Some(client_id), &packet);
        0
    }

    fn client_move(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(target) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        let target_client = command.number::<u16>("clid").unwrap_or(client_id);

        let moved = self.world.with_state(|state| {
            if !state.channels.contains_key(&target) {
                return None;
            }
            let client = state.clients.get_mut(&target_client)?;
            let from = client.channel;
            client.channel = target;
            Some((client.clone(), from))
        });
        let Some((client, from)) = moved else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let mut cmd = new_command("notifyclientmoved");
        cmd.arg("clid", client.id);
        cmd.arg("reasonid", 1);
        cmd.arg("cfid", from);
        cmd.arg("ctid", target);
        cmd.arg("invokerid", client_id);
        let packet = cmd.into_packet();

        out.push(packet.clone());
        self.world.broadcast(Some(client_id), &packet);
        0
    }

    fn channel_create(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let name = command.text("channel_name");
        if name.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let parent = command.number::<u64>("cpid").unwrap_or(0);
        let topic = command.text("channel_topic");
        let description = command.text("channel_description");
        let is_permanent = command.flag("channel_flag_permanent").unwrap_or(true);

        let created = self.world.with_state(|state| {
            if parent != 0 && !state.channels.contains_key(&parent) {
                return None;
            }
            let id = state.next_channel_id();
            let order = state
                .channels
                .values()
                .filter(|c| c.parent == parent)
                .map(|c| c.order + 1)
                .max()
                .unwrap_or(0);
            let channel = Channel {
                id,
                parent,
                name,
                topic,
                description,
                order,
                codec: 5,
                codec_quality: 10,
                max_clients: -1,
                max_family_clients: -1,
                needed_talk_power: 0,
                is_default: false,
                is_permanent,
                has_password: false,
                created_at: time::OffsetDateTime::now_utc().unix_timestamp(),
            };
            state.channels.insert(id, channel.clone());
            Some(channel)
        });
        let Some(channel) = created else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let (invoker_name, invoker_uid) = self.invoker(client_id);

        let mut cmd = new_command("notifychannelcreated");
        cmd.arg("cid", channel.id);
        cmd.arg("cpid", channel.parent);
        cmd.arg("channel_name", &channel.name);
        cmd.arg("channel_order", channel.order);
        cmd.arg("invokerid", client_id);
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        let packet = cmd.into_packet();

        // The creator learns the id from this notification, so it is sent to
        // everyone including them.
        out.push(packet.clone());
        self.world.broadcast(Some(client_id), &packet);
        0
    }

    fn channel_edit(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(channel_id) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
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
        let parent = command.number::<u64>("cpid");

        let edited = self.world.with_state(|state| {
            let channel = state.channels.get_mut(&channel_id)?;
            if let Some(name) = name {
                if !name.is_empty() {
                    channel.name = name;
                }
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
            if let Some(parent) = parent {
                channel.parent = parent;
            }
            Some(channel.clone())
        });
        let Some(channel) = edited else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let mut cmd = new_command("notifychanneledited");
        cmd.arg("cid", channel.id);
        cmd.arg("reasonid", 1);
        cmd.arg("channel_name", &channel.name);
        cmd.arg("channel_topic", &channel.topic);
        cmd.arg("channel_description", &channel.description);
        cmd.arg("channel_order", channel.order);
        cmd.arg("invokerid", client_id);
        let packet = cmd.into_packet();

        out.push(packet.clone());
        self.world.broadcast(Some(client_id), &packet);
        0
    }

    fn channel_delete(&self, client_id: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(channel_id) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        if channel_id == crate::world::DEFAULT_CHANNEL {
            return ERROR_CHANNEL_INVALID_ID;
        }

        let deleted = self.world.with_state(|state| {
            let channel = state.channels.remove(&channel_id)?;
            // Anyone in the channel falls back to the default one.
            for client in state.clients.values_mut() {
                if client.channel == channel_id {
                    client.channel = crate::world::DEFAULT_CHANNEL;
                }
            }
            Some(channel)
        });
        let Some(channel) = deleted else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let mut cmd = new_command("notifychanneldeleted");
        cmd.arg("cid", channel.id);
        cmd.arg("invokerid", client_id);
        let packet = cmd.into_packet();

        out.push(packet.clone());
        self.world.broadcast(Some(client_id), &packet);
        0
    }

    fn subscribe(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let channels = self.world.with_state(|state| {
            match command.number::<u64>("cid") {
                Some(id) if state.channels.contains_key(&id) => vec![id],
                Some(_) => Vec::new(),
                // `channelsubscribeall` names no channel; every one is meant.
                None => state.channels.keys().copied().collect(),
            }
        });

        for id in channels {
            let mut cmd = new_command("notifychannelsubscribed");
            cmd.arg("cid", id);
            out.push(cmd.into_packet());
        }
        0
    }

    fn client_db_info(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_CLIENT_INVALID_ID;
        };
        let client = self.world.with_state(|state| {
            state
                .clients
                .values()
                .find(|c| c.database_id == database_id)
                .cloned()
        });
        let Some(client) = client else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };

        let mut cmd = nameless();
        cmd.arg("client_unique_identifier", &client.uid);
        cmd.arg("client_nickname", &client.nickname);
        cmd.arg("client_database_id", client.database_id);
        cmd.arg("client_created", client.connected_at);
        cmd.arg("client_lastconnected", client.connected_at);
        cmd.arg("client_totalconnections", 1);
        cmd.arg("client_description", &client.description);
        cmd.arg("client_lastip", "");
        cmd.arg("client_flag_avatar", "");
        cmd.arg("client_month_bytes_uploaded", 0);
        cmd.arg("client_month_bytes_downloaded", 0);
        cmd.arg("client_total_bytes_uploaded", 0);
        cmd.arg("client_total_bytes_downloaded", 0);
        cmd.arg("client_base64HashClientUID", "");
        out.push(cmd.into_packet());
        0
    }

    fn client_db_id_from_uid(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let uid = command.text("client_uid");
        let client = self
            .world
            .with_state(|state| state.clients.values().find(|c| c.uid == uid).cloned());
        let Some(client) = client else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };

        let mut cmd = new_command("notifyclientdbidfromuid");
        cmd.arg("cluid", &client.uid);
        cmd.arg("cldbid", client.database_id);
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

    fn client_name_from_db_id(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
        let Some(database_id) = command.number::<i64>("cldbid") else {
            return ERROR_CLIENT_INVALID_ID;
        };
        let client = self.world.with_state(|state| {
            state
                .clients
                .values()
                .find(|c| c.database_id == database_id)
                .cloned()
        });
        let Some(client) = client else {
            return ERROR_DATABASE_EMPTY_RESULT;
        };

        let mut cmd = new_command("notifyclientnamefromdbid");
        cmd.arg("cldbid", client.database_id);
        cmd.arg("cluid", &client.uid);
        cmd.arg("name", &client.nickname);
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
    fn server_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let mut cmd = nameless();
        cmd.arg("virtualserver_id", 1);
        cmd.arg("virtualserver_port", self.config.port);
        cmd.arg("virtualserver_status", "online");
        out.push(cmd.into_packet());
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

        let sender = self
            .world
            .with_state(|state| state.clients.get(&client_id).cloned());
        let Some(sender) = sender else {
            return ERROR_CLIENT_INVALID_ID;
        };

        let mut cmd = new_command("notifytextmessage");
        cmd.arg("targetmode", target_mode);
        cmd.arg("msg", &message);
        cmd.arg("invokerid", sender.id);
        cmd.arg("invokername", &sender.nickname);
        cmd.arg("invokeruid", &sender.uid);
        cmd.arg(
            "timestamp",
            time::OffsetDateTime::now_utc().unix_timestamp(),
        );

        let packet = cmd.into_packet();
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
            }
            // Server chat reaches everyone.
            3 => self.world.broadcast(Some(client_id), &packet),
            // Direct messages are not relayed yet; the sender still gets its own
            // echo, which is what a shell renders.
            _ => {}
        }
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

/// TeamSpeak error codes, named so the handlers read as intent.
pub const ERROR_OK: u32 = 0;
pub const ERROR_COMMAND_NOT_FOUND: u32 = 0x0100;
pub const ERROR_CLIENT_INVALID_ID: u32 = 0x0200;
pub const ERROR_CHANNEL_INVALID_ID: u32 = 0x0300;
pub const ERROR_PARAMETER_QUOTE: u32 = 0x0600;
pub const ERROR_PARAMETER_MISSING: u32 = 0x0606;
pub const ERROR_DATABASE_EMPTY_RESULT: u32 = 0x0501;

/// The `error` packet that ends every reply.
fn error_packet(code: u32, return_code: &str) -> OutPacket {
    let mut cmd = new_command("error");
    cmd.arg("id", code);
    cmd.arg(
        "msg",
        match code {
            ERROR_OK => "ok",
            ERROR_COMMAND_NOT_FOUND => "command not found",
            ERROR_DATABASE_EMPTY_RESULT => "database empty result set",
            ERROR_CLIENT_INVALID_ID => "invalid clientID",
            ERROR_CHANNEL_INVALID_ID => "invalid channelID",
            ERROR_PARAMETER_MISSING => "missing required parameter",
            _ => "invalid id",
        },
    );
    if !return_code.is_empty() {
        cmd.arg("return_code", return_code);
    }
    cmd.into_packet()
}

fn bool_int(value: bool) -> &'static str {
    if value {
        "1"
    } else {
        "0"
    }
}

fn push_group_list(name: &str, id_field: &str, groups: &[Group], out: &mut Vec<OutPacket>) {
    let mut cmd = new_command(name);
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            cmd.start_new_part();
        }
        cmd.arg(id_field, group.id);
        cmd.arg("name", group.name);
        cmd.arg("type", group.kind);
        cmd.arg("iconid", group.icon_id);
        cmd.arg("savedb", 1);
        cmd.arg("sortid", 0);
        cmd.arg("namemode", 0);
        cmd.arg("n_modifyp", 75);
        cmd.arg("n_member_addp", 50);
        cmd.arg("n_member_removep", 50);
    }
    out.push(cmd.into_packet());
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

/// One row of `channellist`.
fn write_channel_list_part(cmd: &mut OutCommand, channel: &Channel, clients: u32) {
    cmd.arg("cid", channel.id);
    // `channellist` spells the parent `cpid`; `channelinfo` spells it `pid`.
    // Sending the wrong one leaves a required field empty and drops the reply.
    cmd.arg("cpid", channel.parent);
    cmd.arg("channel_order", channel.order);
    cmd.arg("channel_name", &channel.name);
    cmd.arg("channel_topic", &channel.topic);
    cmd.arg("channel_codec", channel.codec);
    cmd.arg("channel_codec_quality", channel.codec_quality);
    cmd.arg("channel_maxclients", channel.max_clients);
    cmd.arg("channel_maxfamilyclients", channel.max_family_clients);
    cmd.arg("channel_flag_permanent", bool_int(channel.is_permanent));
    cmd.arg(
        "channel_flag_semi_permanent",
        bool_int(!channel.is_permanent),
    );
    cmd.arg("channel_flag_default", bool_int(channel.is_default));
    cmd.arg("channel_flag_password", bool_int(channel.has_password));
    cmd.arg("channel_codec_latency_factor", 1);
    cmd.arg("channel_codec_is_unencrypted", 1);
    cmd.arg("channel_delete_delay", 0);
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
    cmd.arg("channel_forced_silence", 0);
    cmd.arg("channel_name_phonetic", "");
    cmd.arg("channel_icon_id", 0);
    cmd.arg("total_clients", clients);
    cmd.arg("total_clients_family", clients);
    cmd.arg("channel_needed_subscribe_power", 0);
    cmd.arg("seconds_empty", -1);
}

/// One row of `channelinfo`.
fn write_channel_info_part(cmd: &mut OutCommand, channel: &Channel) {
    cmd.arg("pid", channel.parent);
    cmd.arg("channel_name", &channel.name);
    cmd.arg("channel_topic", &channel.topic);
    cmd.arg("channel_description", &channel.description);
    cmd.arg("channel_password", "");
    cmd.arg("channel_codec", channel.codec);
    cmd.arg("channel_codec_quality", channel.codec_quality);
    cmd.arg("channel_maxclients", channel.max_clients);
    cmd.arg("channel_maxfamilyclients", channel.max_family_clients);
    cmd.arg("channel_order", channel.order);
    cmd.arg("channel_flag_permanent", bool_int(channel.is_permanent));
    cmd.arg(
        "channel_flag_semi_permanent",
        bool_int(!channel.is_permanent),
    );
    cmd.arg("channel_flag_default", bool_int(channel.is_default));
    cmd.arg("channel_flag_password", bool_int(channel.has_password));
    cmd.arg("channel_codec_latency_factor", 1);
    cmd.arg("channel_codec_is_unencrypted", 1);
    cmd.arg("channel_security_salt", "");
    cmd.arg("channel_delete_delay", 0);
    cmd.arg(
        "channel_flag_maxclients_unlimited",
        bool_int(channel.max_clients < 0),
    );
    cmd.arg(
        "channel_flag_maxfamilyclients_unlimited",
        bool_int(channel.max_family_clients < 0),
    );
    cmd.arg("channel_flag_maxfamilyclients_inherited", 0);
    cmd.arg("channel_filepath", "");
    cmd.arg("channel_needed_talk_power", channel.needed_talk_power);
    cmd.arg("channel_forced_silence", 0);
    cmd.arg("channel_name_phonetic", "");
    cmd.arg("channel_icon_id", 0);
    cmd.arg("channel_banner_gfx_url", "");
    cmd.arg("channel_banner_mode", 0);
    cmd.arg("seconds_empty", -1);
}

/// One row of `clientinfo`.
fn write_client_info_part(cmd: &mut OutCommand, client: &Client) {
    cmd.arg("client_idle_time", 0);
    cmd.arg("client_version", &client.version);
    cmd.arg("client_version_sign", "");
    cmd.arg("client_platform", &client.platform);
    cmd.arg("client_default_channel", "");
    cmd.arg("client_security_hash", "");
    cmd.arg("client_login_name", "");
    cmd.arg("client_default_token", "");
    cmd.arg("connection_filetransfer_bandwidth_sent", 0);
    cmd.arg("connection_filetransfer_bandwidth_received", 0);
    cmd.arg("connection_packets_sent_total", 0);
    cmd.arg("connection_packets_received_total", 0);
    cmd.arg("connection_bytes_sent_total", 0);
    cmd.arg("connection_bytes_received_total", 0);
    cmd.arg("connection_bandwidth_sent_last_second_total", 0);
    cmd.arg("connection_bandwidth_received_last_second_total", 0);
    cmd.arg("connection_bandwidth_sent_last_minute_total", 0);
    cmd.arg("connection_bandwidth_received_last_minute_total", 0);
    cmd.arg("connection_connected_time", 0);
    cmd.arg("connection_client_ip", "");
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
    cmd.arg("client_meta_data", "");
    cmd.arg("client_is_recording", bool_int(client.is_recording));
    cmd.arg("client_channel_group_id", client.channel_group);
    cmd.arg("client_channel_group_inherited_channel_id", 0);
    cmd.arg("client_servergroups", join_ids(&client.server_groups));
    cmd.arg("client_away", bool_int(client.is_away));
    cmd.arg("client_away_message", &client.away_message);
    cmd.arg("client_talk_power", client.talk_power);
    cmd.arg("client_talk_request", 0);
    cmd.arg("client_talk_request_msg", "");
    cmd.arg("client_is_talker", bool_int(client.is_talker));
    cmd.arg(
        "client_is_priority_speaker",
        bool_int(client.is_priority_speaker),
    );
    cmd.arg("client_unread_messages", 0);
    cmd.arg("client_nickname_phonetic", "");
    cmd.arg(
        "client_needed_serverquery_view_power",
        client.needed_view_power,
    );
    cmd.arg(
        "client_is_channel_commander",
        bool_int(client.is_channel_commander),
    );
    cmd.arg("client_country", &client.country);
    cmd.arg("client_badges", &client.badges);
    cmd.arg("client_created", client.connected_at);
    cmd.arg("client_lastconnected", client.connected_at);
    cmd.arg("client_totalconnections", 1);
    cmd.arg("client_month_bytes_uploaded", 0);
    cmd.arg("client_month_bytes_downloaded", 0);
    cmd.arg("client_total_bytes_uploaded", 0);
    cmd.arg("client_total_bytes_downloaded", 0);
    cmd.arg("client_base64HashClientUID", "");
    cmd.arg("client_flag_avatar", "");
    cmd.arg("client_description", &client.description);
    cmd.arg("client_icon_id", 0);
}

/// `notifycliententerview` for a client that just joined.
///
/// The client's own connection needs this too: it is what tells a client its
/// own book entry, and without it the member list stays empty even though
/// `clientlist` would return it.
pub fn client_enter_view(client: &Client) -> OutPacket {
    let mut cmd = new_command("notifycliententerview");
    cmd.arg("reasonid", 0);
    cmd.arg("ctid", client.channel);
    cmd.arg("clid", client.id);
    cmd.arg("client_database_id", client.database_id);
    cmd.arg("client_nickname", &client.nickname);
    cmd.arg("client_type", client.client_type);
    cmd.arg("cfid", 0);
    cmd.arg("client_unique_identifier", &client.uid);
    cmd.arg("client_flag_avatar", "");
    cmd.arg("client_description", &client.description);
    cmd.arg("client_icon_id", 0);
    cmd.arg("client_input_muted", bool_int(client.input_muted));
    cmd.arg("client_output_muted", bool_int(client.output_muted));
    cmd.arg(
        "client_outputonly_muted",
        bool_int(client.output_only_muted),
    );
    cmd.arg("client_input_hardware", bool_int(client.input_hardware));
    cmd.arg("client_output_hardware", bool_int(client.output_hardware));
    cmd.arg("client_meta_data", "");
    cmd.arg("client_is_recording", bool_int(client.is_recording));
    cmd.arg("client_channel_group_id", client.channel_group);
    cmd.arg("client_channel_group_inherited_channel_id", 0);
    cmd.arg("client_servergroups", join_ids(&client.server_groups));
    cmd.arg("client_away", bool_int(client.is_away));
    cmd.arg("client_away_message", &client.away_message);
    cmd.arg("client_talk_power", client.talk_power);
    cmd.arg("client_talk_request", 0);
    cmd.arg("client_talk_request_msg", "");
    cmd.arg("client_is_talker", bool_int(client.is_talker));
    cmd.arg(
        "client_is_priority_speaker",
        bool_int(client.is_priority_speaker),
    );
    cmd.arg("client_unread_messages", 0);
    cmd.arg("client_nickname_phonetic", "");
    cmd.arg(
        "client_needed_serverquery_view_power",
        client.needed_view_power,
    );
    cmd.arg(
        "client_is_channel_commander",
        bool_int(client.is_channel_commander),
    );
    cmd.arg("client_country", &client.country);
    cmd.arg("client_badges", &client.badges);
    cmd.arg("client_myteamspeak_id", "");
    cmd.arg("client_integrations", "");
    cmd.arg("client_signed_badges", &client.signed_badges);
    cmd.into_packet()
}

fn join_ids(ids: &[u64]) -> String {
    ids.iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",")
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

#[cfg(test)]
mod tests {
    use super::*;

    fn dispatcher() -> Dispatcher {
        let world = World::new();
        let client = world.with_state(|state| {
            let (id, _) =
                state.add_client("uid".into(), "probe".into(), String::new(), String::new());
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
        let packets = dispatcher.handle(1, "clientmove clid=1 cid=2".to_string().as_bytes());
        let moved = String::from_utf8_lossy(packets[0].content()).into_owned();
        assert!(moved.starts_with("notifyclientmoved "), "got {moved}");
        assert!(moved.contains("ctid=2"), "got {moved}");
    }
}
