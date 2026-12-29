//! Platform-neutral TeamSpeak 3 client session. TS6 compatibility is not
//! guaranteed: the protocol stack targets TS3 and nothing here is TS6-specific.
//!
//! This crate is the whole client minus two things: audio device I/O, and the
//! language binding. It owns one connection, translates tsclientlib's property
//! level book events into semantic events, keeps a snapshot of the server as
//! JSON, buffers voice in both directions, and runs file transfers.
//!
//! Three deliberate choices, all of which exist to keep this crate binding-free:
//!
//! * **No platform types.** Nothing here mentions JNI, Android, `cfretain`, or
//!   any UI class. The shells (`litespeak-jni`, `litespeak-c`) add those.
//! * **Events are a value type, not callbacks.** [`QueuedEvent`] is a plain
//!   struct that serializes to a flat JSON object. Every shell pulls with
//!   [`Session::drain_events`] on its own clock; nothing in here ever calls
//!   *into* the host, so there is no re-entrancy to reason about and no thread
//!   the host must know about.
//! * **One command entry point.** [`Session::exec`] takes a name plus JSON
//!   arguments. Adding a feature is a match arm in [`command::parse`] or
//!   [`account::AccountCommand::parse`], never a new exported symbol — so the FFI
//!   surface stays the same size forever.
//!
//! The 20 ms tick is the only clock: one Opus frame in, one playback frame out.

// `unwrap()` in a test points the failure at the right line; in this library it
// would be a panic in the session thread, so it is a build error instead.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]
// Needed for the future combinators in the folded upstream session.
#![recursion_limit = "128"]

pub use litespeak_client_base::{account, command, events, icons, session, state, version};

use litespeak_client_base::files;

mod audio;
mod conn;
mod handle;
mod recording;

use std::sync::Arc;

pub use crate::audio::Position;
pub use crate::events::{QueuedEvent, Value};
pub use crate::handle::{ConnectParams, FRAME_SAMPLES, Handle, Inner, TextTarget, panic_message};
pub use crate::state::{ChannelEntry, FileEntry, ServerEntry, Snapshot, UserEntry};
pub use crate::version::{ResolvedVersion, VersionChoice, VersionEntry};

/// Re-exported so a shell (and the tests) can build an identity from a stored
/// string in the same format [`identity_to_ts_str`] emits, without reaching into
/// the internal session module.
pub use session::Identity;

pub use litespeak_client_base::identity_to_ts_str;

/// Builds the six myTeamSpeak `clientinit` parameters from a connection's
/// handshake IV.
///
/// A closure rather than precomputed strings because the proof signs a
/// per-connection challenge: the IV does not exist until the handshake finishes.
/// [`Session::myts_provider`] produces one from a signed-in session.
pub type MytsProvider =
    std::sync::Arc<dyn Fn(&[u8]) -> Option<crate::session::MytsParams> + Send + Sync>;

/// The upstream revision this library was built against.
///
/// Reported by every shell's "about"/diagnostics call. Support questions about
/// audio or protocol behaviour are unanswerable without it, because two builds a
/// few commits apart can decode the same packet differently.
pub const TS_CLIENTLIB_VERSION: &str = "ee3bc6f";

/// Version of the *shell contract*, not of the session.
///
/// Bumped when the meaning of a symbol or a parameter changes — what a shell
/// must know to call this library correctly — and when a new exported call
/// would be missing from an older library a newer shell is pointed at.
/// Additive JSON fields do not count: a shell that ignores a new key is still
/// correct. The number is defined once here and re-exported by the C and JNI
/// crates so a shell can read it from any binding without a second copy, which
/// is what makes a stale `.so` detectable at startup instead of as confusing
/// half-working behaviour.
///
/// 2: the C and JNI shells gained account-only constructors and a connect that
/// carries the myTeamSpeak proof into `clientinit` (`litespeak_create_account` /
/// `litespeak_create_with_account`, and the two JNI equivalents).
/// 3: the JNI create calls take a `version` argument (the announced client
/// version profile).
/// 4: the JNI create calls take a `token` argument (a privilege key to redeem).
/// 5: the version is a `(version number, platform)` pair instead of a fixed
/// profile name. The JNI create calls take a `platform` argument after
/// `version`, and the two `nativeVersion*` calls expose the table for the
/// settings UI. `VersionProfile` is gone; the C JSON takes `version` +
/// `platform`.
pub const ABI_VERSION: u32 = 8;

