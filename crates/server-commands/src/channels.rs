//! Channel lifecycle, movement and subscriptions.

use super::*;

impl Dispatcher {
    pub(super) fn channel_list(
        &self,
        viewer: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let (channels, counts, seconds_empty) = self.world.with_state(|state| {
            let own_channel = state.clients.get(&viewer).map(|c| c.channel).unwrap_or(0);
            let counts: BTreeMap<u64, u32> =
                state.clients.values().fold(BTreeMap::new(), |mut acc, c| {
                    *acc.entry(c.channel).or_insert(0) += 1;
                    acc
                });
            let threshold = state.settings.min_clients_in_channel_before_forced_silence;
            let channels = State::ordered_channel_ids(&state.channels)
                .into_iter()
                .filter_map(|id| state.channels.get(&id))
                // A private channel is hidden from a viewer that is not in it.
                // The query (client 0) is not in any channel and sees all of
                // them, which is what an operator needs.
                .filter(|channel| !channel.is_private || viewer == 0 || channel.id == own_channel)
                .map(|channel| {
                    let mut channel = channel.clone();
                    let occupants = counts.get(&channel.id).copied().unwrap_or(0);
                    channel.forced_silence = crate::world::forced_silence(threshold, occupants);
                    channel
                })
                .collect::<Vec<_>>();
            // The sweep maintains the clock; a query before the first sweep
            // starts it here rather than reporting -1 for an empty channel.
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            let mut seconds_empty = BTreeMap::new();
            for channel in &channels {
                if counts.get(&channel.id).copied().unwrap_or(0) > 0 {
                    state.empty_since.remove(&channel.id);
                    seconds_empty.insert(channel.id, -1);
                } else {
                    let since = *state.empty_since.entry(channel.id).or_insert(now);
                    seconds_empty.insert(channel.id, now.saturating_sub(since));
                }
            }
            (channels, counts, seconds_empty)
        });
        if channels.is_empty() {
            return ERROR_DATABASE_EMPTY_RESULT;
        }

        // A ServerQuery caller gets the stock query shape: nameless rows and
        // only the fields its `-topic`/`-flags`/... switches asked for. The
        // desktop client keeps the named notification with its fixed field
        // set; the client parser rejects a row missing any of those.
        if viewer == 0 {
            let options = ChannelListOptions::from_command(command);
            let mut cmd = nameless();
            for (i, channel) in channels.iter().enumerate() {
                if i > 0 {
                    cmd.start_new_part();
                }
                let family = channel_family_clients(channel.id, &channels, &counts);
                write_channel_list_query_part(
                    &mut cmd,
                    channel,
                    counts.get(&channel.id).copied().unwrap_or(0),
                    family,
                    seconds_empty.get(&channel.id).copied().unwrap_or(-1),
                    &options,
                );
            }
            out.push(cmd.into_packet());
        } else {
            let mut cmd = new_command("channellist");
            for (i, channel) in channels.iter().enumerate() {
                if i > 0 {
                    cmd.start_new_part();
                }
                write_channel_list_part(
                    &mut cmd,
                    channel,
                    counts.get(&channel.id).copied().unwrap_or(0),
                    self.codec_encryption_mode(),
                );
            }
            out.push(cmd.into_packet());
        }
        0
    }

    pub(super) fn channel_info(
        &self,
        _client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(channel_id) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        let Some((channel, seconds_empty)) = self.world.with_state(|state| {
            let mut channel = state.channels.get(&channel_id)?.clone();
            let occupants = state
                .clients
                .values()
                .filter(|c| c.channel == channel_id)
                .count();
            channel.forced_silence = crate::world::forced_silence(
                state.settings.min_clients_in_channel_before_forced_silence,
                occupants as u32,
            );
            let seconds = if occupants > 0 {
                state.empty_since.remove(&channel_id);
                -1
            } else {
                let now = time::OffsetDateTime::now_utc().unix_timestamp();
                let since = *state.empty_since.entry(channel_id).or_insert(now);
                now.saturating_sub(since)
            };
            Some((channel, seconds))
        }) else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let mut cmd = nameless();
        let filepath = self
            .files_dir
            .join(format!("virtualserver_{}", self.server_id))
            .join(format!("channel_{}", channel.id))
            .display()
            .to_string();
        write_channel_info_part(
            &mut cmd,
            &channel,
            self.codec_encryption_mode(),
            &filepath,
            seconds_empty,
        );
        out.push(cmd.into_packet());
        0
    }

