//! One live server connection, its polled snapshot and its event log.

use litespeak_client::{QueuedEvent, Session, SessionConfig, Snapshot, Value};

use crate::i18n::{self, Language};

/// How a log entry is drawn. Most events are informational; only failures
/// stand out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LogLevel {
    Info,
    Success,
    Error,
}

pub(crate) enum LogKind {
    Connecting(String),
    Connected {
        name: String,
        version: String,
    },
    PrivilegeKeyUsed,
    Disconnected,
    Reconnecting,
    Error {
        kind: String,
        message: String,
    },
    CommandError {
        code: i32,
        message: String,
        permission: String,
    },
}

impl LogKind {
    pub(crate) fn level(&self) -> LogLevel {
        match self {
            LogKind::Connected { .. } | LogKind::PrivilegeKeyUsed => LogLevel::Success,
            LogKind::Error { .. } | LogKind::CommandError { .. } => LogLevel::Error,
            _ => LogLevel::Info,
        }
    }

    pub(crate) fn text(&self, language: Language) -> String {
        match self {
            LogKind::Connecting(address) => i18n::log_connecting(language, address),
            LogKind::Connected { name, version } => i18n::log_connected(language, name, version),
            LogKind::PrivilegeKeyUsed => i18n::privilege_key_used(language).to_string(),
            LogKind::Disconnected => i18n::log_disconnected(language).to_string(),
            LogKind::Reconnecting => i18n::log_reconnecting(language).to_string(),
            LogKind::Error { kind, message } => i18n::log_error(language, kind, message),
            LogKind::CommandError {
                code,
                message,
                permission,
            } => i18n::log_command_error(language, *code, message, permission),
        }
    }
}

pub(crate) struct LogEntry {
    /// When it happened, as local wall-clock time.
    ///
    /// A stopwatch is not what a reader wants from a log: "0.3s" says how long
    /// the connection had been up, not when the line was written. A log is
    /// read next to other logs and against the clock.
    pub(crate) at: time::OffsetDateTime,
    pub(crate) kind: LogKind,
}

const MAX_LOG_ENTRIES: usize = 200;

/// One in-flight write makes a send_text acknowledgement unambiguous.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Recipient {
    Channel(i64),
    Server,
    Client(i32, String),
}

impl Recipient {
    pub(crate) fn args(&self, text: &str) -> Option<String> {
        use crate::chat::ChatScope;
        let (scope, id) = match self {
            Self::Channel(_) => (ChatScope::Channel, 0),
            Self::Server => (ChatScope::Server, 0),
            Self::Client(id, _) => (ChatScope::Private, *id),
        };
        crate::connect::send_text_args(scope, id, text)
    }
}

pub(crate) struct Outgoing {
    pub(crate) recipient: Recipient,
    pub(crate) text: String,
    pub(crate) failed: bool,
}

pub(crate) struct Connection {
    pub(crate) outgoing: Option<Outgoing>,
    pub(crate) id: u64,
    pub(crate) address: String,
    pub(crate) nickname: String,
    /// The live session, when there is one.
    ///
    /// The tree draws the snapshot, not the session, so a connection that
    /// holds only a snapshot is a thing the shell can have: the tests build
    /// one, and a session that has been dropped leaves one behind.
    pub(crate) session: Option<Session>,
    pub(crate) snapshot: Snapshot,
    pub(crate) log: Vec<LogEntry>,
    pub(crate) log_revision: u64,
    /// What was said, in every scope.
    pub(crate) chat: crate::chat::ChatLog,
    pub(crate) ended: bool,
    pub(crate) failed: bool,
    pub(crate) was_connected: bool,
    /// Whether a successful connection should enter persistent recents.
    pub(crate) persist_on_success: bool,
    /// The member pictures this connection has, and the ones it is fetching.
    pub(crate) avatars: crate::avatars::Avatars,
    /// The myTeamSpeak account side, when one is signed in.
    ///
    /// Held here rather than passed per poll because the avatar fetcher only
    /// ever needs to know whether there is one: the account's own state is
    /// polled by the shell, not by the connection.
    pub(crate) avatar_source: Option<litespeak_client::AvatarSource>,
}