/// How to open a session.
///
/// The passwords and the channel are kept as separate fields on purpose: the
/// server password unlocks the server, the channel password unlocks the channel
/// the client lands in, and a server may require either, both, or neither.
#[derive(Clone, Default)]
pub struct SessionConfig {
    /// `host`, `host:port`, or `host:port?channel=…` as tsclientlib parses it.
    pub address: String,
    /// A TS3 identity (`counterVkey` or plain base64 key), or empty to generate
    /// a fresh one. Reusing it is what keeps the UID stable across launches.
    pub identity: String,
    pub nickname: String,
    pub server_password: Option<String>,
    pub channel: Option<String>,
    pub channel_password: Option<String>,
    /// The hardware id sent as `hwid` on `clientinit`.
    ///
    /// `None` sends an empty value. The server treats a non-empty hwid as the
    /// same installation for a fast reconnect; a shell that wants that
    /// behaviour should pass the same stable value on both connections. An
    /// empty value is a clone, which is the safe default for two independent
    /// installations or two sessions that cannot prove they share a machine.
    pub hardware_id: Option<String>,
    /// The version number + platform to announce. Resolved against the signed
    /// table at connect time to the full version text and its signature; the
    /// default (`3.6.3` + `Windows`) is what this library has always sent.
    pub version: VersionChoice,
    /// A privilege key (`token=…`) to redeem on `clientinit`, or empty.
    ///
    /// This is how a first connection gains server groups (an admin identity in
    /// particular). It is single-use: the server consumes it and later logins
    /// are authorised by the UID it granted rights to.
    pub privilege_key: String,
    /// Whether the microphone is muted from the moment the client appears on the
    /// server.
    ///
    /// Decided at `clientinit`, because that is what the server records: a
    /// later update of only the mute flag is not reflected back in our own
    /// client state, so the member list kept showing an open microphone while
    /// audio was already muted.
    pub start_muted: bool,
}

impl std::fmt::Debug for SessionConfig {
    /// Redacts the identity, passwords, privilege key and hardware id: all of
    /// them are secrets or stable machine fingerprints, and a shell that logs
    /// its config must not leak them.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionConfig")
            .field("address", &self.address)
            .field("has_identity", &!self.identity.is_empty())
            .field("nickname", &self.nickname)
            .field("has_server_password", &self.server_password.is_some())
            .field("channel", &self.channel)
            .field("has_channel_password", &self.channel_password.is_some())
            .field("version", &self.version)
            .field("has_privilege_key", &!self.privilege_key.is_empty())
            .field("start_muted", &self.start_muted)
            .field("hardware_id", &self.hardware_id.as_ref().map(|_| "<set>"))
            .finish()
    }
}

/// One live session. Dropping it closes the connection and stops the thread.
pub struct Session {
    handle: handle::Handle,
}

impl Session {
    /// A session with the account side only: no connection, no address, no
    /// socket. Login, bookmarks and backups all work through it.
    ///
    /// This exists because the account is not part of the connection: a login
    /// screen must be able to show bookmarks before the user has joined a
    /// server, and a "sync my settings" button must not need a server address at
    /// all. Commands that do need a connection are reported as `command_error`.
    pub fn account_only(config: account::AccountConfig) -> Result<Session, String> {
        Ok(Session {
            handle: handle::Handle::account_only(config)?,
        })
    }

    /// [`Session::account_only`] against a given HTTP client.
    ///
    /// For a test that needs the **command** surface — `exec("sync_bookmark_move",
    /// …)` — pointed at a recorded server, so the handler and the write loop are
    /// exercised rather than only the `account::*` free functions they call.
    pub fn account_only_with_http(
        config: account::AccountConfig,
        http: account::http::Http,
    ) -> Result<Session, String> {
        Ok(Session {
            handle: handle::Handle::account_only_with_http(config, http)?,
        })
    }

