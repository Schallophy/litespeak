//! Privilege keys and tokens.

use super::*;

impl Dispatcher {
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
}