impl Connection {
    /// Opens a session, announcing the myTeamSpeak account when there is one.
    ///
    /// The account is what tells other clients this one has a myTeamSpeak
    /// identity at all; without it the join carries no account fields.
    pub(crate) fn connect(
        id: u64,
        config: SessionConfig,
        address: String,
        account: Option<&Session>,
    ) -> Result<Self, String> {
        let persist_on_success = !config.identity.is_empty();
        let nickname = config.nickname.clone();
        let session = match account {
            Some(account) => Session::connect_with_account(config, account)?,
            None => Session::connect(config)?,
        };
        let avatar_source = account.and_then(|account| account.avatar_source());
        let mut connection = Self {
            id,
            address,
            nickname,
            session: Some(session),
            snapshot: Snapshot::default(),
            log: Vec::new(),
            chat: Vec::new(),
            log_revision: 0,
            outgoing: None,
            ended: false,
            failed: false,
            was_connected: false,
            persist_on_success,
            avatars: crate::avatars::Avatars::new(),
            avatar_source,
        };
        let address = connection.address.clone();
        connection.push(LogKind::Connecting(address));
        Ok(connection)
    }

    /// A connection that holds only a snapshot.
    ///
    /// The tree draws the snapshot, so a test can put one on screen without a
    /// server behind it.
    #[cfg(test)]
    pub(crate) fn for_test(id: u64, snapshot: Snapshot) -> Self {
        Self {
            id,
            address: "127.0.0.1:9987".to_string(),
            nickname: String::new(),
            session: None,
            snapshot,
            log: Vec::new(),
            chat: Vec::new(),
            log_revision: 0,
            outgoing: None,
            ended: false,
            failed: false,
            was_connected: false,
            persist_on_success: false,
            avatars: crate::avatars::Avatars::default(),
            avatar_source: None,
        }
    }

    /// A connection built from what the demo supplies.
    ///
    /// Same shape as [`Self::for_test`]: a snapshot with no session behind it.
    /// The caller decides what the snapshot holds, so the demo can look like a
    /// server that has been up for a while.
    pub(crate) fn demo(snapshot: Snapshot, log: Vec<LogEntry>, chat: crate::chat::ChatLog) -> Self {
        let revision = log.len() as u64;
        Self {
            id: 0,
            address: "demo.example.com".to_string(),
            nickname: String::new(),
            session: None,
            snapshot,
            log,
            chat,
            log_revision: revision,
            outgoing: None,
            ended: false,
            failed: false,
            was_connected: true,
            persist_on_success: false,
            avatars: crate::avatars::Avatars::default(),
            avatar_source: None,
        }
    }