    /// Starts the connection thread and returns immediately. Connection
    /// progress arrives as events; only argument rejection is returned here.
    pub fn connect(config: SessionConfig) -> Result<Session, String> {
        Session::connect_with_myts(config, None)
    }

    /// Like [`Session::connect`], but carries a myTeamSpeak proof from the first
    /// packet.
    ///
    /// The provider comes from [`Session::myts_provider`] on a session that is
    /// already signed in. Passing `None` is exactly `connect`.
    pub fn connect_with_myts(
        config: SessionConfig,
        myts: Option<MytsProvider>,
    ) -> Result<Session, String> {
        Session::connect_attached(config, myts, None)
    }

    /// Connects and attaches an existing account to the new session.
    ///
    /// This is the shape a shell that switches servers wants. The account is
    /// **shared, not owned**: it keeps running when this connection is dropped,
    /// so the next `connect_attached` with the same `account` carries the same
    /// sign-in, the same bookmarks and the same myTS identity — no second login,
    /// no second runtime.
    ///
    /// The proof is taken from the account here rather than by the caller, so a
    /// shell cannot forget it and end up connected without a badge.
    pub fn connect_with_account(
        config: SessionConfig,
        account: &Session,
    ) -> Result<Session, String> {
        let myts = account.myts_provider();
        Session::connect_attached(config, myts, account.handle.inner().account_engine())
    }

    fn connect_attached(
        config: SessionConfig,
        myts: Option<MytsProvider>,
        account: Option<Arc<crate::account::AccountEngine>>,
    ) -> Result<Session, String> {
        // `SessionConfig` is the shell's own vocabulary; `ConnectParams` is the
        // connection thread's. Copying field by field here keeps the two names
        // apart — a shell that says `server_password` never has to know that the
        // loop calls it something else.
        let handle = handle::Handle::create_attached(
            handle::ConnectParams {
                address: config.address,
                identity: config.identity,
                nickname: config.nickname,
                server_password: config.server_password,
                channel: config.channel,
                channel_password: config.channel_password,
                version_profile: config.version,
                privilege_key: config.privilege_key,
                start_muted: config.start_muted,
                myts,
                hardware_id: config.hardware_id,
            },
            account,
        )?;
        Ok(Session { handle })
    }

    /// Says goodbye and frees the handle.
    ///
    /// The same teardown as dropping it, except the server is told first:
    /// `clientdisconnect` goes out, and the socket is closed only after it is
    /// on the wire (bounded to 150 ms). Dropping without this leaves the server
    /// listing the client until its own timeout.
    pub fn close(mut self) {
        self.handle.close();
    }

    /// A provider for the six myTeamSpeak `clientinit` parameters, if this
    /// session is signed in with an identity.
    ///
    /// Needed because a connection has to carry the proof from the *first* packet
    /// (`clientinit`), while the login that produces it happens on the account
    /// side. A shell signs in with `account_only`, takes this, and hands it to
    /// `connect` — the official client's order is sign in, then connect.
    ///
    /// The closure captures the identity, never the session: the proof is signed
    /// per connection with the handshake IV it is given.
    pub fn myts_provider(&self) -> Option<MytsProvider> {
        let engine = self.handle.inner().account_engine()?;
        let identity = engine.identity()?;
        // The CONFIG item's badge list travels with the account, so the phone
        // does not need the official client's settings.db to show them.
        let signed_badges = engine.signed_badges();
        log::debug!("Account announces {} signed badge(s)", signed_badges.len());
        let signed_badges = signed_badges.join(",");
        Some(std::sync::Arc::new(move |iv: &[u8]| {
            let params = identity.params(iv);
            Some(crate::session::MytsParams {
                my_teamspeak_id: params.my_teamspeak_id,
                ac_time: params.ac_time,
                user_pub_key: params.user_pub_key,
                auth_sign: params.auth_sign,
                pub_sign: params.pub_sign,
                pub_sign_cert: params.pub_sign_cert,
                signed_badges: signed_badges.clone(),
            })
        }))
    }

