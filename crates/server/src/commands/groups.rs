//! Server and channel groups, memberships and announcements.

use super::*;

impl Dispatcher {
    pub(super) fn server_group_list(&self, query: bool, out: &mut Vec<OutPacket>) -> u32 {
        let groups = self.world.with_state(|state| state.server_groups.clone());
        push_group_list(
            (!query).then_some("notifyservergrouplist"),
            "sgid",
            &groups,
            out,
        );
        0
    }

    pub(super) fn channel_group_list(&self, query: bool, out: &mut Vec<OutPacket>) -> u32 {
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
    pub(super) fn announce_server_group_list(&self, client_id: u16, out: &mut Vec<OutPacket>) {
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
    pub(super) fn announce_channel_group_list(&self, client_id: u16, out: &mut Vec<OutPacket>) {
        let mut packets = Vec::new();
        self.channel_group_list(false, &mut packets);
        if client_id != 0 {
            for packet in &packets {
                self.world.broadcast(Some(client_id), packet);
            }
        }
        out.append(&mut packets);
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
    pub(super) fn auto_groups(&self, sgtype: u32) -> Vec<u64> {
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
    pub(super) fn auto_group_add_perm(&self, command: &Command) -> u32 {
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

    pub(super) fn auto_group_del_perm(&self, command: &Command) -> u32 {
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

    /// `setclientchannelgroup` — move a client into another channel group.
    pub(super) fn set_channel_group(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    /// `servergroupadd` — create a server group.
    pub(super) fn server_group_add(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn server_group_del(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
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

    pub(super) fn server_group_rename(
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

    pub(super) fn server_group_copy(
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

    pub(super) fn server_group_add_client(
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

    pub(super) fn server_group_del_client(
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

    pub(super) fn server_group_client_list(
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

    pub(super) fn server_groups_by_client(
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

    pub(super) fn channel_group_add(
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

    pub(super) fn channel_group_del(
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

    pub(super) fn channel_group_rename(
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

    pub(super) fn channel_group_copy(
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

    pub(super) fn channel_group_client_list(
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

    /// Tells a connected client its groups changed.
    ///
    /// The book keeps `client_servergroups` from the join-time `clientlist`; a
    /// group added or removed on the server is invisible to the client until it
    /// reconnects, which looks like the command did nothing.
    pub(super) fn announce_groups(&self, database_id: i64) {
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
    pub(super) fn announce_channel_group(&self, database_id: i64) {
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
}
