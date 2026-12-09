//! server

use super::*;

impl Dispatcher {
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
    pub(super) fn set_connection_info(&self, client_id: u16, command: &Command) -> u32 {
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

    pub(super) fn connection_info(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    /// `servervariables` / `servergetvariables` — the fields a
    /// `notifyserverupdated` notification carries.
    ///
    /// This is a different message from `serverinfo`: it is declared with a
    /// `notify` name (`notifyserverupdated`), and its field set is the mutable
    /// half of the server rather than the full info. Answering `serverinfo` to
    /// this command is a reply the client cannot parse with the shape it
    /// expects, which is why the command looked broken.
    pub(super) fn server_updated(&self, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn server_info(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn append_connection_stats(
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

    /// `serverlist` — the one-row list of virtual servers on this instance.
    ///
    /// A `ServerListResponse` is a nameless reply whose required fields are only
    /// `id`, `port` and `status`. The client asks for it with `-short` on
    /// connect, so the optional counters are left out rather than faked.
    pub(super) fn server_list(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn server_create(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn server_delete(&self, command: &Command) -> u32 {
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
    pub(super) fn server_start(&self, command: &Command, running: bool) -> u32 {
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

    /// `serveredit` — change the server's name, welcome message, client limit
    /// or password.
    pub(super) fn server_edit(
        &self,
        client_id: u16,
        command: &Command,
        reply: &mut Vec<OutPacket>,
    ) -> u32 {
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

    /// `version` — the server version, a nameless reply.
    pub(super) fn version(&self, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn host_info(&self, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn instance_info(&self, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn binding_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let mut cmd = nameless();
        cmd.arg("ip", "0.0.0.0");
        cmd.start_new_part();
        cmd.arg("ip", "::");
        out.push(cmd.into_packet());
        0
    }

    pub(super) fn server_id_by_port(&self, out: &mut Vec<OutPacket>) -> u32 {
        let mut cmd = nameless();
        cmd.arg("server_id", self.server_id);
        out.push(cmd.into_packet());
        0
    }

    /// `serverrequestconnectioninfo` — the instance's counters.
    pub(super) fn server_connection_info(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn log_view(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn plugin_command(&self, invoker: u16, command: &Command) -> u32 {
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
    pub(super) fn set_query_login(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn api_key_add(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn api_key_del(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn api_key_list(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn query_login_add(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn query_login_del(&self, command: &Command, _out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn query_login_list(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn log_add(&self, command: &Command) -> u32 {
        log::info!("query log: {}", command.text("logmsg"));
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
    pub(super) fn instance_edit(&self, command: &Command) -> u32 {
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
    pub(super) fn perm_reset(&self) -> u32 {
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
    pub(super) fn snapshot_create(&self, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn snapshot_deploy(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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
}