    /// Points the account side at the local database and backup directory.
    ///
    /// Same effect as the `account_config` command, for a Rust caller that would
    /// rather not round-trip through JSON. `None` in either field means "probe the
    /// platform default".
    pub fn set_account_config(&self, config: account::AccountConfig) {
        if let Some(engine) = self.handle.inner().account_engine() {
            engine.set_config(config);
        }
    }

    /// Returns the synced identity associated with an address if it can be
    /// resolved from the current account state.
    pub fn account_identity_for_server(&self, address: &str) -> Option<String> {
        self.handle
            .inner()
            .account_engine()?
            .cached_identity_for_server(address)
    }

    /// Returns the requested bookmark from the last account sync, including
    /// its passwords, without putting them in the account snapshot.
    pub fn account_bookmark(
        &self,
        uuid: &str,
    ) -> account::AccountResult<Option<account::sync::Bookmark>> {
        let engine = self.handle.inner().account_engine().ok_or_else(|| {
            account::AccountError::new(
                account::kind::NOT_LOGGED_IN,
                "this session has no account side",
            )
        })?;
        engine.cached_bookmark(uuid)
    }

    /// Fetches the signed-in account's myTeamSpeak avatar.
    ///
    /// `Ok(None)` means this account has no avatar. A failure means the session
    /// is not signed in or the service/storage host could not be reached. The
    /// call blocks for the duration of one signed-URL exchange plus one image
    /// download, so a UI thread should call it off its render path.
    ///
    /// The bytes are not part of the snapshot: a 50 Hz state poll must not carry
    /// an image, and only a page that draws one needs it.
    pub fn account_avatar(&self) -> account::AccountResult<Option<account::Avatar>> {
        match self.handle.inner().account_engine() {
            Some(engine) => engine.avatar(),
            None => Err(account::AccountError::new(
                account::kind::NOT_LOGGED_IN,
                "this session has no account side; create it with account_only or attach one",
            )),
        }
    }

    /// A handle for fetching myTeamSpeak avatars without holding the session.
    ///
    /// `None` when this session has no account side. Each fetch blocks on one
    /// signed-URL exchange and one image download, so a shell hands this to a
    /// worker thread rather than calling it while drawing.
    pub fn avatar_source(&self) -> Option<AvatarSource> {
        self.handle
            .inner()
            .account_engine()
            .map(|engine| AvatarSource { engine })
    }

    /// Whether the socket and the server handshake are up right now.
    pub fn is_connected(&self) -> bool {
        self.handle.is_connected()
    }

    /// Takes every queued event. Never blocks: the queue is locked for the
    /// drain only, not while the caller serializes it.
    pub fn drain_events(&self) -> Vec<QueuedEvent> {
        self.handle.drain_events()
    }

    /// The whole server state as JSON. An unchanged revision returns the exact
    /// same cached string, so a 50 Hz caller does not re-serialize the member
    /// list on every tick.
    pub fn snapshot_json(&self) -> String {
        self.handle.snapshot_json()
    }

    /// The snapshot as a typed value.
    ///
    /// [`Session::snapshot_json`] exists because Kotlin and C can only cross a
    /// JSON string. A Rust shell linked to this crate should not have to
    /// pay for that: serialising the whole member list and parsing it back to
    /// reach a field defeats the point of the crate, and it is the one thing a
    /// JSON boundary makes worse rather than better.
    ///
    /// The clone is deliberate — the snapshot lives behind a mutex that the
    /// connection thread writes, so handing out a reference would mean holding
    /// that lock across the caller's work.
    pub fn snapshot(&self) -> Snapshot {
        self.handle.snapshot()
    }

    /// The snapshot's revision, without cloning it.
    ///
    /// A shell that draws the snapshot on its own clock asks this first and
    /// clones only when the answer moved.
    pub fn revision(&self) -> u64 {
        self.handle.revision()
    }

