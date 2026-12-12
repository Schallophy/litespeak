//! The client handle a shell holds as an opaque pointer.
//!
//! One handle owns one connection thread. Every entry point borrows the handle
//! for the duration of the call and never blocks on the network: work is handed
//! to the connection thread through a command channel, and its results come back
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use crate::events::QueuedEvent;
use crate::state::Snapshot;

// Re-exported so the connection thread, the audio engine and the in-file tests
// keep their `crate::handle::...` paths.
pub use litespeak_client_base::handle::{Command, FRAME_SAMPLES, Inner, TextTarget};

pub struct Handle {
    inner: Arc<Inner>,
    /// Dropping this shuts the runtime down; the connection thread is detached
    /// from it and exits when the command channel closes.
    ///
    /// `Option` only so [`Drop`] can take it: a `Runtime` cannot be dropped
    /// inside an async context, and which thread holds the last reference is not
    /// something this type controls.
    runtime: Option<Runtime>,
}

impl Handle {
    /// Says goodbye, then lets the connection go.
    ///
    /// Sends `clientdisconnect` and waits — bounded — for the connection thread
    /// to put it on the wire. Without this the socket closes silently and the
    /// server keeps listing this client until its own timeout, which is the
    /// "disconnected but still visible" ghost every shell otherwise has to
    /// paper over.
    ///
    /// The wait is 150 ms: long enough for a TCP write, far below any ANR
    /// window. It is skipped entirely when there is no live connection to say
    /// goodbye on, which covers account-only sessions and error paths.
    pub fn close(&mut self) {
        if !self.inner.is_connected() {
            return;
        }
        // A previous goodbye on this session (it reconnected since) must not
        // make this one look already sent.
        self.inner.clear_goodbye_sent();
        let _ = self.inner.commands.send(Command::Disconnect);
        let deadline = Instant::now() + Duration::from_millis(150);
        while !self.inner.goodbye_sent() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Handle {
    /// Shuts the runtime down off whichever thread happens to hold the last
    /// reference.
    ///
    /// Same hazard as [`crate::account::AccountEngine`]'s `Drop`, and it was
    /// solved there first: a multi-thread runtime panics when dropped from
    /// inside an async context ("Cannot drop a runtime in a context where
    /// blocking is not allowed"). The C and JNI shells drop sessions on a plain
    /// thread and never saw it, but a Rust shell that keeps a `Session` in a
    /// framework's state (Tauri, Dioxus) drops it from inside a command handler
    /// — that is, on a runtime worker. Moving the shutdown to its own thread
    /// makes it orderly regardless of who got there first.
    fn drop(&mut self) {
        // Nothing is joined: the caller must not wait for shutdown, and a
        // runtime that outlives this handle for a few milliseconds only delays
        // the exit.
        if let Some(runtime) = self.runtime.take() {
            std::thread::spawn(move || drop(runtime));
        }
    }
}

///
/// Bundled rather than passed as six positional `String`s: that is exactly the
/// shape in which a caller silently swaps the server password for the channel
/// password, and the resulting bug reads as "the password is wrong".
#[derive(Clone, Default)]
pub struct ConnectParams {
    pub address: String,
    /// `counterVkey` form, or empty to generate a fresh identity.
    pub identity: String,
    pub nickname: String,
    pub server_password: Option<String>,
    pub channel: Option<String>,
    pub channel_password: Option<String>,
    /// The myTeamSpeak proof to send on `clientinit`, when the caller signed in
    /// first. `None` means the connection carries no identity, which is exactly
    /// what a client that is not signed in does.
    pub myts: Option<crate::MytsProvider>,
    /// The hardware id sent as `hwid` on `clientinit`.
    ///
    /// `None` sends an empty value. A non-empty value identifies the same
    /// installation for a fast reconnect: a second connection with the same
    /// account and hwid replaces a stale session. A different or empty value
    /// is a clone, which is what a test or a deliberately separate install
    /// wants.
    pub hardware_id: Option<String>,
    /// Which signed version tuple to announce. The default (`3.6.3` + `Windows`)
    /// is resolved against the signed table at connect time.
    pub version_profile: crate::VersionChoice,
    /// Privilege key redeemed on `clientinit`, or empty.
    pub privilege_key: String,
    /// Whether the microphone starts muted.
    ///
    /// This has to be decided at `clientinit`, not with a later
    /// `clientupdate`: the initial declaration is what the server records, and
    /// a follow-up update of only this flag is not reliably reflected back in
    /// the client's own state. A shell that wants "join silently" must say so
    /// here.
    pub start_muted: bool,
}

impl std::fmt::Debug for ConnectParams {
    /// Hand-written: the myTeamSpeak provider is a closure, which has no `Debug`.
    /// Nothing sensitive is printed either way — the proof is computed later, per
    /// connection.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectParams")
            .field("address", &self.address)
            .field("nickname", &self.nickname)
            .field("myts", &self.myts.as_ref().map(|_| "<provider>"))
            .field("version_profile", &self.version_profile)
            .field("has_privilege_key", &!self.privilege_key.is_empty())
            .finish_non_exhaustive()
    }
}

impl Handle {
    /// A handle with the account side only — no connection, no socket.
    ///
    /// Every shell needs this: a login screen wants to show bookmarks before the
    /// user has joined anything, and a "sync my settings" button should not
    /// require a server address at all. [`Handle::create`] always spawns a
    /// connection task, which would sit there failing on a dummy address.
    ///
    /// Commands that only make sense over a connection (`send_text`, `upload`,
    /// …) are reported as `command_error` rather than silently dropped: a caller
    /// that wired a button to one gets an answer it can show.
    pub fn account_only(config: crate::account::AccountConfig) -> Result<Handle, String> {
        Handle::account_only_with_http(config, crate::account::http::Http::new())
    }