    pub(super) fn channel_create(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let name = command.text("channel_name");
        if name.is_empty() {
            return ERROR_PARAMETER_MISSING;
        }
        let parent = command.number::<u64>("cpid").unwrap_or(0);
        // The tree depth a client may create is capped by `i_channel_max_depth`
        // (and floored by `i_channel_min_depth`). `-1` means no limit, which is
        // the stock admin value.
        let (max_depth, min_depth) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(client_id, crate::perm::known::i_channel_max_depth())
                    .unwrap_or(0),
                state
                    .effective_permission(client_id, crate::perm::known::i_channel_min_depth())
                    .unwrap_or(0),
            )
        });
        if parent != 0 {
            let depth = self.world.with_state(|state| state.channel_depth(parent));
            // `depth` is the parent's own depth (0 for a top-level parent), so a
            // child of it sits at `depth + 1`.
            let child_depth = depth + 1;
            if max_depth >= 0 && child_depth > max_depth as i64 {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_max_depth(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
            if child_depth < min_depth as i64 {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_min_depth(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        let topic = command.text("channel_topic");
        let description = command.text("channel_description");
        // The wire has two lifetime flags and no explicit "temporary" one:
        // permanent if `channel_flag_permanent` is set, semi-permanent if
        // `channel_flag_semi_permanent` is, otherwise temporary. A create with
        // only a name is therefore temporary, not permanent.
        let is_permanent = command.flag("channel_flag_permanent").unwrap_or(false);
        let is_semi = command.flag("channel_flag_semi_permanent").unwrap_or(false) && !is_permanent;
        let type_permid = if is_permanent {
            crate::perm::known::b_channel_create_permanent()
        } else if is_semi {
            crate::perm::known::b_channel_create_semi_permanent()
        } else {
            crate::perm::known::b_channel_create_temporary()
        };
        if !self.permits(client_id, type_permid) {
            out.push(missing_permission_packet(type_permid, ""));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let password = command.text("channel_password");
        let max_clients = command.number::<i64>("channel_maxclients").unwrap_or(-1);
        let max_family_clients = command
            .number::<i64>("channel_maxfamilyclients")
            .unwrap_or(-1);
        let needed_talk_power = command
            .number::<i32>("channel_needed_talk_power")
            .unwrap_or(0);
        // Creating a channel that requires talk power is the same permission as
        // raising it afterwards; a non-zero value is refused without it.
        if needed_talk_power > 0 {
            let permid = crate::perm::known::b_channel_modify_needed_talk_power();
            if !self
                .world
                .with_state(|state| state.client_allows(client_id, permid))
            {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // The voice settings and display extras a client can send on create.
        // Ignoring them meant the channel was made with the stock codec and no
        // phonetic name, and the client's own `channelcreate` echoed back the
        // values it had asked for — which then vanished on the next listing.
        // The stock default for a new channel is Opus Voice (4); the default
        // channel happens to use Opus Music (5), which made a name-only create
        // demand the Opus-Music right that Guest and Normal do not hold.
        let codec = command.number::<u32>("channel_codec").unwrap_or(4);
        let requested_quality = command.number::<u32>("channel_codec_quality");
        let codec_quality = requested_quality.unwrap_or(10);
        // Creating a channel with a codec needs the right for *that* codec, not
        // just the right to create a channel. A stock Guest holds only the Opus
        // voice one.
        if let Some(permid) = Self::codec_create_permission(codec)
            && !self.permits(client_id, permid)
        {
            out.push(missing_permission_packet(permid, ""));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        // The quality ceiling and latency floor are per-permission caps: a client
        // may not create a channel at a quality above
        // `i_channel_create_modify_with_codec_maxquality` or a latency below
        // `..._latency_factor_min`. Both are compared against the value sent.
        let (max_quality, min_latency) = self.world.with_state(|state| {
            (
                state
                    .highest_permission(
                        client_id,
                        crate::perm::known::i_channel_create_modify_with_codec_maxquality(),
                    )
                    .unwrap_or(10),
                state
                    .highest_permission(
                        client_id,
                        crate::perm::known::i_channel_create_modify_with_codec_latency_factor_min(),
                    )
                    .unwrap_or(0),
            )
        });
        // The cap only applies to a quality the caller actually sent. A stock
        // Guest's cap is 7 while the protocol's default quality is 10, and a real
        // 3.13.9 lets a guest create a channel with no explicit quality — so
        // comparing the default against the cap would refuse a guest something
        // the real server allows.
        if let Some(quality) = requested_quality
            && quality as i32 > max_quality
        {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_create_modify_with_codec_maxquality(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let latency = command
            .number::<u32>("channel_codec_latency_factor")
            .unwrap_or(1);
        if (latency as i32) < min_latency {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_create_modify_with_codec_latency_factor_min(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        // `channel_delete_delay` on a temporary channel needs
        // `i_channel_create_modify_with_temp_delete_delay` to set a value above
        // the server default.
        if let Some(delay) = command.number::<u32>("channel_delete_delay") {
            let limit = self.world.with_state(|state| {
                state
                    .effective_permission(
                        client_id,
                        crate::perm::known::i_channel_create_modify_with_temp_delete_delay(),
                    )
                    .unwrap_or(i32::MAX)
            });
            if limit >= 0 && delay as i32 > limit {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_create_modify_with_temp_delete_delay(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // `channel_delete_delay` is optional; a temporary channel that does not
        // name one gets the server's default, which is what
        // `virtualserver_channel_temp_delete_delay_default` is for. A permanent
        // channel has no delay to inherit.
        let requested_delay = command.number::<u32>("channel_delete_delay");
        let name_phonetic = command.text("channel_name_phonetic");
        let requested_order = command.number::<u64>("channel_order");
        // A private channel is hidden from clients that are not in it; the
        // field is stored so the list and the tree can honour it.
        let is_private = command.flag("channel_flag_private").unwrap_or(false);
        // Per-channel voice encryption is a property of the channel; the server
        // mode still overrides it.
        let is_unencrypted = command.flag("channel_codec_is_unencrypted").unwrap_or(true);

        let created = self.world.with_state(|state| {
            if parent != 0 && !state.channels.contains_key(&parent) {
                return None;
            }
            let delete_delay = requested_delay.unwrap_or(if is_permanent || is_semi {
                0
            } else {
                state.settings.channel_temp_delete_delay_default
            });
            let id = state.next_channel_id();
            // An explicit `channel_order` names the previous sibling; without
            // one the channel goes after the last sibling, which is the id the
            // official server writes as the new `channel_order`.
            let order = requested_order.unwrap_or_else(|| {
                State::ordered_sibling_ids(&state.channels, parent)
                    .last()
                    .copied()
                    .unwrap_or(0)
            });
            let channel = Channel {
                id,
                permissions: BTreeMap::new(),
                parent,
                name,
                topic,
                description,
                order,
                codec,
                codec_quality,
                max_clients,
                max_family_clients,
                needed_talk_power,
                is_default: false,
                is_private,
                is_unencrypted,
                is_permanent,
                is_semi,
                has_password: !password.is_empty(),
                password,
                created_at: time::OffsetDateTime::now_utc().unix_timestamp(),
                delete_delay,
                name_phonetic,
                unique_identifier: String::new(),
                // Filled in by the reply, which knows the population and the
                // server setting.
                forced_silence: false,
            };
            state.channels.insert(id, channel.clone());
            Some(channel)
        });
        let Some(channel) = created else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let packet = channel_created_packet(
            &channel,
            client_id,
            &self.invoker(client_id),
            self.codec_encryption_mode(),
        );

        // The creator learns the id from this notification, so it is sent to
        // everyone including them.
        out.push(packet.clone());
        self.world
            .broadcast_event(Some(client_id), &packet, EventCategory::Channel(channel.id));

        // A stock server moves the creator into a new temporary channel. The
        // channel exists only while someone is in it, so leaving the creator
        // behind would hand them a channel the sweep deletes a second later.
        // Semi-permanent and permanent channels stay where the creator is.
        if !is_permanent && !is_semi {
            let moved = self.world.with_state(|state| {
                let from = state.clients.get(&client_id)?.channel;
                let may_retain = state.channels.get(&from).is_some_and(|c| !c.is_private);
                let client = state.clients.get_mut(&client_id)?;
                client.move_to_channel(channel.id, may_retain);
                Some((from, client.clone()))
            });
            if let Some((from, client)) = moved {
                let (invoker_name, invoker_uid) = self.invoker(client_id);
                let mut cmd = new_command("notifyclientmoved");
                cmd.arg("clid", client.id);
                cmd.arg("reasonid", 1);
                cmd.arg("cfid", from);
                cmd.arg("ctid", channel.id);
                cmd.arg("invokerid", client_id);
                cmd.arg("invokername", &invoker_name);
                cmd.arg("invokeruid", &invoker_uid);
                let packet = cmd.into_packet();
                self.dispatch_member_move(client_id, &client, from, &packet, out);
            }
        }

        self.log.record(
            crate::logs::Category::Channel,
            format!("channel `{}` ({}) created", channel.name, channel.id),
        );
        0
    }

    pub(super) fn channel_edit(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(channel_id) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        // A channel can raise the bar for editing it with
        // `i_channel_needed_modify_power`, compared against the caller's
        // `i_channel_modify_power`. The field permissions below decide *what*
        // may change; this decides whether this caller may touch the channel at
        // all.
        if !self.permits(client_id, crate::perm::known::i_channel_modify_power()) {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_modify_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let (own, needed) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(client_id, crate::perm::known::i_channel_modify_power())
                    .unwrap_or(0),
                state
                    .channels
                    .get(&channel_id)
                    .and_then(|c| {
                        c.permissions
                            .get(&crate::perm::known::i_channel_needed_modify_power())
                    })
                    .map(|g| g.value)
                    .unwrap_or(0),
            )
        });
        if own < needed {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_modify_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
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
        // A password set here replaces the old one; an empty one clears it, which
        // is how a channel is unlocked.
        let password = command
            .get("channel_password")
            .map(|v| String::from_utf8_lossy(v).into_owned());
        let flag_password = command.flag("channel_flag_password");
        // The Edit Channel dialog submits the chosen lifetime as the two
        // flags; permanent=1, semi-permanent=1, or both 0 for temporary.
        let set_permanent = command.flag("channel_flag_permanent");
        let set_semi = command.flag("channel_flag_semi_permanent");
        let max_clients = command.number::<i64>("channel_maxclients");
        let max_family_clients = command.number::<i64>("channel_maxfamilyclients");
        let needed_talk_power = command.number::<i32>("channel_needed_talk_power");
        let codec = command.number::<u32>("channel_codec");
        let codec_quality = command.number::<u32>("channel_codec_quality");
        let delete_delay = command.number::<u32>("channel_delete_delay");
        let name_phonetic = Self::optional_text(command, "channel_name_phonetic");
        // Raising the bar to enter a channel is a permission of its own: without
        // this a guest could set a channel's needed talk power above everyone
        // else's and lock the channel, or lower it and let anyone in.
        if needed_talk_power.is_some() {
            let permid = crate::perm::known::b_channel_modify_needed_talk_power();
            if !self
                .world
                .with_state(|state| state.client_allows(client_id, permid))
            {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // Editing a channel's codec is gated by the field map above
        // (`b_channel_modify_codec*`), not by the *create* rights — those are
        // about making a channel with a codec, which is a different act. The
        // quality ceiling and latency floor still apply, because they bound the
        // value rather than the right to edit.
        if let Some(quality) = codec_quality {
            let max_quality = self.world.with_state(|state| {
                state
                    .highest_permission(
                        client_id,
                        crate::perm::known::i_channel_create_modify_with_codec_maxquality(),
                    )
                    .unwrap_or(10)
            });
            if quality as i32 > max_quality {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_create_modify_with_codec_maxquality(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        if let Some(latency) = command.number::<u32>("channel_codec_latency_factor") {
            let min_latency = self.world.with_state(|state| {
                state
                    .highest_permission(
                        client_id,
                        crate::perm::known::i_channel_create_modify_with_codec_latency_factor_min(),
                    )
                    .unwrap_or(0)
            });
            if (latency as i32) < min_latency {
                out.push(missing_permission_packet(
                    crate::perm::known::i_channel_create_modify_with_codec_latency_factor_min(),
                    "",
                ));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // Turning a channel temporary is a permission of its own: a client that
        // may edit a channel must not be able to make it expire.
        if command.flag("channel_flag_temporary").unwrap_or(false) {
            let permid = crate::perm::known::b_channel_modify_make_temporary();
            if !self.permits(client_id, permid) {
                out.push(missing_permission_packet(permid, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // Marking a channel's codec encrypted, and ending group inheritance, are
        // likewise separate rights.
        let codec_is_unencrypted = command.flag("channel_codec_is_unencrypted");
        if codec_is_unencrypted == Some(false)
            && !self.permits(
                client_id,
                crate::perm::known::b_channel_modify_make_codec_encrypted(),
            )
        {
            out.push(missing_permission_packet(
                crate::perm::known::b_channel_modify_make_codec_encrypted(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        if command.flag("channel_flag_inherit").is_some()
            && !self.permits(
                client_id,
                crate::perm::known::b_channel_group_inheritance_end(),
            )
        {
            out.push(missing_permission_packet(
                crate::perm::known::b_channel_group_inheritance_end(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        // Read before the closure takes ownership of both.
        let password_sent = password.is_some();
        let flag_sent = flag_password.is_some();

        let edited = self.world.with_state(|state| {
            let channel = state.channels.get_mut(&channel_id)?;
            match (set_permanent, set_semi) {
                (Some(true), _) => {
                    channel.is_permanent = true;
                    channel.is_semi = false;
                    channel.delete_delay = 0;
                }
                (_, Some(true)) => {
                    channel.is_permanent = false;
                    channel.is_semi = true;
                    channel.delete_delay = 0;
                }
                (Some(false), Some(false)) => {
                    channel.is_permanent = false;
                    channel.is_semi = false;
                }
                _ => {}
            }
            let mut name_changed = false;
            if let Some(name) = name
                && !name.is_empty()
                && channel.name != name
            {
                channel.name = name;
                name_changed = true;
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
            if let Some(password) = password {
                channel.password = password;
                channel.has_password = !channel.password.is_empty();
            }
            if let Some(flag) = flag_password {
                // `channel_flag_password=0` clears the password even when none
                // was sent, which is what a shell's "remove password" does.
                if !flag {
                    channel.password.clear();
                }
                channel.has_password = flag && !channel.password.is_empty();
            }
            if let Some(limit) = max_clients {
                channel.max_clients = limit;
            }
            if let Some(limit) = max_family_clients {
                channel.max_family_clients = limit;
            }
            if let Some(power) = needed_talk_power {
                channel.needed_talk_power = power;
            }
            if let Some(codec) = codec {
                channel.codec = codec;
            }
            if let Some(quality) = codec_quality {
                channel.codec_quality = quality;
            }
            if let Some(value) = codec_is_unencrypted {
                channel.is_unencrypted = value;
            }
            if let Some(delay) = delete_delay {
                channel.delete_delay = delay;
            }
            if let Some(phonetic) = name_phonetic {
                channel.name_phonetic = phonetic;
            }
            // Whether the password changed decides if the separate notification
            // is needed: a client keeps no copy of the password, so the
            // `notifychanneledited` alone does not tell it the lock changed.
            let password_changed = password_sent || flag_sent;
            Some((channel.clone(), password_changed, name_changed))
        });
        let Some((channel, password_changed, name_changed)) = edited else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let (invoker_name, invoker_uid) = self.invoker(client_id);
        let mut cmd = new_command_low("notifychanneledited");
        cmd.arg("cid", channel.id);
        // `Reason::Channeledit` (10): a real edit carries the client that made
        // it. `Reason::Channelupdate` (9) is reserved for the invokerless
        // `channelgetdescription` reply.
        cmd.arg("reasonid", 10);
        cmd.arg("invokerid", client_id);
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        // A channel name restated unchanged is a duplicate to the client's
        // channel book (it checks the name map before removing the old entry),
        // which turns even a no-op `channeledit` into an error that drops the
        // connection. Only a real rename carries the name.
        if name_changed {
            cmd.arg("channel_name", &channel.name);
        }
        cmd.arg("channel_topic", &channel.topic);
        cmd.arg("channel_description", &channel.description);
        cmd.arg("channel_order", channel.order);
        cmd.arg("channel_flag_password", bool_int(channel.has_password));
        cmd.arg("channel_maxclients", channel.max_clients);
        cmd.arg("channel_maxfamilyclients", channel.max_family_clients);
        cmd.arg("channel_needed_talk_power", channel.needed_talk_power);
        cmd.arg("channel_codec", channel.codec);
        cmd.arg("channel_codec_quality", channel.codec_quality);
        cmd.arg("channel_codec_latency_factor", 1);
        cmd.arg(
            "channel_codec_is_unencrypted",
            bool_int(crate::world::channel_is_unencrypted(
                &channel,
                self.codec_encryption_mode(),
            )),
        );
        cmd.arg("channel_delete_delay", channel.delete_delay);
        cmd.arg("channel_name_phonetic", &channel.name_phonetic);
        cmd.arg("channel_flag_default", bool_int(channel.is_default));
        cmd.arg("channel_flag_private", bool_int(channel.is_private));
        cmd.arg("channel_flag_permanent", bool_int(channel.is_permanent));
        cmd.arg("channel_flag_semi_permanent", bool_int(channel.is_semi));
        cmd.arg(
            "channel_flag_maxclients_unlimited",
            bool_int(channel.max_clients < 0),
        );
        cmd.arg(
            "channel_flag_maxfamilyclients_unlimited",
            bool_int(channel.max_family_clients < 0),
        );
        cmd.arg("channel_flag_maxfamilyclients_inherited", 0);
        cmd.arg("channel_icon_id", 0);
        cmd.arg("invokerid", client_id);
        let packet = cmd.into_packet();

        out.push(packet.clone());
        self.world
            .broadcast_event(Some(client_id), &packet, EventCategory::Channel(channel.id));

        if password_changed {
            // `notifychannelpasswordchanged` is its own notification; the client
            // uses it to redraw the lock on the channel rather than wait for a
            // relist.
            let mut changed = new_command("notifychannelpasswordchanged");
            changed.arg("cid", channel.id);
            let changed = changed.into_packet();
            out.push(changed.clone());
            self.world.broadcast_event(
                Some(client_id),
                &changed,
                EventCategory::Channel(channel.id),
            );
        }
        0
    }

    pub(super) fn channel_delete(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(channel_id) = command.number::<u64>("cid") else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        let default_channel = self.world.with_state(|state| state.default_channel());
        if channel_id == default_channel {
            return ERROR_CHANNEL_INVALID_ID;
        }
        // The lifetime decides which delete permission applies: deleting a
        // permanent channel is a different right from deleting a temporary one,
        // and `force` has its own. A caller that may remove a temporary channel
        // should not be able to remove a permanent one.
        let lifetime_permid = self.world.with_state(|state| {
            let channel = state.channels.get(&channel_id)?;
            Some(if channel.is_permanent {
                crate::perm::known::b_channel_delete_permanent()
            } else if channel.delete_delay > 0 {
                crate::perm::known::b_channel_delete_semi_permanent()
            } else {
                crate::perm::known::b_channel_delete_temporary()
            })
        });
        if let Some(permid) = lifetime_permid
            && !self.permits(client_id, permid)
        {
            out.push(missing_permission_packet(permid, ""));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        if command.flag("force").unwrap_or(false) {
            let force = crate::perm::known::b_channel_delete_flag_force();
            if !self.permits(client_id, force) {
                out.push(missing_permission_packet(force, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        }
        // Deleting is a power, compared against the channel's own
        // `i_channel_needed_delete_power`. A channel can raise that bar to keep a
        // lower tier from removing it.
        let (power, needed) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(client_id, crate::perm::known::i_channel_delete_power())
                    .unwrap_or(0),
                state
                    .channels
                    .get(&channel_id)
                    .and_then(|c| {
                        c.permissions
                            .get(&crate::perm::known::i_channel_needed_delete_power())
                    })
                    .map(|g| g.value)
                    .unwrap_or(0),
            )
        });
        if power < needed {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_delete_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        // Without `force`, a channel someone is sitting in is refused rather
        // than emptied: the client expects to have to confirm, and silently
        // moving its occupants is how a delete loses people.
        let force = command.flag("force").unwrap_or(false);
        let occupied = self
            .world
            .with_state(|state| state.clients.values().any(|c| c.channel == channel_id));
        if occupied && !force {
            return ERROR_CHANNEL_NOT_EMPTY;
        }

        let deleted = self.world.with_state(|state| {
            let default_channel = state.default_channel();
            let channel = state.channels.remove(&channel_id)?;
            // Anyone in the channel falls back to the default one.
            for client in state.clients.values_mut() {
                if client.channel == channel_id {
                    client.channel = default_channel;
                }
            }
            Some(channel)
        });
        let Some(channel) = deleted else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        let (invoker_name, invoker_uid) = self.invoker(client_id);
        let mut cmd = new_command("notifychanneldeleted");
        cmd.arg("cid", channel.id);
        cmd.arg("invokerid", client_id);
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        let packet = cmd.into_packet();

        out.push(packet.clone());
        self.world
            .broadcast_event(Some(client_id), &packet, EventCategory::Channel(channel.id));
        self.log.record(
            crate::logs::Category::Channel,
            format!("channel `{}` ({}) deleted", channel.name, channel.id),
        );
        0
    }

    pub(super) fn subscribe(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let requested = command.number::<u64>("cid");
        let result = self.world.with_state(|state| {
            let current = state.clients.get(&client_id).map(|client| client.channel);
            let power = state
                .effective_permission(client_id, crate::perm::known::i_channel_subscribe_power())
                .unwrap_or(0);
            let limit = state
                .effective_permission(
                    client_id,
                    crate::perm::known::i_client_max_channel_subscriptions(),
                )
                .unwrap_or(-1);
            let previous = state
                .clients
                .get(&client_id)
                .and_then(|c| c.subscribed_channels.clone())
                .unwrap_or_else(|| state.channels.keys().copied().collect());
            let retained = state
                .clients
                .get(&client_id)
                .map(|c| c.retained_implicit_channels.clone())
                .unwrap_or_default();
            let mut subscribed = if requested.is_some() {
                previous.clone()
            } else {
                BTreeSet::new()
            };
            let mut acknowledgements = Vec::new();
            let mut arrivals = Vec::new();
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            for (&id, channel) in &state.channels {
                if requested.is_some_and(|wanted| wanted != id) {
                    continue;
                }
                let needed = channel
                    .permissions
                    .get(&crate::perm::known::i_channel_needed_subscribe_power())
                    .map(|grant| grant.value)
                    .unwrap_or(0);
                if power < needed || (channel.is_private && client_id != 0) {
                    if requested.is_some() {
                        return Err(crate::perm::known::i_channel_subscribe_power());
                    }
                    continue;
                }
                if Some(id) == current {
                    if requested.is_none() {
                        // Full mode keeps this room visible even after leaving it.
                        subscribed.insert(id);
                    }
                    continue;
                }
                if limit >= 0
                    && !subscribed.contains(&id)
                    && subscribed
                        .iter()
                        .filter(|&&cid| Some(cid) != current)
                        .count()
                        >= limit as usize
                {
                    return Err(crate::perm::known::i_client_max_channel_subscriptions());
                }
                subscribed.insert(id);
                let occupants = state
                    .clients
                    .values()
                    .filter(|member| member.channel == id && member.client_type == 0);
                let empty_since = if occupants.clone().next().is_none() {
                    Some(now.saturating_sub(*state.empty_since.entry(id).or_insert(now)))
                } else {
                    None
                };
                if !previous.contains(&id) && !retained.contains(&id) {
                    arrivals.extend(occupants.cloned());
                }
                acknowledgements.push((id, empty_since));
            }
            let removed = if requested.is_none() {
                previous
                    .union(&retained)
                    .copied()
                    .filter(|id| {
                        Some(*id) != current
                            && !subscribed.contains(id)
                            && state.channels.contains_key(id)
                    })
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            if let Some(client) = state.clients.get_mut(&client_id) {
                if requested.is_none() {
                    client.retained_implicit_channels.clear();
                } else {
                    client
                        .retained_implicit_channels
                        .retain(|id| !subscribed.contains(id));
                }
                client.subscribed_channels = Some(subscribed);
            }
            Ok((arrivals, acknowledgements, removed))
        });
        let (arrivals, acknowledgements, removed) = match result {
            Ok(result) => result,
            Err(permission) => {
                out.push(missing_permission_packet(permission, ""));
                return ERROR_INSUFFICIENT_PERMISSIONS;
            }
        };
        if let Some(packet) = unsubscribed_channels(removed) {
            out.push(packet);
        }
        for member in arrivals {
            out.push(self.subscription_member(&member));
        }
        if !acknowledgements.is_empty() {
            // Stock sends occupants first, then a single multipart acknowledgement.
            // `es` is seconds empty; it is absent when there are occupants.
            let mut cmd = new_command("notifychannelsubscribed");
            for (i, (id, seconds_empty)) in acknowledgements.into_iter().enumerate() {
                if i > 0 {
                    cmd.start_new_part();
                }
                cmd.arg("cid", id);
                if let Some(seconds) = seconds_empty {
                    cmd.arg("es", seconds);
                }
            }
            out.push(cmd.into_packet());
        }
        0
    }

    pub(super) fn unsubscribe(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let requested = command.number::<u64>("cid");
        let channels = self.world.with_state(|state| {
            let current = state.clients.get(&client_id).map(|client| client.channel);
            let mut watched = state
                .clients
                .get(&client_id)
                .and_then(|c| c.subscribed_channels.clone())
                .unwrap_or_else(|| state.channels.keys().copied().collect());
            let retained = state
                .clients
                .get(&client_id)
                .map(|c| c.retained_implicit_channels.clone())
                .unwrap_or_default();
            let removed = watched
                .union(&retained)
                .copied()
                .filter(|id| {
                    requested.is_none_or(|wanted| *id == wanted) && state.channels.contains_key(id)
                })
                .collect::<Vec<_>>();
            if let Some(client) = state.clients.get_mut(&client_id) {
                for id in &removed {
                    watched.remove(id);
                    client.retained_implicit_channels.remove(id);
                }
                client.subscribed_channels = Some(watched);
            }
            // Never announce removal of the current implicit channel: the
            // client would discard its own ID along with the other members.
            removed
                .into_iter()
                .filter(|&id| Some(id) != current)
                .collect::<Vec<_>>()
        });
        if let Some(packet) = unsubscribed_channels(channels) {
            out.push(packet);
        }
        0
    }

    pub(super) fn channel_find(&self, command: &Command, out: &mut Vec<OutPacket>) -> u32 {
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

    /// `channelmove` — reparent or reorder a channel.
    pub(super) fn channel_move(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        let parent = command.number::<u64>("cpid").unwrap_or(0);
        let order = command.number::<u64>("order").unwrap_or(0);

        let moved = self.world.with_state(|state| {
            if parent != 0 && !state.channels.contains_key(&parent) {
                return None;
            }
            let channel = state.channels.get_mut(&channel)?;
            channel.parent = parent;
            channel.order = order;
            Some((channel.id, channel.parent, channel.order))
        });
        let Some((id, parent, order)) = moved else {
            return ERROR_CHANNEL_INVALID_ID;
        };

        // `notifychannelmoved` declares `invokername` as required: without it the
        // client's parser drops the whole notification, and the tree never
        // learns the channel moved.
        let (invoker_name, invoker_uid) = self.invoker(client_id);
        let mut cmd = new_command("notifychannelmoved");
        cmd.arg("cid", id);
        cmd.arg("cpid", parent);
        cmd.arg("order", order);
        cmd.arg("reasonid", 1);
        cmd.arg("invokerid", client_id);
        cmd.arg("invokername", &invoker_name);
        cmd.arg("invokeruid", &invoker_uid);
        let packet = cmd.into_packet();
        out.push(packet.clone());
        self.world
            .broadcast_event(Some(client_id), &packet, EventCategory::Channel(id));
        0
    }

    /// `channelgetdescription` — answers with `notifychanneledited`.
    pub(super) fn channel_description(
        &self,
        client_id: u16,
        command: &Command,
        out: &mut Vec<OutPacket>,
    ) -> u32 {
        let Some(channel) = command.number::<u64>("cid") else {
            return ERROR_PARAMETER_MISSING;
        };
        // Reading a description is a power, not a boolean: the channel sets a
        // floor with `i_channel_needed_description_view_power`.
        let (power, needed) = self.world.with_state(|state| {
            (
                state
                    .effective_permission(
                        client_id,
                        crate::perm::known::i_channel_description_view_power(),
                    )
                    .unwrap_or(0),
                state
                    .channels
                    .get(&channel)
                    .and_then(|c| {
                        c.permissions
                            .get(&crate::perm::known::i_channel_needed_description_view_power())
                    })
                    .map(|g| g.value)
                    .unwrap_or(0),
            )
        });
        if power < needed {
            out.push(missing_permission_packet(
                crate::perm::known::i_channel_description_view_power(),
                "",
            ));
            return ERROR_INSUFFICIENT_PERMISSIONS;
        }
        let description = self
            .world
            .with_state(|state| state.channels.get(&channel).map(|c| c.description.clone()));
        let Some(description) = description else {
            return ERROR_CHANNEL_INVALID_ID;
        };
        let mut cmd = new_command_low("notifychanneledited");
        cmd.arg("cid", channel);
        // `Reason::Channelupdate` (9) in the client's enum. It asserts exactly
        // this value on the reply to `channelgetdescription`; without it the
        // channel context menu aborts the whole client.
        cmd.arg("reasonid", 9);
        cmd.arg("channel_description", &description);
        out.push(cmd.into_packet());
        0
    }

    /// The channel a file command names, and its file tree.
    pub(super) fn channel_files(&self, channel: u64) -> crate::files::ChannelFiles {
        crate::files::ChannelFiles::new(self.files_base(), self.server_id, channel)
    }
}

fn unsubscribed_channels(channels: Vec<u64>) -> Option<OutPacket> {
    if channels.is_empty() {
        return None;
    }
    let mut cmd = new_command("notifychannelunsubscribed");
    for (i, id) in channels.into_iter().enumerate() {
        if i > 0 {
            cmd.start_new_part();
        }
        cmd.arg("cid", id);
    }
    Some(cmd.into_packet())
}