    /// Runs one named command. Returns "" on success, or a user-facing error.
    ///
    /// Account commands are routed first and never touch the connection: a client
    /// has to be able to sync bookmarks with no server at all. Everything else is
    /// the connection thread's, which queues the work and returns immediately.
    pub fn exec(&self, name: &str, args_json: &str) -> String {
        // `account_config` only records two paths, so it stays synchronous: a
        // login in flight must not make "tell me where settings.db is" fail.
        if name == "account_config" {
            let engine = match self.handle.inner().account_engine() {
                Some(engine) => engine,
                None => return "the account side could not be started".to_string(),
            };
            return match account::parse_config(args_json) {
                Ok(config) => {
                    engine.set_config(config);
                    String::new()
                }
                Err(e) => e,
            };
        }
        if let Some(parsed) = account::AccountCommand::parse(name, args_json) {
            let command = match parsed {
                Ok(command) => command,
                Err(e) => return e,
            };
            let engine = match self.handle.inner().account_engine() {
                Some(engine) => engine,
                None => return "the account side could not be started".to_string(),
            };
            return engine.dispatch(command).err().unwrap_or_default();
        }
        match command::parse(name, args_json) {
            Ok(command) => {
                self.handle.send(command);
                String::new()
            }
            Err(e) => e,
        }
    }

    /// The identity this session is using, in TS3's `counterVkey` form. Store
    /// it and pass it back as [`SessionConfig::identity`] next time; otherwise
    /// the server sees a brand new user on every launch.
    pub fn identity_ts_str(&self) -> Option<String> {
        self.handle.inner().identity()
    }

    /// Sends a prepared request to stop, which waits for the server to close the
    /// socket rather than dropping it mid-write.
    pub fn disconnect(&self) {
        self.handle.send(handle::Command::Disconnect);
    }

    // ── voice ───────────────────────────────────────────────────────────────
    // These are the only calls that do not go through JSON: a 50 Hz stream of
    // PCM does not belong in a serializer.

    /// Queues captured PCM16 (48 kHz mono) for transmission. Returns how many
    /// samples were taken.
    pub fn audio_write(&self, samples: &[i16]) -> usize {
        self.handle.inner().push_capture(samples);
        samples.len()
    }

    /// Fills `out` with decoded PCM16 and returns how many samples are valid.
    /// Never blocks; a starved queue returns 0 and the caller repeats the last
    /// frame or plays silence.
    pub fn audio_read(&self, out: &mut [i16]) -> usize {
        self.handle.inner().read_playback(out)
    }

    /// Drops buffered audio, so the next session does not start with a second
    /// of the previous one.
    pub fn audio_reset(&self) {
        self.handle.inner().clear_audio();
    }

    /// A handle to the voice queues that can be moved into an audio callback.
    ///
    /// A device callback runs on a realtime thread and must not wait on the
    /// session, which the UI thread holds while it sends a command. This handle
    /// touches only the two PCM queues and keeps nothing else alive.
    pub fn voice(&self) -> Voice {
        Voice {
            inner: self.handle.inner().clone(),
        }
    }
}

/// Fetches myTeamSpeak account avatars, detached from the session.
///
/// Cheap to clone and safe to send to a worker: an account avatar costs a
/// signed-URL exchange and a download, neither of which belongs on the thread
/// that draws the window.
#[derive(Clone)]
pub struct AvatarSource {
    engine: Arc<crate::account::AccountEngine>,
}

impl AvatarSource {
    /// The signed-in account's own avatar.
    pub fn own(&self) -> account::AccountResult<Option<account::Avatar>> {
        self.engine.avatar()
    }

    /// The account whose image can be read from this source.
    pub fn account_uuid(&self) -> Option<String> {
        self.engine.avatar_account_uuid()
    }

    /// Fetches the own picture only if this is still the specified account.
    pub fn own_for_account(&self, uuid: &str) -> account::AccountResult<Option<account::Avatar>> {
        self.engine.avatar_for_account(uuid)
    }

    /// Another client's avatar, from the file name it relays in
    /// `client_myteamspeak_avatar`.
    pub fn by_file(&self, file_name: &str) -> account::AccountResult<Option<account::Avatar>> {
        self.engine.avatar_by_file(file_name)
    }

    /// Another client's avatar, looked up by their relayed myTeamSpeak ID.
    pub fn by_myts_id(&self, myts_id: &str) -> account::AccountResult<Option<account::Avatar>> {
        self.engine.avatar_by_myts_id(myts_id)
    }
}

