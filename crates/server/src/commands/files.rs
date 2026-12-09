//! files

use super::*;

impl Dispatcher {
    /// The channel a file command names, and its file tree.
    pub(super) fn channel_files(&self, channel: u64) -> crate::files::ChannelFiles {
        crate::files::ChannelFiles::new(self.files_base(), self.server_id, channel)
    }

    pub(super) fn files_base(&self) -> std::path::PathBuf {
        self.files_dir.clone()
    }

    /// `uploadicon` — accept an icon from the query, size-checked.
    ///
    /// The real server takes the icon over the ServerQuery connection and stores
    /// it by id; a client then fetches it as a file transfer from channel 0. The
    /// icon id is the file's identity, so the same bytes uploaded twice are two
    /// icons unless the caller reuses the id.
    pub(super) fn icon_upload(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        if !self.permits(client_id, crate::perm::known::b_icon_manage()) {
            out.push(missing_permission_packet(
                crate::perm::known::b_icon_manage(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let bytes = match command.get("data") {
            Some(data) => data.to_vec(),
            None => return ERROR_PARAMETER_MISSING,
        };
        // `i_max_icon_filesize` is the ceiling on what may be stored. `0` means
        // no limit, which is what an unset permission resolves to.
        let max = self.world.with_state(|state| {
            state
                .effective_permission(client_id, crate::perm::known::i_max_icon_filesize())
                .unwrap_or(0)
        });
        if max > 0 && bytes.len() as i64 > i64::from(max) {
            return ERROR_FILE_SERVER_QUOTA;
        }
        let icons = self.icon_files();
        let id = icons.next_id();
        if let Err(code) = icons.write(id, &bytes) {
            return code;
        }
        self.log.record(
            crate::log::Category::FileTransfer,
            format!("icon {id} stored ({} bytes)", bytes.len()),
        );
        let mut cmd = new_command("notifyiconuploaded");
        cmd.arg("iconid", id);
        cmd.arg("size", bytes.len() as u64);
        out.push(cmd.into_packet());
        0
    }

    /// `deleteicon` — remove a stored icon.
    pub(super) fn icon_delete(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        if !self.permits(client_id, crate::perm::known::b_icon_manage()) {
            out.push(missing_permission_packet(
                crate::perm::known::b_icon_manage(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(id) = command.number::<i64>("iconid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if !self.icon_files().delete(id) {
            return ERROR_FILE_NOT_FOUND;
        }
        let mut cmd = new_command("notifyicondeleted");
        cmd.arg("iconid", id);
        out.push(cmd.into_packet());
        0
    }

    /// `iconlist` — every stored icon, with its size.
    pub(super) fn icon_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let icons = self.icon_files().list();
        if icons.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = nameless();
        for (i, (id, size)) in icons.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("iconid", *id);
            cmd.arg("size", *size);
        }
        out.push(cmd.into_packet());
        0
    }

    pub(super) fn icon_files(&self) -> crate::files::IconFiles {
        crate::files::IconFiles::new(self.files_base(), self.server_id)
    }

    pub(super) fn avatar_files(&self) -> crate::files::AvatarFiles {
        crate::files::AvatarFiles::new(self.files_base(), self.server_id)
    }

    /// The uid whose avatar a channel-0 `path` names.
    ///
    /// The official `/avatar_<encoded>` form names it directly. The older bare
    /// `/avatar` names the caller unless `targetuid` says otherwise, which is
    /// how deleting someone else's avatar was already expressed.
    pub(super) fn avatar_target(
        &self,
        client_id: u16,
        command: &Command,
        path: &str,
    ) -> Result<Option<String>, u32> {
        match crate::files::avatar_path_target(path)? {
            Some(Some(uid)) => Ok(Some(uid)),
            Some(None) => {
                let caller = self.caller_uid(client_id);
                let target = command.text("targetuid");
                Ok(Some(if target.is_empty() { caller } else { target }))
            }
            None => Ok(None),
        }
    }

    /// `ftgetfilelist` — the entries of one directory.
    pub(super) fn file_list(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_browse_power(),
            known::i_ft_needed_file_browse_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // `cpw` is a required argument even when the channel is open, as a
        // stock query documents.
        if command.get("cpw").is_none() {
            return ERROR_PARAMETER_NOT_FOUND;
        }
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("path");
        let files = self.channel_files(channel);

        let entries = match files.list(&path, true) {
            Ok(entries) => entries,
            Err(code) => return code,
        };
        if entries.is_empty() {
            // A stock server answers an empty directory with
            // `database_empty_result` (0x0501), not `ok`. The TeamSpeak 3 file
            // browser treats that code as "the listing is empty" and opens the
            // folder; a success reply makes it wait for rows forever.
            return ERROR_DATABASE_EMPTY_RESULT;
        }

        if client_id == 0 {
            let mut cmd = nameless();
            for (i, entry) in entries.iter().enumerate() {
                if i > 0 {
                    cmd.start_new_part();
                }
                if i == 0 {
                    cmd.arg("cid", channel);
                    cmd.arg("path", &path);
                }
                cmd.arg("name", &entry.name);
                cmd.arg("size", entry.size);
                cmd.arg("datetime", entry.datetime);
                cmd.arg("type", u32::from(entry.is_file));
            }
            out.push(cmd.into_packet());
            return 0;
        }

        // The rows travel as `notifyfilelist` events, and the desktop client
        // correlates them with the request's `return_code`: a stock 3.13.9 puts
        // it on the first row (`notifyfilelist cid=… path=…
        // return_code=1:15 name=…`). Without it a TeamSpeak 3 client receives
        // the rows but never matches them to the folder it opened.
        let return_code = command.text("return_code");
        let mut listed = new_command("notifyfilelist");
        for (i, entry) in entries.iter().enumerate() {
            if i > 0 {
                listed.start_new_part();
            }
            listed.arg("cid", channel);
            listed.arg("path", &path);
            if i == 0 && !return_code.is_empty() {
                listed.arg("return_code", &return_code);
            }
            listed.arg("name", &entry.name);
            listed.arg("size", entry.size);
            listed.arg("datetime", entry.datetime);
            listed.arg("type", u32::from(entry.is_file));
        }
        out.push(listed.into_packet());

        // The protocol ends a listing with a second message; without it the
        // client keeps waiting for more rows. It carries the request's
        // `return_code` as well.
        let mut finished = new_command("notifyfilelistfinished");
        finished.arg("cid", channel);
        finished.arg("path", &path);
        if !return_code.is_empty() {
            finished.arg("return_code", &return_code);
        }
        out.push(finished.into_packet());
        0
    }

    /// `ftgetfileinfo` — the metadata of one file.
    pub(super) fn file_info(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_browse_power(),
            known::i_ft_needed_file_browse_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        if command.get("cpw").is_none() {
            return ERROR_PARAMETER_NOT_FOUND;
        }
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("name");
        // An icon is fetched from channel 0 at `/icon_<id>`: it is not a
        // channel's own file, so the download is served from the icon store.
        if channel == 0 {
            if let Some(id) = path
                .strip_prefix("/icon_")
                .and_then(|rest| rest.parse::<i64>().ok())
            {
                let icons = self.icon_files();
                let Some(size) = icons.size(id) else {
                    return ERROR_FILE_NOT_FOUND;
                };
                let uid = self.caller_uid(client_id);
                let Some((key, port)) = self.transfers.open_download(
                    client_id,
                    self.server_id,
                    uid,
                    0,
                    path.clone(),
                    size,
                ) else {
                    return ERROR_FILE_INVALID_TRANSFER_ID;
                };
                let clientftfid = command.number::<u32>("clientftfid").unwrap_or(0);
                let mut cmd = new_command("notifystartdownload");
                cmd.arg("clientftfid", clientftfid);
                cmd.arg("serverftfid", 1);
                cmd.arg("ftkey", &key);
                cmd.arg("port", port);
                cmd.arg("size", size);
                cmd.arg("proto", 1);
                out.push(cmd.into_packet());
                return 0;
            }
            // An avatar is also a channel-0 file, named by the client uid
            // rather than an icon id. The official `/avatar_<encoded>` path is
            // what a client uses to look up someone else's picture.
            match self.avatar_target(client_id, command, &path) {
                Ok(Some(target)) => {
                    let Some((size, datetime)) = self.avatar_files().info(&target) else {
                        return ERROR_FILE_NOT_FOUND;
                    };
                    let mut cmd = if client_id == 0 {
                        nameless()
                    } else {
                        new_command("notifyfileinfo")
                    };
                    cmd.arg("cid", 0);
                    if client_id != 0 {
                        cmd.arg("path", &path);
                    }
                    cmd.arg("name", path.trim_start_matches('/'));
                    cmd.arg("size", size);
                    cmd.arg("datetime", datetime);
                    out.push(cmd.into_packet());
                    return 0;
                }
                Ok(None) => {}
                Err(code) => return code,
            }
        }
        let files = self.channel_files(channel);
        let entry = match files.info(&path) {
            Ok(entry) => entry,
            Err(code) => return code,
        };

        let mut cmd = if client_id == 0 {
            nameless()
        } else {
            new_command("notifyfileinfo")
        };
        cmd.arg("cid", channel);
        if client_id != 0 {
            cmd.arg("path", &entry.path);
        }
        cmd.arg("name", &entry.name);
        cmd.arg("size", entry.size);
        cmd.arg("datetime", entry.datetime);
        out.push(cmd.into_packet());
        0
    }

    pub(super) fn file_create_dir(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_directory_create_power(),
            known::i_ft_needed_directory_create_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("dirname");
        match self.channel_files(channel).create_dir(&path) {
            Ok(()) => 0,
            Err(code) => code,
        }
    }

    pub(super) fn file_delete(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_delete_power(),
            known::i_ft_needed_file_delete_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("name");
        // An avatar is deleted at channel 0 as `/avatar` (older clients) or as
        // the official `/avatar_<encoded>`, which names the target directly.
        // Deleting *your own* avatar is part of editing yourself; deleting
        // *someone else's* needs `b_client_avatar_delete_other`, which a stock
        // Guest does not hold. `targetuid` still names a target for the bare
        // form.
        if channel == 0 {
            let target = match self.avatar_target(client_id, command, &path) {
                Ok(Some(target)) => target,
                Ok(None) => String::new(),
                Err(code) => return code,
            };
            if !target.is_empty() {
                let caller = self.caller_uid(client_id);
                if target != caller
                    && !self.world.with_state(|state| {
                        state.client_allows(
                            client_id,
                            crate::perm::known::b_client_avatar_delete_other(),
                        )
                    })
                {
                    out.push(missing_permission_packet(
                        crate::perm::known::b_client_avatar_delete_other(),
                        "",
                    ));
                    return ERROR_INSUFFICIENT_PERMISSIONS;
                }
                return if self.avatar_files().remove(&target) {
                    0
                } else {
                    ERROR_FILE_NOT_FOUND
                };
            }
        }
        match self.channel_files(channel).delete(&path) {
            Ok(()) => 0,
            Err(code) => code,
        }
    }

    pub(super) fn file_rename(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_rename_power(),
            known::i_ft_needed_file_rename_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let from = command.text("oldname");
        let to = command.text("newname");
        match self.channel_files(channel).rename(&from, &to) {
            Ok(()) => 0,
            Err(code) => code,
        }
    }

    /// `ftlist` — the transfers the server has announced but not yet served.
    pub(super) fn filetransfer_list(&self, out: &mut Vec<OutPacket>) -> u32 {
        let transfers = self.transfers.list();
        // No transfers means no list; a stock query answers `database empty
        // result set` rather than a bare `ok`.
        if transfers.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }
        let mut cmd = new_command("notifyfiletransferlist");
        for (i, transfer) in transfers.iter().enumerate() {
            if i > 0 {
                cmd.start_new_part();
            }
            cmd.arg("clid", transfer.client_id);
            cmd.arg("path", &transfer.path);
            cmd.arg("name", &transfer.path);
            cmd.arg("size", transfer.size);
            cmd.arg("sizedone", 0);
            cmd.arg("clientftfid", 0);
            cmd.arg("serverftfid", 1);
            cmd.arg("sender", 0);
            // `status@ft`: 0 upload, 1 download.
            cmd.arg("status", u32::from(!transfer.upload));
            cmd.arg("current_speed", "0.0000");
            cmd.arg("average_speed", "0.0000");
            cmd.arg("runtime", 0);
        }
        out.push(cmd.into_packet());
        0
    }

    /// `ftinitupload` — open a TCP upload slot and hand the client its key.
    pub(super) fn file_init_upload(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_upload_power(),
            known::i_ft_needed_file_upload_power(),
            // Upload compares the values only: a stock 3.13.9 allows a Guest
            // whose power is 0 against a needed power of 0. The other verbs
            // keep the presence rule.
            false,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("name");
        let size = command.number::<u64>("size").unwrap_or(0);
        let overwrite = command.flag("overwrite").unwrap_or(false);

        // An avatar is uploaded to channel 0 at `/avatar` (older clients) or at
        // the official `/avatar_<encoded>` path, capped by
        // `i_client_max_avatar_filesize`. A stock server grants 200000 bytes; 0
        // means no avatar at all. Checked before a key is issued, like the
        // quotas below.
        if channel == 0 {
            let target = match self.avatar_target(client_id, command, &path) {
                Ok(Some(target)) => target,
                Ok(None) => String::new(),
                Err(code) => return code,
            };
            if !target.is_empty() {
                let caller = self.caller_uid(client_id);
                // The official path names the uploader's own avatar. Refusing a
                // other uid stops an upload from overwriting another client's
                // picture; deleting someone else's is a separate permission.
                if target != caller {
                    return ERROR_FILE_INVALID_NAME;
                }
                let max = self.world.with_state(|state| {
                    state
                        .effective_permission(
                            client_id,
                            crate::perm::known::i_client_max_avatar_filesize(),
                        )
                        .unwrap_or(0)
                });
                if max <= 0 || size > max as u64 {
                    out.push(missing_permission_packet(
                        crate::perm::known::i_client_max_avatar_filesize(),
                        "",
                    ));
                    return ERROR_INSUFFICIENT_PERMISSIONS;
                }
                let Some((key, port)) = self.transfers.open_upload(
                    client_id,
                    self.server_id,
                    target,
                    0,
                    path.clone(),
                    size,
                ) else {
                    return ERROR_FILE_INVALID_TRANSFER_ID;
                };
                let clientftfid = command.number::<u32>("clientftfid").unwrap_or(0);
                let mut cmd = new_command("notifystartupload");
                cmd.arg("clientftfid", clientftfid);
                cmd.arg("serverftfid", 1);
                cmd.arg("ftkey", &key);
                cmd.arg("port", port);
                cmd.arg("seekpos", 0);
                out.push(cmd.into_packet());
                return 0;
            }
        }
        let files = self.channel_files(channel);
        if !overwrite && files.size(&path).is_some() {
            return ERROR_FILE_ALREADY_EXISTS;
        }
        // The server-wide upload quota, when one is set. `0` means unlimited,
        // which is what a stock server reports; a quota the operator set is a
        // limit, not a display field.
        let (quota, used) = self
            .world
            .with_state(|state| (state.settings.upload_quota, state.bytes_uploaded));
        if quota > 0 && used.saturating_add(size) > quota {
            return ERROR_FILE_SERVER_QUOTA;
        }
        // The per-client quota, in megabytes. `-1` (the stock value) means
        // unlimited; 0 means no uploads at all. A client over it is refused
        // before a key is issued, like the server-wide quota above.
        let per_client_mb = self.world.with_state(|state| {
            state
                .effective_permission(
                    client_id,
                    crate::perm::known::i_ft_quota_mb_upload_per_client(),
                )
                .unwrap_or(-1)
        });
        if per_client_mb >= 0 {
            let limit = per_client_mb as u64 * 1024 * 1024;
            let uploaded = self.transfers.client_uploaded(client_id);
            if uploaded.saturating_add(size) > limit {
                return ERROR_FILE_SERVER_QUOTA;
            }
        }
        // Validate the path before handing out a key: a refused path must not
        // produce a live transfer that fails later on the TCP side.
        if let Err(code) = files.resolve(&path) {
            return code;
        }

        let uid = self.caller_uid(client_id);
        let Some((key, port)) =
            self.transfers
                .open_upload(client_id, self.server_id, uid, channel, path.clone(), size)
        else {
            return ERROR_FILE_INVALID_TRANSFER_ID;
        };
        self.log.record(
            crate::log::Category::FileTransfer,
            format!("upload of `{path}` ({size} bytes) started in channel {channel}"),
        );
        let clientftfid = command.number::<u32>("clientftfid").unwrap_or(0);

        let mut cmd = new_command("notifystartupload");
        cmd.arg("clientftfid", clientftfid);
        cmd.arg("serverftfid", 1);
        cmd.arg("ftkey", &key);
        cmd.arg("port", port);
        cmd.arg("seekpos", 0);
        cmd.arg("proto", 1);
        out.push(cmd.into_packet());
        0
    }

    /// `ftinitdownload` — open a TCP download slot.
    pub(super) fn file_init_download(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        use crate::perm::known;
        if !self.ft_gate(
            client_id,
            known::i_ft_file_download_power(),
            known::i_ft_needed_file_download_power(),
            true,
            out,
        ) {
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // A file command on a password-protected channel needs `cpw`, unless the
        // caller holds `b_ft_ignore_password`.
        if !self.ft_channel_open(client_id, channel, &command.text("cpw")) {
            return ERROR_CHANNEL_INVALID_PASSWORD;
        }
        let path = command.text("name");
        // A channel-0 avatar is keyed by the target uid, which the official
        // `/avatar_<encoded>` path names. That uid goes into the transfer slot
        // so the TCP half reads the right file, not the caller's own.
        if channel == 0 {
            match self.avatar_target(client_id, command, &path) {
                Ok(Some(target)) => {
                    let Some(size) = self.avatar_files().size(&target) else {
                        return ERROR_FILE_NOT_FOUND;
                    };
                    let Some((key, port)) = self.transfers.open_download(
                        client_id,
                        self.server_id,
                        target,
                        0,
                        path.clone(),
                        size,
                    ) else {
                        return ERROR_FILE_INVALID_TRANSFER_ID;
                    };
                    self.log.record(
                        crate::log::Category::FileTransfer,
                        format!("download of `{path}` ({size} bytes) started in channel 0"),
                    );
                    let clientftfid = command.number::<u32>("clientftfid").unwrap_or(0);
                    let mut cmd = new_command("notifystartdownload");
                    cmd.arg("clientftfid", clientftfid);
                    cmd.arg("serverftfid", 1);
                    cmd.arg("ftkey", &key);
                    cmd.arg("port", port);
                    cmd.arg("size", size);
                    cmd.arg("proto", 1);
                    out.push(cmd.into_packet());
                    return 0;
                }
                Ok(None) => {}
                Err(code) => return code,
            }
        }
        let files = self.channel_files(channel);
        let Some(size) = files.size(&path) else {
            return ERROR_FILE_NOT_FOUND;
        };
        // The download half of the quota, checked the same way the upload half
        // is: `0` means unlimited, and a quota the operator set refuses the
        // transfer instead of being reported and ignored.
        let (quota, used) = self
            .world
            .with_state(|state| (state.settings.download_quota, state.bytes_downloaded));
        if quota > 0 && used.saturating_add(size) > quota {
            return ERROR_FILE_SERVER_QUOTA;
        }
        // The per-client download quota, in megabytes; `-1` is unlimited.
        let per_client_mb = self.world.with_state(|state| {
            state
                .effective_permission(
                    client_id,
                    crate::perm::known::i_ft_quota_mb_download_per_client(),
                )
                .unwrap_or(-1)
        });
        if per_client_mb >= 0 {
            let limit = per_client_mb as u64 * 1024 * 1024;
            let downloaded = self.transfers.client_downloaded(client_id);
            if downloaded.saturating_add(size) > limit {
                return ERROR_FILE_SERVER_QUOTA;
            }
        }

        let uid = self.caller_uid(client_id);
        let Some((key, port)) = self.transfers.open_download(
            client_id,
            self.server_id,
            uid,
            channel,
            path.clone(),
            size,
        ) else {
            return ERROR_FILE_INVALID_TRANSFER_ID;
        };
        self.log.record(
            crate::log::Category::FileTransfer,
            format!("download of `{path}` ({size} bytes) started in channel {channel}"),
        );
        let clientftfid = command.number::<u32>("clientftfid").unwrap_or(0);

        let mut cmd = new_command("notifystartdownload");
        cmd.arg("clientftfid", clientftfid);
        cmd.arg("serverftfid", 1);
        cmd.arg("ftkey", &key);
        cmd.arg("port", port);
        cmd.arg("size", size);
        cmd.arg("proto", 1);
        out.push(cmd.into_packet());
        0
    }

    /// `ftstop` — cancel a transfer that has a key but has not started.
    ///
    /// A client asks for a key, changes its mind, and wants the slot released
    /// rather than left to time out. The key is the only handle: a transfer that
    /// has already connected is owned by the TCP task and is not in the table.
    pub(super) fn file_stop(&self, command: &Command) -> u32 {
        let Some(key) = command.get("ftkey") else {
            return ERROR_PARAMETER_MISSING;
        };
        let key = String::from_utf8_lossy(key).into_owned();
        if !self.transfers.cancel(&key) {
            return ERROR_FILE_INVALID_TRANSFER_ID;
        }
        self.log.record(
            crate::log::Category::FileTransfer,
            "a pending file transfer was cancelled".to_string(),
        );
        0
    }
}