    /// Takes what arrived since the last poll.
    ///
    /// The revision is read first and the snapshot cloned only when it moved.
    /// A clone is every string in the world, and this runs ten times a second
    /// on the UI thread; reading one integer and finding it unchanged is the
    /// common case.
    pub(crate) fn poll(&mut self) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        let events = session.drain_events();
        let revision = session.revision();
        // The clone is taken before the events are recorded, so the borrow of
        // the session ends here rather than overlapping the mutable half.
        let snapshot = (revision != self.snapshot.rev).then(|| session.snapshot());
        let mut changed = !events.is_empty();
        for event in events {
            self.record_event(event);
        }
        if let Some(snapshot) = snapshot {
            self.snapshot = snapshot;
            changed = true;
        }
        // The pictures of everyone in the tree, a few requests per poll. The
        // answers arrive as events (the file) and snapshots (the details that
        // name it).
        let avatars = &mut self.avatars;
        let session = self.session.as_ref();
        let source = self.avatar_source.as_ref();
        avatars.request(
            &self.snapshot,
            source,
            self.snapshot.own_client_id,
            |name, args| match session {
                Some(session) => session.exec(name, args),
                None => String::new(),
            },
        );
        changed
    }

    pub(crate) fn is_connected(&self) -> bool {
        match &self.session {
            Some(session) => session.is_connected(),
            // A connection with no session behind it is the demo's synthetic
            // snapshot; there the snapshot is the only thing that knows
            // whether it is meant to look live.
            None => self.snapshot.connected,
        }
    }

    pub(crate) fn label(&self) -> String {
        if self.snapshot.server.name.is_empty() {
            self.address.clone()
        } else {
            format!("{} — {}", self.snapshot.server.name, self.address)
        }
    }

    /// Says goodbye, then lets the session go.
    ///
    /// `Session::close` sends `clientdisconnect` and waits for the connection
    /// thread to put it on the wire. Dropping the session instead only
    /// *queues* the command and then shuts the runtime down, which cancels
    /// the thread before it can write — the server keeps listing this client
    /// until its own timeout, and the client looks like it vanished.
    pub(crate) fn close(&mut self) {
        if let Some(session) = self.session.take() {
            session.close();
        }
    }

    /// Sends one command to the server.
    ///
    /// Returns the error the shell itself produced, if any. A connection
    /// without a session answers every command with one: there is nothing to
    /// send it to.
    pub(crate) fn exec(&self, name: &str, args: &str) -> String {
        match &self.session {
            Some(session) => session.exec(name, args),
            None => String::new(),
        }
    }

    /// Records a command the shell could not even send.
    ///
    /// The connection thread answers a command it refused with a
    /// `command_error` event, which arrives in the log like any other. A
    /// command the shell rejected on its own — a malformed argument, say —
    /// never reaches the server, so the shell has to say so itself.
    pub(crate) fn push_error(&mut self, message: &str) {
        if message.is_empty() {
            return;
        }
        self.push(LogKind::Error {
            kind: "command".to_string(),
            message: message.to_string(),
        });
    }

    /// Records a device that could not be opened.
    ///
    /// No message: the log line names the device and stops there. The detail a
    /// driver returns is not something the user can act on.
    pub(crate) fn push_device_error(&mut self, kind: &str) {
        self.push(LogKind::Error {
            kind: kind.to_string(),
            message: String::new(),
        });
    }

    pub(crate) fn recipient(&self, scope: crate::chat::ChatScope, peer: i32) -> Option<Recipient> {
        use crate::chat::ChatScope;
        match scope {
            ChatScope::Channel => self.snapshot.own_channel_id.map(Recipient::Channel),
            ChatScope::Server => Some(Recipient::Server),
            ChatScope::Private => self
                .snapshot
                .users
                .iter()
                .find(|u| u.id == peer && peer != 0)
                .map(|u| Recipient::Client(peer, u.uid.clone())),
        }
    }

    pub(crate) fn send_chat(&mut self, recipient: Recipient, text: String) {
        let Some(args) = recipient.args(&text) else {
            return;
        };
        let error = self.exec("send_text", &args);
        self.outgoing = Some(Outgoing {
            recipient,
            text,
            failed: !error.is_empty(),
        });
        if !error.is_empty() {
            self.push_error(&error)
        }
    }

    fn fail_outgoing(&mut self) {
        if let Some(outgoing) = self.outgoing.as_mut() {
            outgoing.failed = true;
        }
    }

    fn record_event(&mut self, event: QueuedEvent) {
        if text_field(&event, "command") == "send_text" {
            match event.kind.as_str() {
                "command_ok" => self.outgoing = None,
                "command_error" => self.fail_outgoing(),
                _ => {}
            }
        }
        let kind = match event.kind.as_str() {
            "connected" => {
                self.ended = false;
                self.failed = false;
                self.was_connected = true;
                LogKind::Connected {
                    name: text_field(&event, "server_name"),
                    version: text_field(&event, "server_version"),
                }
            }
            "disconnected" => {
                self.fail_outgoing();
                self.ended = true;
                LogKind::Disconnected
            }
            "reconnecting" => {
                self.ended = false;
                self.failed = false;
                LogKind::Reconnecting
            }
            "error" => {
                if bool_field(&event, "terminal") {
                    self.fail_outgoing();
                    self.ended = true;
                    self.failed = true;
                }
                let kind = text_field(&event, "kind");
                // A stream failure is a connect failure before the handshake
                // finished, and a lost connection afterwards.
                let kind = match kind.as_str() {
                    "stream" if self.was_connected => "poll".to_string(),
                    "stream" => "connect".to_string(),
                    _ => kind,
                };
                LogKind::Error {
                    kind,
                    message: text_field(&event, "message"),
                }
            }
            "token_used" => {
                if self.snapshot.own_client_id != Some(int_field(&event, "client_id")) {
                    return;
                }
                LogKind::PrivilegeKeyUsed
            }
            "command_error" => LogKind::CommandError {
                code: int_field(&event, "code"),
                message: text_field(&event, "message"),
                permission: text_field(&event, "missing_permission"),
            },
            // A transfer is not a log line. An avatar that finished becomes a
            // picture; one that failed stays a placeholder, and the reason is
            // kept so the shell does not ask for it on every poll. Other
            // transfers belong to the file UI that will read them here.
            "transfer_done" => {
                self.avatars.finished(&text_field(&event, "local"));
                return;
            }
            "transfer_error" => {
                let name = text_field(&event, "name");
                let message = text_field(&event, "message");
                self.avatars.failed(&name, &message);
                return;
            }
            _ => {
                // Not a log entry: it may be a message. A message is not a
                // log line — it belongs in the chat, not in the record of
                // what went wrong.
                self.record_chat(event);
                return;
            }
        };
        self.push(kind);
    }

    /// Puts a message into the chat, if the event carries one.
    fn record_chat(&mut self, event: QueuedEvent) {
        if let Some(mut message) = crate::chat::message_from_event(&event) {
            if message.scope == crate::chat::ChatScope::Private && message.peer_uid.is_empty() {
                message.peer_uid = self
                    .snapshot
                    .users
                    .iter()
                    .find(|u| u.id == message.peer_id)
                    .map(|u| u.uid.clone())
                    .unwrap_or_default();
            }
            crate::chat::push_message(&mut self.chat, message);
        } else if let Some(mut message) = crate::chat::poke_from_event(&event) {
            if message.peer_uid.is_empty() {
                message.peer_uid = self
                    .snapshot
                    .users
                    .iter()
                    .find(|u| u.id == message.peer_id)
                    .map(|u| u.uid.clone())
                    .unwrap_or_default();
            }
            crate::chat::push_message(&mut self.chat, message);
        }
    }

    fn push(&mut self, kind: LogKind) {
        self.log.push(LogEntry {
            at: local_now(),
            kind,
        });
        let excess = self.log.len().saturating_sub(MAX_LOG_ENTRIES);
        if excess > 0 {
            self.log.drain(..excess);
        }
        self.log_revision = self.log_revision.wrapping_add(1);
    }
}