    /// [`Handle::account_only`] against a given HTTP client.
    ///
    /// The whole point is to reach the command surface — `exec` → dispatch →
    /// handler — from a test that stands up a recorded server, instead of calling
    /// the `account::*` free functions and skipping the handler that decides what
    /// to report. Production passes `Http::new()`; nothing else changes.
    pub fn account_only_with_http(
        config: crate::account::AccountConfig,
        http: crate::account::http::Http,
    ) -> Result<Handle, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("tslib-account-only")
            .build()
            .map_err(|e| format!("failed to start the tokio runtime: {e}"))?;

        let (commands, mut command_rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner::new(commands));

        match crate::account::AccountEngine::with_http(&inner, config, http) {
            Ok(engine) => inner.set_account_engine(Arc::new(engine)),
            Err(e) => return Err(format!("the account side could not be started: {e}")),
        }

        let task_inner = inner.clone();
        runtime.spawn(async move {
            // Drains the queue so the sender never sees a closed channel (which
            // would log a warning on every call) and so a connection-only
            // command produces an event instead of vanishing.
            while let Some(command) = command_rx.recv().await {
                task_inner.push_event(
                    QueuedEvent::new("command_error")
                        .str(
                            "message",
                            format!(
                                "`{}` needs a server connection; this session has none",
                                command_name(&command)
                            ),
                        )
                        .str("missing_permission", ""),
                );
            }
        });

        Ok(Handle {
            inner,
            runtime: Some(runtime),
        })
    }

    /// Starts the connection thread and returns immediately.
    ///
    /// The parameters arrive as one [`ConnectParams`] value rather than six
    /// positionally-identical `String`s, so a caller cannot pass the channel
    /// password where the server password belongs.
    pub fn create(params: ConnectParams) -> Result<Handle, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("tslib")
            .build()
            .map_err(|e| format!("failed to start the tokio runtime: {e}"))?;

        let (commands, command_rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner::new(commands));