/// The voice queues, detached from the session.
///
/// Cloneable and cheap — one `Arc`. A shell's capture and playback callbacks
/// each hold one, so neither a slow device nor a closing window can block the
/// other side.
#[derive(Clone)]
pub struct Voice {
    inner: Arc<handle::Inner>,
}

impl Voice {
    pub const DEFAULT_VOLUME_GATE_DB: i32 = litespeak_client_base::handle::DEFAULT_VOLUME_GATE_DB;
    pub const MIN_VOLUME_GATE_DB: i32 = litespeak_client_base::handle::MIN_VOLUME_GATE_DB;
    pub const MAX_VOLUME_GATE_DB: i32 = litespeak_client_base::handle::MAX_VOLUME_GATE_DB;

    /// Sets the RMS level required to open the capture gate, in dBFS.
    /// `None` bypasses the gate. Music codecs bypass it by default.
    pub fn set_volume_gate(&self, threshold: Option<i32>) {
        self.inner.set_volume_gate(threshold);
    }

    /// Controls whether Opus Music bypasses the volume gate. Default: `true`.
    pub fn set_skip_music_gate(&self, skip: bool) {
        self.inner.set_skip_music_gate(skip);
    }

    /// Apply the transmit gate to a local 48 kHz mono recording, keeping its timeline.
    pub fn preview_volume_gate(samples: &mut [i16], threshold_db: i32) {
        audio::preview_volume_gate(
            samples,
            threshold_db.clamp(Self::MIN_VOLUME_GATE_DB, Self::MAX_VOLUME_GATE_DB),
        );
    }

    /// Queues captured PCM16 (48 kHz mono) for transmission.
    pub fn write(&self, samples: &[i16]) -> usize {
        self.inner.push_capture(samples);
        samples.len()
    }

    /// Fills `out` with decoded PCM16 and returns how many samples are valid.
    pub fn read(&self, out: &mut [i16]) -> usize {
        self.inner.read_playback(out)
    }

    /// Drops audio the microphone queued before it was muted, so unmuting does
    /// not replay what was said while it was off.
    pub fn clear_capture(&self) {
        self.inner.clear_capture();
    }
}

#[cfg(test)]
mod voice_tests {
    use super::*;

    fn voice() -> (Voice, Arc<handle::Inner>) {
        let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
        let inner = Arc::new(handle::Inner::new(commands));
        (
            Voice {
                inner: inner.clone(),
            },
            inner,
        )
    }

    #[test]
    fn the_handle_reaches_the_capture_queue() {
        let (voice, inner) = voice();
        assert_eq!(voice.write(&[1, 2, 3]), 3);
        assert_eq!(
            inner.take_capture_frame(),
            None,
            "three samples is not a frame"
        );
        voice.clear_capture();

        voice.write(&vec![7i16; 960]);
        assert_eq!(
            inner.take_capture_frame().map(|frame| frame[0]),
            Some(7),
            "the handle wrote somewhere else"
        );
    }

    #[test]
    fn the_handle_reaches_the_playback_queue() {
        let (voice, inner) = voice();
        inner.push_playback(&[4, 5, 6]);
        let mut out = [0i16; 3];
        assert_eq!(voice.read(&mut out), 3);
        assert_eq!(out, [4, 5, 6]);
    }

    #[test]
    fn clearing_the_capture_drops_what_was_queued() {
        let (voice, inner) = voice();
        voice.write(&vec![7i16; 960]);
        voice.clear_capture();
        assert_eq!(inner.take_capture_frame(), None);
    }

    #[test]
    fn volume_gate_preferences_are_local_and_bounded() {
        let (voice, inner) = voice();
        assert_eq!(inner.volume_gate(), Some(Voice::DEFAULT_VOLUME_GATE_DB));
        voice.set_volume_gate(Some(-100));
        assert_eq!(inner.volume_gate(), Some(Voice::MIN_VOLUME_GATE_DB));
        voice.set_volume_gate(None);
        assert_eq!(inner.volume_gate(), None);
        assert!(inner.skip_music_gate());
        voice.set_skip_music_gate(false);
        assert!(!inner.skip_music_gate());
    }
}