impl Drop for Connection {
    /// Says goodbye on every way out of the shell.
    ///
    /// A connection is dropped by the Disconnect menu, by closing the window,
    /// and by quitting — and each of those is a client leaving. Doing it here
    /// rather than at each call site means a future path out cannot forget.
    fn drop(&mut self) {
        self.close();
    }
}

fn text_field(event: &QueuedEvent, key: &str) -> String {
    event
        .data
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Value::Str(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn int_field(event: &QueuedEvent, key: &str) -> i32 {
    event
        .data
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Value::Int(number) => Some(*number),
            Value::Long(number) => Some(*number as i32),
            _ => None,
        })
        .unwrap_or(0)
}

fn bool_field(event: &QueuedEvent, key: &str) -> bool {
    event
        .data
        .iter()
        .find(|(name, _)| name == key)
        .is_some_and(|(_, value)| matches!(value, Value::Bool(true)))
}

/// The local time an entry is stamped with.
///
/// `now_local` reads the system time zone. It can refuse — the offset is not
/// knowable in every environment — and UTC is the honest fallback: a wall
/// clock that is an offset off still says *when*, while a stopwatch says
/// nothing.
pub(crate) fn local_now() -> time::OffsetDateTime {
    time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc())
}

#[cfg(test)]
mod delivery_tests {
    use super::*;
    use crate::chat::ChatScope;
    fn pending() -> Connection {
        let mut c = crate::demo::connection();
        c.outgoing = Some(Outgoing {
            recipient: Recipient::Channel(1),
            text: "hello".into(),
            failed: false,
        });
        c
    }
    #[test]
    fn only_text_receipts_settle_the_pending_message() {
        let mut c = pending();
        c.record_event(QueuedEvent::new("command_ok").str("command", "clientmove"));
        assert!(c.outgoing.is_some());
        c.record_event(QueuedEvent::new("command_error").str("command", "send_text"));
        let m = c.outgoing.as_ref().unwrap();
        assert!(m.failed);
        assert_eq!(m.text, "hello");
        c.record_event(QueuedEvent::new("command_ok").str("command", "send_text"));
        assert!(c.outgoing.is_none());
    }
    #[test]
    fn only_the_local_clients_key_redemption_is_logged_without_the_key() {
        let mut snapshot = Snapshot::default();
        snapshot.own_client_id = Some(1);
        let mut connection = Connection::for_test(1, snapshot);
        let redeemed = |id| {
            QueuedEvent::new("token_used")
                .int("client_id", id)
                .str("token", "fixture-key")
        };
        let original_len = connection.log.len();
        connection.record_event(redeemed(2));
        assert_eq!(connection.log.len(), original_len);
        connection.record_event(redeemed(1));
        assert_eq!(connection.log.len(), original_len + 1);
        let entry = connection.log.last().unwrap();
        assert_eq!(entry.kind.text(Language::En), "Privilege key redeemed");
    }

    #[test]
    fn retry_target_changes_when_a_channel_or_identity_changes() {
        let mut c = pending();
        let peer = c.recipient(ChatScope::Private, 2).unwrap();
        c.snapshot.users.iter_mut().find(|u| u.id == 2).unwrap().uid = "uid-6".into();
        assert!(c.recipient(ChatScope::Private, 2) != Some(peer));
        c.snapshot.own_channel_id = Some(2);
        assert!(c.recipient(ChatScope::Channel, 0) != Some(Recipient::Channel(1)));
        c.record_event(QueuedEvent::new("disconnected"));
        assert!(c.outgoing.as_ref().unwrap().failed);
    }
}