        // No account side is created here.
        //
        // It used to be: every connection session started a second runtime with
        // two threads, even though most sessions never sign in. A desktop shell
        // that opens one session per server paid that per tab, and — worse —
        // each session carried its own account state, so switching servers meant
        // logging in again.
        //
        // The account belongs to the application, not to a connection. A shell
        // builds one with `Session::account_only`, signs in once, and either
        // keeps it separate (reading its snapshot and events) or hands it over
        // with `Handle::attach_account`, which is what makes a connection carry
        // the myTS proof and answer account commands. A shell that only wants to
        // talk needs neither.

        // The event queue, the snapshot and the identity all outlive every
        // connection attempt, so a shell keeps reading them across a reconnect.
        // Nothing here is language-specific.
        //
        // The task is wrapped in `catch_unwind`: tsclientlib and the codec sit
        // behind a lot of `unwrap`, and one of them panicking used to abort the
        // process. Now it ends this session and reports what happened, which is
        // the difference between "the app crashes" and "this server fails".
        let task_inner = inner.clone();
        runtime.spawn(async move {
            use futures::FutureExt;

            let outcome = std::panic::AssertUnwindSafe(crate::conn::run(
                task_inner.clone(),
                command_rx,
                params,
            ))
            .catch_unwind()
            .await;

            if let Err(payload) = outcome {
                let reason = panic_message(&*payload);
                log::error!("Connection thread panicked: {reason}");
                task_inner.set_connected(false);
                task_inner.push_event(
                    QueuedEvent::new("error")
                        .str("message", format!("connection thread crashed: {reason}"))
                        .str("kind", "panic")
                        .bool("terminal", true),
                );
            }
        });

        Ok(Handle {
            inner,
            runtime: Some(runtime),
        })
    }

    pub fn inner(&self) -> &Arc<Inner> {
        &self.inner
    }

    pub fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    /// The snapshot's revision, without cloning it.
    ///
    /// A shell that draws the snapshot on its own clock asks this first and
    /// clones only when the answer moved. Comparing revisions costs one
    /// integer and one lock; cloning costs every string in the world.
    pub fn revision(&self) -> u64 {
        self.inner.revision()
    }

    /// Takes every queued event. Never blocks: the queue is locked for the drain
    /// only, not while the caller turns it into its own type.
    pub fn drain_events(&self) -> Vec<QueuedEvent> {
        let mut queue = match self.inner.events.lock() {
            Ok(q) => q,
            Err(poisoned) => poisoned.into_inner(),
        };
        queue.drain(..).collect()
    }

    pub fn snapshot_json(&self) -> String {
        self.inner.snapshot_json()
    }

    /// The snapshot as a typed value, cloned out from under its lock.
    pub fn snapshot(&self) -> Snapshot {
        self.inner.with_state(|snapshot| snapshot.clone())
    }

    pub fn send(&self, command: Command) {
        if self.inner.commands.send(command).is_err() {
            log::warn!("Connection thread is gone; command dropped");
        }
    }
}

