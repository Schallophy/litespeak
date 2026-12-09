//! messages

use super::*;

impl Dispatcher {
    /// `sendtextmessage` — relay a chat line to the target it was sent to.
    ///
    /// TeamSpeak echoes a message to everyone in the target, including the
    /// sender: a shell renders what came back, not what it sent, so dropping the
    /// sender's own copy would leave their own line missing.
    pub(super) fn send_text(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    /// `banlist` — every active ban.
    pub(super) fn ban_list(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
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

    /// The longest ban this caller may set, in seconds; `-1` is no cap.
    ///
    /// `i_client_ban_max_bantime` is the authority, and a real 3.13.9 requires
    /// it to be *present*: a caller holding `b_client_ban_create` but not this
    /// permission is refused every ban, naming this one. A value of `-1` is "no
    /// limit", and `0` is a limit of zero (no ban at all) — a permanent ban
    /// (`time=0`) is only allowed when the cap is `-1`, because permanent is
    /// longer than any finite cap.
    pub(super) fn max_ban_time(&self, client_id: u16) -> Option<i32> {
        if client_id == 0 {
            // Client 0 is the query/server itself and bypasses the permission
            // layer; a stock query can create a ban of any length.
            return Some(-1);
        }
        self.world.with_state(|state| {
            state.effective_permission(client_id, crate::perm::known::i_client_ban_max_bantime())
        })
    }

    pub(super) fn ban_add(&self, invoker: u16, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn ban_del(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn ban_del_all(&self) -> u32 {
        self.world.with_state(|state| state.bans.clear());
        0
    }

    /// `banclient` — ban the ip and uid of a connected client, then drop it.
    pub(super) fn ban_client(
        &self,
        invoker: u16,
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
    pub(super) fn token_add(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn token_list(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn token_delete(&self, command: &Command) -> u32 {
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

    pub(super) fn token_use(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    /// Complaints: one client reporting another.
    pub(super) fn complain_list(&self, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn complain_add(
        &self,
        invoker: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn complain_del(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn complain_del_all(&self, command: &Command) -> u32 {
        let Some(target) = command.number::<i64>("tcldbid") else {
            return ERROR_PARAMETER_MISSING;
        };
        self.world.with_state(|state| {
            state.complaints.retain(|c| c.target != target);
        });
        0
    }

    /// Offline messages: stored per uid, delivered on the next connect.
    pub(super) fn offline_add(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn offline_del(&self, command: &Command) -> u32 {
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

    pub(super) fn offline_get(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn offline_list(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn offline_flag(&self, command: &Command) -> u32 {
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

    /// Tells a connected client how many messages are still unread.
    ///
    /// `messageadd`, `messagedel` and `messageupdateflag` all answer with
    /// `notifyclientupdated` carrying `client_unread_messages`, which is what a
    /// shell badges. A client that is not connected has nothing to tell; the
    /// count is sent on its next join.
    pub(super) fn notify_unread(&self, uid: &str, unread: usize) {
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
    pub(super) fn temp_password_scope(
        &self,
        client_id: u16,
        out: &mut Vec<OutPacket>,
    ) -> Option<bool> {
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

    pub(super) fn temp_password_list(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn temp_password_add(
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

    pub(super) fn temp_password_del(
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

    /// `gm` — a message from the server to everyone.
    pub(super) fn global_message(
        &self,
        invoker: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
}
