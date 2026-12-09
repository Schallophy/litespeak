//! custom

use super::*;

impl Dispatcher {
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
}
