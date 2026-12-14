//! A connection that never happened.
//!
//! `--demo` (or `LITESPEAK_DEMO=1`) opens the shell on a snapshot that looks
//! like a live server — channels, members, a chat history and a connection
//! log — so the connected window can be looked at without a server. Nothing
//! is sent anywhere: there is no session behind the snapshot, and the poll
//! loop has nothing to poll.
//!
//! Everything here is synthetic: `Alice`/`Bob` and `demo.example.com`, per the
//! repository's no-real-user-data rule.

use litespeak_client::state::{ChannelNode, UserEntry};
use litespeak_client::{ChannelEntry, ServerEntry, Snapshot};

use crate::chat::{ChatMessage, ChatScope};
use crate::session::{Connection, LogEntry, LogKind, local_now};

/// Whether this launch is the demo.
///
/// An argument rather than a setting so the ordinary launch cannot end up in
/// it by accident, and the environment variable so a bundle started from
/// Finder can be put in it too.
pub(crate) fn enabled() -> bool {
    std::env::args().any(|argument| argument == "--demo")
        || std::env::var_os("LITESPEAK_DEMO").is_some()
}

/// How long each state is held before the next one.
const CAROUSEL_STEP: std::time::Duration = std::time::Duration::from_secs(2);

/// The looks of the talking ball, in the order they read best.
///
/// `(talking, channel commander)` — the ball is the only thing the carousel
/// moves. The microphone, the speaker and away stay where the controls leave
/// them: the carousel changes what the client *looks* like, never what it is
/// set to, and those three looks are one click away.
pub(crate) const PHASES: [(bool, bool); 4] = [
    (false, false), // idle
    (true, false),  // talking
    (false, true),  // idle, channel commander
    (true, true),   // talking, channel commander
];

/// Walks the demo through every look of the status dot.
///
/// A timer on the app, not a field on the window: the phase lives in the task,
/// so nothing in the shell has to know the demo is running.
pub(crate) fn start_carousel(desktop: gpui::Entity<crate::app::Desktop>, cx: &mut gpui::App) {
    cx.spawn(async move |cx| {
        let mut phase = 0usize;
        loop {
            cx.background_executor().timer(CAROUSEL_STEP).await;
            desktop.update(cx, |desktop, cx| {
                apply_phase(desktop, phase);
                cx.notify();
            });
            phase = phase.wrapping_add(1);
        }
    })
    .detach();
}

/// Puts one carousel phase into the status dot.
///
/// Only the ball: the snapshot is what the three controls and the member list
/// read, and moving those would look like the user had pressed them.
pub(crate) fn apply_phase(desktop: &mut crate::app::Desktop, phase: usize) {
    let (talking, commander) = PHASES[phase % PHASES.len()];
    desktop.demo_status = Some(crate::app::DemoStatus { talking, commander });
}

/// The connection the shell opens with.
pub(crate) fn connection() -> Connection {
    Connection::demo(snapshot(), log(), chat())
}

/// The channels and the people in them.
fn snapshot() -> Snapshot {
    let mut snapshot = Snapshot::default();
    snapshot.connected = true;
    snapshot.own_client_id = Some(1);
    snapshot.own_channel_id = Some(1);
    snapshot.nickname = "Alice".to_string();
    snapshot.server = ServerEntry {
        name: "Demo Server".to_string(),
        version: "3.13.9 [Build: 1797084000]".to_string(),
        platform: "Linux".to_string(),
        clients_online: 5,
        max_clients: 32,
        ..ServerEntry::default()
    };

    for (id, name) in [
        (1, "Lobby"),
        (2, "Music"),
        (3, "Game Night"),
        (4, "AFK"),
        (5, "Meeting"),
    ] {
        let mut channel = ChannelEntry {
            id,
            name: name.to_string(),
            is_default: id == 1,
            // One locked channel, so the password prompt can be tried.
            has_password: id == 3,
            subscribed: true,
            ..ChannelEntry::default()
        };
        channel.parent_id = 0;
        snapshot.channels.push(channel);
        snapshot.channel_tree.push(ChannelNode { id, depth: 0 });
    }

    for (id, nickname, channel, talking, away) in [
        (1, "Alice", 1, false, false),
        (2, "Bob", 1, true, false),
        (3, "Carol", 1, false, true),
        (4, "Dave", 2, false, false),
        (5, "Erin", 4, false, false),
    ] {
        let mut user = UserEntry {
            id,
            database_id: i64::from(id),
            nickname: nickname.to_string(),
            channel_id: channel,
            talking,
            away,
            ..UserEntry::default()
        };
        user.uid = format!("uid-{id}");
        snapshot.users.push(user);
    }

    snapshot
}

/// The connection log, as a real join would have written it.
fn log() -> Vec<LogEntry> {
    let now = local_now();
    vec![
        // The day before, so the log's date line can be seen too.
        LogEntry {
            at: now - time::Duration::hours(20),
            kind: LogKind::Connecting("demo.example.com".to_string()),
        },
        LogEntry {
            at: now - time::Duration::seconds(2),
            kind: LogKind::Connecting("demo.example.com".to_string()),
        },
        LogEntry {
            at: now,
            kind: LogKind::Connected {
                name: "Demo Server".to_string(),
                version: "3.13.9 [Build: 1797084000]".to_string(),
            },
        },
    ]
}

/// A little history in every scope.
///
/// One line is from the day before, so the chat's day separator can be seen
/// along with everything else.
fn chat() -> Vec<ChatMessage> {
    let now = local_now();
    let minutes_ago = |minutes: i64| now - time::Duration::minutes(minutes);
    vec![
        line(
            ChatScope::Channel,
            2,
            "Bob",
            "last night was fun",
            0,
            false,
            minutes_ago(1_500),
        ),
        line(
            ChatScope::Channel,
            2,
            "Bob",
            "anyone up for a game?",
            0,
            false,
            minutes_ago(4),
        ),
        // Bob again, so the message grouping shows in the demo.
        line(
            ChatScope::Channel,
            2,
            "Bob",
            "I have the server up",
            0,
            false,
            minutes_ago(3),
        ),
        line(
            ChatScope::Channel,
            3,
            "Carol",
            "give me ten minutes",
            0,
            false,
            minutes_ago(2),
        ),
        line(
            ChatScope::Channel,
            1,
            "Alice",
            "sure",
            0,
            true,
            minutes_ago(1),
        ),
        line(
            ChatScope::Server,
            5,
            "Erin",
            "server restarts at midnight",
            0,
            false,
            minutes_ago(1),
        ),
        line(
            ChatScope::Private,
            4,
            "Dave",
            "you around?",
            4,
            false,
            minutes_ago(2),
        ),
    ]
}

/// One demo line.
#[allow(clippy::too_many_arguments)]
fn line(
    scope: ChatScope,
    from_id: i32,
    from_name: &str,
    text: &str,
    peer_id: i32,
    mine: bool,
    at: time::OffsetDateTime,
) -> ChatMessage {
    ChatMessage {
        sequence: 0,
        scope,
        peer_id,
        peer_uid: String::new(),
        from_id,
        from_name: from_name.to_string(),
        text: text.to_string(),
        mine,
        poke: false,
        at,
    }
}
