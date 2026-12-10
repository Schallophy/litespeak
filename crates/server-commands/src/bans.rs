//! Ban list and ban management.

use super::*;

impl Dispatcher {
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
            crate::logs::Category::Server,
            format!("client `{}` ({}) banned", client.nickname, client.id),
        );
        // Told first, then dropped: the drop closes its broadcast channel, which
        // is what ends its session.
        self.world.send_to(client.id, &packet);
        self.world.broadcast(None, &packet);
        self.world.disconnect(client.id);
        0
    }
}
