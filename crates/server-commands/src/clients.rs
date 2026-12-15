//! Client info, updates and database lookups.

use super::*;

impl Dispatcher {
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

    pub(super) fn client_list(
        &self,
        viewer: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn client_info(
        &self,
        viewer: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn client_update(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
        // Becoming channel commander needs `b_client_use_channel_commander`; a
        // stock Guest does not hold it and a real 3.13.9 refuses the flag.
        if is_channel_commander == Some(true) {
            let permid = crate::perm::known::b_client_use_channel_commander();
            if !self
                .world
                .with_state(|state| state.client_allows(client_id, permid))
            {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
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

    pub(super) fn client_move(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
            let from = state.clients.get(&target_client)?.channel;
            let may_retain = state.channels.get(&from).is_some_and(|c| !c.is_private);
            state
                .clients
                .get_mut(&target_client)?
                .move_to_channel(target, may_retain);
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

        // A voluntary move has no actor fields or old channel on stock TS3.
        // These fields and reason 1 are for a client moved by someone else.
        let mut cmd = new_command("notifyclientmoved");
        cmd.arg("ctid", target);
        if client.id == client_id {
            cmd.arg("reasonid", 0);
        } else {
            let (invoker_name, invoker_uid) = self.invoker(client_id);
            cmd.arg("reasonid", 1);
            cmd.arg("invokerid", client_id);
            cmd.arg("invokername", &invoker_name);
            cmd.arg("invokeruid", &invoker_uid);
        }
        cmd.arg("clid", client.id);
        let packet = cmd.into_packet();

        self.dispatch_member_move(client_id, &client, from, &packet, out);
        self.log.record(
            crate::logs::Category::Client,
            format!(
                "client `{}` ({}) moved from channel {from} to {target}",
                client.nickname, client.id
            ),
        );
        0
    }

    pub(super) fn subscription_member(&self, member: &Client) -> OutPacket {
        let hash =
            crate::files::AvatarFiles::new(&self.files_dir, self.server_id).hash(&member.uid);
        ordered_client_enter_view(member, &hash, false, 2, None, false)
    }

    pub(super) fn dispatch_member_move(
        &self,
        invoker: u16,
        member: &Client,
        from: u64,
        packet: &OutPacket,
        out: &mut Vec<OutPacket>,
    ) {
        let to = member.channel;
        let known_to_invoker = self.world.with_state(|state| {
            state
                .clients
                .get(&invoker)
                .is_none_or(|viewer| viewer.sees_channel(from))
        });
        let enters = self.subscription_member(member);
        let mut leaves = new_command("notifyclientleftview");
        leaves.arg("cfid", from);
        leaves.arg("ctid", to);
        leaves.arg("reasonid", 1);
        leaves.arg("clid", member.id);
        let leaves = leaves.into_packet();

        // The group ID can stay the same while its source changes to the new
        // channel. Send the source after the move, as stock 3.13.9 does.
        let mut group_changed = new_command("notifyclientchannelgroupchanged");
        group_changed.arg("invokerid", 0);
        group_changed.arg("invokername", "Server");
        group_changed.arg("cgid", member.channel_group);
        group_changed.arg("cid", to);
        group_changed.arg("clid", member.id);
        group_changed.arg("cgi", to);
        let group_changed = group_changed.into_packet();

        let mut mover = Vec::new();
        let knew_destination = member.retained_implicit_channels.contains(&to)
            || member
                .subscribed_channels
                .as_ref()
                .is_none_or(|set| set.contains(&to));
        if from != to && !knew_destination {
            // The stock server introduces the destination's members before
            // sending the move that makes the destination the current room.
            for other in self
                .world
                .others(member.id)
                .into_iter()
                .filter(|c| c.channel == to)
            {
                mover.push(self.subscription_member(&other));
            }
        }
        mover.push(packet.clone());
        mover.push(group_changed.clone());
        // A move changes the implicitly visible room. It is not an explicit
        // unsubscribe of the old room: a second tree notification here makes
        // the official client redraw the tree again.
        if invoker == member.id {
            out.extend(mover);
        } else {
            for update in mover {
                self.world.send_to(member.id, &update);
            }
            // An administrative move also has to be represented in the
            // invoker's view; do not move an unknown member in its book.
            let sees_to = self.world.with_state(|state| {
                state
                    .clients
                    .get(&invoker)
                    .is_none_or(|viewer| viewer.sees_channel(to))
            });
            match (known_to_invoker, sees_to) {
                (true, true) => out.extend([packet.clone(), group_changed.clone()]),
                (false, true) => out.push(enters.clone()),
                (true, false) => out.push(leaves.clone()),
                (false, false) => {}
            }
        }
        self.world.broadcast_member_move(
            invoker,
            member.id,
            from,
            to,
            [packet, &group_changed, &enters, &leaves],
        );
    }

    pub(super) fn client_db_info(
        &self,
        _client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn client_db_id_from_uid(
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

    pub(super) fn client_ids_from_uid(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn client_name_from_db_id(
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

    pub(super) fn client_find(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    /// `clientkick` — remove a client from the server.
    pub(super) fn client_kick(
        &self,
        invoker: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
            out.push(missing_permission_packet(power, ""));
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
    pub(super) fn client_poke(
        &self,
        invoker: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

        let mut cmd = new_command_low("notifyclientpoke");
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
    pub(super) fn client_chat_closed(&self, invoker: u16, command: &Command) -> u32 {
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

    /// `clientdbedit` — change a client's database row.
    pub(super) fn client_db_edit(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn client_db_find(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn client_db_list(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    /// `custominfo` / `customsearch` / `customset` / `customdelete`.
    ///
    /// Custom fields are arbitrary `ident`/`value` pairs per database row;
    /// `description` is the one the client UI always uses.
    pub(super) fn custom_info(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn custom_search(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn custom_set(&self, command: &Command) -> u32 {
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

    pub(super) fn custom_delete(&self, command: &Command) -> u32 {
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

    /// `clientgetuidfromclid` — the uid behind a connection id.
    pub(super) fn client_uid_from_clid(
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
    pub(super) fn client_name_from_uid(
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
    pub(super) fn client_edit(
        &self,
        invoker: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn client_get_variables(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn client_db_delete(&self, command: &Command) -> u32 {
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
}