/// A stable name for a command, for the error an account-only session reports.
fn command_name(command: &Command) -> &'static str {
    match command {
        Command::Disconnect => "disconnect",
        Command::SendText { .. } => "send_text",
        Command::Poke { .. } => "poke",
        Command::JoinChannel { .. } => "join_channel",
        Command::SetInputMuted(_) => "set_input_muted",
        Command::SetOutputMuted(_) => "set_output_muted",
        Command::SetAway { .. } => "set_away",
        Command::SetNickname(_) => "set_nickname",
        Command::ListFiles { .. } => "list_files",
        Command::Download { .. } => "download",
        Command::Upload { .. } => "upload",
        Command::KickClient { .. } => "kick_client",
        Command::MoveClient { .. } => "move_client",
        Command::BanAdd { .. } => "ban_add",
        Command::BanDelete { .. } => "ban_delete",
        Command::BanList { .. } => "ban_list",
        Command::ChannelCreate { .. } => "channel_create",
        Command::ChannelEdit { .. } => "channel_edit",
        Command::ChannelDelete { .. } => "channel_delete",
        Command::ChannelSubscribe { .. } => "channel_subscribe",
        Command::ComplainAdd { .. } => "complain_add",
        Command::ComplainDelete { .. } => "complain_delete",
        Command::PrivilegeKeyCreate { .. } => "privilege_key_create",
        Command::PrivilegeKeyUse { .. } => "privilege_key_use",
        Command::PrivilegeKeyList => "privilege_key_list",
        Command::SetClientChannelGroup { .. } => "set_client_channel_group",
        Command::OfflineMessageList => "offline_message_list",
        Command::OfflineMessageGet { .. } => "offline_message_get",
        Command::OfflineMessageDelete { .. } => "offline_message_delete",
        Command::OfflineMessageSend { .. } => "offline_message_send",
        Command::ServerVariables => "server_variables",
        Command::ClientVariables { .. } => "client_variables",
        Command::TempPasswordAdd { .. } => "temp_password_add",
        Command::TempPasswordDelete { .. } => "temp_password_delete",
        Command::TempPasswordList => "temp_password_list",
        Command::ClientPermissionList { .. } => "client_permission_list",
        Command::ChannelPermissionList { .. } => "channel_permission_list",
        Command::ClientEdit { .. } => "client_edit",
        Command::ClientUpdate { .. } => "client_update",
        Command::TalkPowerRequest { .. } => "talk_power_request",
        Command::ServerEdit { .. } => "server_edit",
        Command::DeleteFile { .. } => "delete_file",
        Command::RenameFile { .. } => "rename_file",
        Command::CreateDirectory { .. } => "create_directory",
        Command::ServerGroupCreate { .. } => "server_group_create",
        Command::ServerGroupDelete { .. } => "server_group_delete",
        Command::ServerGroupRename { .. } => "server_group_rename",
        Command::ServerGroupAddClient { .. } => "server_group_add_client",
        Command::ServerGroupDelClient { .. } => "server_group_del_client",
        Command::ChannelGroupCreate { .. } => "channel_group_create",
        Command::ChannelGroupDelete { .. } => "channel_group_delete",
        Command::ChannelGroupRename { .. } => "channel_group_rename",
        Command::ChannelClientAddPerm { .. } => "channel_client_add_perm",
        Command::ChannelClientDelPerm { .. } => "channel_client_del_perm",
        Command::ClientDbList { .. } => "client_db_list",
        Command::ClientDbFind { .. } => "client_db_find",
        Command::ClientDbInfo { .. } => "client_db_info",
        Command::OfflineMessageFlag { .. } => "offline_message_flag",
        Command::ServerGroupAddPerm { .. } => "server_group_add_perm",
        Command::ServerGroupDelPerm { .. } => "server_group_del_perm",
        Command::ChannelGroupAddPerm { .. } => "channel_group_add_perm",
        Command::ChannelGroupDelPerm { .. } => "channel_group_del_perm",
        Command::ChannelAddPerm { .. } => "channel_add_perm",
        Command::ChannelDelPerm { .. } => "channel_del_perm",
        Command::ClientDbDelete { .. } => "client_db_delete",
        Command::GlobalMessage { .. } => "global_message",
        Command::PluginInvoke { .. } => "plugin_command",
        Command::RecordStart { .. } => "record_start",
        Command::RecordStop => "record_stop",
        Command::ClientSetServerQueryLogin { .. } => "client_set_server_query_login",
        Command::SetUserPosition { .. } => "set_user_position",
        Command::ClearPositions => "clear_positions",
        Command::LogAdd { .. } => "log_add",
        Command::CustomInfo { .. } => "custom_info",
        Command::CustomSearch { .. } => "custom_search",
        Command::ClientFind { .. } => "client_find",
        Command::PermGet { .. } => "perm_get",
        Command::ServerInfo => "server_info",
        Command::ServerSnapshotCreate => "server_snapshot_create",
        Command::ServerCreate { .. } => "server_create",
        Command::ServerDelete { .. } => "server_delete",
        Command::ServerStart { .. } => "server_start",
        Command::ServerStop { .. } => "server_stop",
        Command::ServerProcessStop { .. } => "server_process_stop",
        Command::InstanceEdit { .. } => "instance_edit",
        Command::ChannelSubscribeAll => "channel_subscribe_all",
        Command::ChannelUnsubscribeAll => "channel_unsubscribe_all",
        Command::ClientDbEdit { .. } => "client_db_edit",
        Command::BanClient { .. } => "ban_client",
        Command::ChannelDescription { .. } => "channel_description",
        Command::ChannelList { .. } => "channel_list",
        Command::ClientDbIdFromUid { .. } => "client_db_id_from_uid",
        Command::PermOverview { .. } => "perm_overview",
        Command::ClientInfo { .. } => "client_info",
        Command::ChannelInfo { .. } => "channel_info",
        Command::ChannelFind { .. } => "channel_find",
        Command::ClientList { .. } => "client_list",
        Command::ServerList { .. } => "server_list",
        Command::WhoAmI => "who_am_i",
        Command::Version => "version",
        Command::HostInfo => "host_info",
        Command::InstanceInfo => "instance_info",
        Command::BindingList { .. } => "binding_list",
        Command::PermIdByName { .. } => "perm_id_by_name",
        Command::PermReset => "perm_reset",
        Command::ServerIdByPort { .. } => "server_id_by_port",
        Command::ChannelMove { .. } => "channel_move",
        Command::ServerGroupCopy { .. } => "server_group_copy",
        Command::ChannelGroupCopy { .. } => "channel_group_copy",
        Command::ServerGroupAutoAddPerm { .. } => "server_group_auto_add_perm",
        Command::ServerGroupAutoDelPerm { .. } => "server_group_auto_del_perm",
        Command::ClientAddPerm { .. } => "client_add_perm",
        Command::ClientDelPerm { .. } => "client_del_perm",
        Command::CustomSet { .. } => "custom_set",
        Command::CustomDelete { .. } => "custom_delete",
        Command::TokenUse { .. } => "token_use",
        Command::PrivilegeKeyDelete { .. } => "privilege_key_delete",
        Command::ServerGroupClientList { .. } => "server_group_client_list",
        Command::ServerGroupPermList { .. } => "server_group_perm_list",
        Command::ChannelGroupClientList { .. } => "channel_group_client_list",
        Command::ChannelGroupPermList { .. } => "channel_group_perm_list",
        Command::ChannelClientPermList { .. } => "channel_client_perm_list",
        Command::ServerGroupsByClient { .. } => "server_groups_by_client",
        Command::ClientIds { .. } => "client_ids",
        Command::ClientNameFromDbId { .. } => "client_name_from_db_id",
        Command::ClientNameFromUid { .. } => "client_name_from_uid",
        Command::ClientUidFromClid { .. } => "client_uid_from_clid",
        Command::ClientConnectionInfo { .. } => "client_connection_info",
        Command::ServerConnectionInfo => "server_connection_info",
        Command::FileInfo { .. } => "file_info",
        Command::PermFind { .. } => "perm_find",
        Command::PermList => "perm_list",
        Command::LogView { .. } => "log_view",
        Command::TokenAdd { .. } => "token_add",
        Command::TokenList => "token_list",
        Command::TokenDelete { .. } => "token_delete",
        Command::ComplainList { .. } => "complain_list",
        Command::ClientChatClose { .. } => "client_chat_close",
        Command::FiletransferList => "filetransfer_list",
        Command::StopFiletransfer { .. } => "stop_filetransfer",
        Command::FetchIcon { .. } => "fetch_icon",
        Command::SetAudioEnabled(_) => "audio_enabled",
        Command::SetMicGain(_) => "set_mic_gain",
        Command::SetUserVolume { .. } => "set_user_volume",
        Command::SetWhisperTargets { .. } => "set_whisper_targets",
    }
}

