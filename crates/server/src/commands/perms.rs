//! perms

use super::*;

impl Dispatcher {
    /// `permget` — the value of one permission for this client.
    ///
    /// Answers with `permid`, `permsid` and `permvalue`, which is what the
    /// client's permission editor reads.
    pub(super) fn perm_get(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
    pub(super) fn perm_id_by_name(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    pub(super) fn server_group_perm_list(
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

    pub(super) fn channel_group_perm_list(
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

    pub(super) fn channel_perm_list(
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

    pub(super) fn client_perm_list(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn channel_client_perm_list(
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
    pub(super) fn perm_overview(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn server_group_add_perm(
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

    pub(super) fn server_group_del_perm(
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

    pub(super) fn channel_group_add_perm(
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

    pub(super) fn channel_group_del_perm(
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

    pub(super) fn channel_add_perm(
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

    pub(super) fn channel_del_perm(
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

    pub(super) fn client_add_perm(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn client_del_perm(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn channel_client_add_perm(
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

    pub(super) fn channel_client_del_perm(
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
    pub(super) fn resolve_permid<C: Fields>(&self, command: &C) -> Option<u32> {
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
    pub(super) fn parse_grant<C: Fields>(&self, command: &C) -> Option<(u32, crate::perm::Grant)> {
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

    /// `permissionlist` — the permission table the stock client builds from.
    ///
    /// The client-facing shape is not the ServerQuery table: a stock 3.13.9
    /// sends one `group_id_end` part per category, then the 248 regular
    /// permissions as `permname`/`permdesc` parts with no `permid`. The client
    /// numbers the rows from the category header and the row order, so the
    /// rows must be the official ids 1..248 in order; a `permid`-less row with
    /// a `group_id_end` on it (one per row, as this used to send) shifts the
    /// numbering and a permission value lands on the wrong name.
    pub(super) fn permission_list(&self, client_id: u16, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn perm_find(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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
}