/// Turns a panic payload into something worth showing a user.
///
/// `panic!` carries either a `&str` or a formatted `String` depending on the
/// macro form used, and anything else (a custom `Box<dyn Any>`) is not readable
/// at all — in which case the honest answer is that we do not know.
pub fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown cause (panic payload was not a string)".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use litespeak_client_base::handle::{
        MAX_QUEUED_EVENTS, MAX_QUEUED_SAMPLES, is_recoverable_from_snapshot,
    };

    /// The capture queue never grows past its budget.
    ///
    /// A shell that hands over more audio than the whole queue holds — a
    /// second of it, say — must not push the queue past the limit and leave it
    /// there: every later frame would then be dropped instead of sent.
    #[test]
    fn the_capture_queue_stays_within_its_budget() {
        let (inner, _rx) = inner();

        // More than the whole budget in one call.
        let oversized = vec![7i16; MAX_QUEUED_SAMPLES * 3];
        inner.push_capture(&oversized);

        let mut taken = 0usize;
        while inner.take_capture_frame().is_some() {
            taken += FRAME_SAMPLES;
        }
        assert_eq!(
            taken, MAX_QUEUED_SAMPLES,
            "the queue held more than its budget"
        );
    }

    /// Repeated pushes at the frame size also stay bounded.
    #[test]
    fn many_frames_are_bounded() {
        let (inner, _rx) = inner();
        let frame = vec![1i16; FRAME_SAMPLES];
        for _ in 0..100 {
            inner.push_capture(&frame);
        }
        let mut taken = 0usize;
        while inner.take_capture_frame().is_some() {
            taken += FRAME_SAMPLES;
        }
        assert_eq!(taken, MAX_QUEUED_SAMPLES);
    }

    /// The newest audio is what survives: a dropped oldest frame is a gap, a
    /// dropped newest one is latency.
    #[test]
    fn the_newest_audio_survives() {
        let (inner, _rx) = inner();
        // Fill with an old value, then push a distinguishable new block.
        inner.push_capture(&vec![1i16; MAX_QUEUED_SAMPLES]);
        inner.push_capture(&vec![9i16; FRAME_SAMPLES]);

        // The first frame out is old audio (the queue drains from the front),
        // and the last is the new block.
        let mut last = Vec::new();
        while let Some(frame) = inner.take_capture_frame() {
            last = frame;
        }
        assert!(last.iter().all(|s| *s == 9), "the newest frame was dropped");
    }

    fn inner() -> (Arc<Inner>, mpsc::UnboundedReceiver<Command>) {
        let (commands, rx) = mpsc::unbounded_channel();
        (Arc::new(Inner::new(commands)), rx)
    }

    fn kinds(inner: &Inner) -> Vec<String> {
        let queue = inner.events.lock().unwrap_or_else(|e| e.into_inner());
        queue.iter().map(|event| event.kind.clone()).collect()
    }

    #[test]
    fn a_small_burst_is_kept_in_order() {
        let (inner, _rx) = inner();
        for index in 0..10 {
            inner.push_event(QueuedEvent::new("text_message").int("n", index));
        }
        assert_eq!(kinds(&inner).len(), 10);
    }

    #[test]
    fn a_flood_drops_state_events_before_messages() {
        let (inner, _rx) = inner();
        // One message that must survive, then enough state events to overflow.
        inner.push_event(QueuedEvent::new("text_message").str("message", "keep me"));
        for _ in 0..MAX_QUEUED_EVENTS {
            inner.push_event(QueuedEvent::new("user_moved"));
        }

        let queue = kinds(&inner);
        assert!(
            queue.len() <= MAX_QUEUED_EVENTS,
            "queue must stay bounded, got {}",
            queue.len()
        );
        assert!(
            queue.contains(&"text_message".to_string()),
            "the message is unrecoverable and must survive a flood of state events"
        );
    }

    #[test]
    fn a_flood_of_unrecoverable_events_still_stays_bounded() {
        let (inner, _rx) = inner();
        // Nothing here can be reconstructed from the snapshot, so the oldest has
        // to go — growing without bound is the worse outcome.
        for index in 0..(MAX_QUEUED_EVENTS + 50) {
            inner.push_event(QueuedEvent::new("text_message").int("n", index as i32));
        }
        let queue = kinds(&inner);
        assert_eq!(queue.len(), MAX_QUEUED_EVENTS);
    }

    #[test]
    fn draining_empties_the_queue() {
        let (inner, _rx) = inner();
        inner.push_event(QueuedEvent::new("text_message"));
        let handle = Handle {
            inner: inner.clone(),
            runtime: None,
        };
        assert_eq!(handle.drain_events().len(), 1);
        assert!(handle.drain_events().is_empty());
    }

    #[test]
    fn only_state_events_count_as_recoverable() {
        for kind in [
            "connected",
            "disconnected",
            "user_joined",
            "user_left",
            "user_moved",
            "user_renamed",
            "user_mute_changed",
            "user_away_changed",
            "channel_created",
            "channel_renamed",
            "channel_removed",
        ] {
            assert!(
                is_recoverable_from_snapshot(kind),
                "{kind} should be recoverable"
            );
        }
        for kind in [
            "text_message",
            "poked",
            "error",
            "command_error",
            "transfer_started",
            "transfer_progress",
            "transfer_done",
            "transfer_error",
            "file_list",
            "account_status",
        ] {
            assert!(
                !is_recoverable_from_snapshot(kind),
                "{kind} carries content the snapshot does not have"
            );
        }
    }

    /// A command the server never answers is reported instead of waited on.
    ///
    /// The failure this guards against is a spinner that never stops: a command
    /// that produces neither `command_ok` nor `command_error` leaves the caller
    /// with no signal at all. The deadline is what turns that silence into an
    /// answer, and it must fire exactly once — a second report would look like
    /// the command failed twice.
    #[test]
    fn an_unanswered_command_is_reported_once() {
        let (inner, _rx) = inner();
        inner.record_command_name(7, "server_info");

        // Not yet: the timeout has not elapsed.
        assert!(
            inner
                .take_expired_commands(std::time::Duration::from_secs(3600))
                .is_empty()
        );

        // Now it has. Zero means "anything recorded is already late".
        let expired = inner.take_expired_commands(std::time::Duration::ZERO);
        assert_eq!(expired, vec![(7, "server_info".to_string())]);

        // The entry is gone, so the same command is not reported again.
        assert!(
            inner
                .take_expired_commands(std::time::Duration::ZERO)
                .is_empty()
        );
    }

    /// A command that answers in time leaves nothing behind.
    ///
    /// Both maps are keyed by the same code, so a reply that takes only one of
    /// them out would leave the other to be reported as a phantom timeout.
    #[test]
    fn an_answered_command_is_not_reported() {
        let (inner, _rx) = inner();
        inner.record_command_name(3, "clientlist");
        assert_eq!(inner.take_command_name(3).as_deref(), Some("clientlist"));
        assert!(
            inner
                .take_expired_commands(std::time::Duration::ZERO)
                .is_empty()
        );
    }

    /// Pruning keeps the side tables to the clients that are on the server.
    ///
    /// The ids are reused after a reconnect, so an entry for a departed client
    /// is not merely stale memory: it is the previous holder's version and
    /// badges handed to whoever the server gives that id to next.
    #[test]
    fn pruning_drops_departed_clients() {
        let (inner, _rx) = inner();
        inner.set_client_details(
            4,
            crate::state::ClientDetails {
                version: "3.6.3".into(),
                platform: "Windows".into(),
                connected_since: 1,
                created: 2,
                ..Default::default()
            },
        );
        inner.set_client_badges(4, vec!["badge".into()]);

        let live: std::collections::HashSet<i32> = [9].into_iter().collect();
        inner.retain_clients(&live);

        assert!(inner.client_details().is_empty());
        assert!(inner.client_badges().is_empty());
    }
}
