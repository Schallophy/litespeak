//! The chat: what was said, and to whom.
//!
//! Three scopes, the way TeamSpeak has them: the channel the client is in,
//! the whole server, and one other client. A message belongs to exactly one
//! of them, and the scope row at the top of the chat says which one is on
//! screen.
//!
//! A poke is a private message that is not text. It arrives in the same
//! conversation as the text sent to that client, so it is kept there and
//! marked, rather than being pushed somewhere of its own.

use litespeak_client::{QueuedEvent, Value};

/// Which conversation a message belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ChatScope {
    /// The channel this client is in.
    Channel,
    /// The whole server.
    Server,
    /// One other client.
    Private,
}

/// One line in the chat.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChatMessage {
    /// Monotonic position in the connection's chat stream.
    pub(crate) sequence: u64,
    pub(crate) scope: ChatScope,
    /// The client id of the other side, for a private message. `0` otherwise.
    pub(crate) peer_id: i32,
    /// Stable identity of the private peer when the server supplies it.
    pub(crate) peer_uid: String,
    pub(crate) from_id: i32,
    pub(crate) from_name: String,
    pub(crate) text: String,
    /// Whether this client wrote it. Own messages are the only right-aligned
    /// ones, which is what makes a busy channel readable at a glance.
    pub(crate) mine: bool,
    /// Whether it was a poke rather than typed text.
    pub(crate) poke: bool,
    /// When it was sent, as local wall-clock time.
    pub(crate) at: time::OffsetDateTime,
}

/// How many messages the chat keeps.
///
/// The chat is a window onto a conversation, not the whole of it: a server
/// that talks all evening would otherwise grow the shell's memory without
/// bound.
pub(crate) const MAX_MESSAGES: usize = 500;

/// The chat's messages, newest last.
pub(crate) type ChatLog = Vec<ChatMessage>;

/// A private peer identity. Client ids can be reused after a reconnect or
/// client replacement, so a known UID is part of the conversation key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PeerKey {
    pub(crate) id: i32,
    pub(crate) uid: String,
}

#[derive(Clone, Debug)]
pub(crate) struct PrivateConversation {
    pub(crate) peer: PeerKey,
    pub(crate) name: String,
    pub(crate) unread: usize,
    pub(crate) last_sequence: u64,
}

/// Reads a chat message out of a `text_message` event.
///
/// Returns `None` for an event that is not one, so the caller can go on to
/// the next kind.
pub(crate) fn message_from_event(event: &QueuedEvent) -> Option<ChatMessage> {
    if event.kind != "text_message" {
        return None;
    }
    let target = text_field(event, "target")?;
    let scope = match target.as_str() {
        "channel" => ChatScope::Channel,
        "server" => ChatScope::Server,
        _ => ChatScope::Private,
    };
    let from_id = int_field(event, "from_id");
    let mine = bool_field(event, "from_self");
    Some(ChatMessage {
        sequence: 0,
        scope,
        // The other side of a private message. A message this client sent
        // names the recipient in `to_id`; one that arrived names the sender
        // in `from_id`. The conversation is the same either way.
        peer_id: if mine {
            int_field(event, "to_id")
        } else {
            from_id
        },
        peer_uid: if mine {
            text_field(event, "to_uid")
        } else {
            text_field(event, "from_uid")
        }
        .unwrap_or_default(),
        from_id,
        from_name: text_field(event, "from_name").unwrap_or_default(),
        text: text_field(event, "message").unwrap_or_default(),
        mine,
        poke: false,
        at: event_time(event),
    })
}

/// Reads a poke out of a `poked` event.
///
/// A poke is addressed to one client and belongs in that client's
/// conversation, so it carries the sender's id as the peer.
pub(crate) fn poke_from_event(event: &QueuedEvent) -> Option<ChatMessage> {
    if event.kind != "poked" {
        return None;
    }
    Some(ChatMessage {
        sequence: 0,
        scope: ChatScope::Private,
        peer_id: int_field(event, "from_id"),
        peer_uid: text_field(event, "from_uid").unwrap_or_default(),
        from_id: int_field(event, "from_id"),
        from_name: text_field(event, "from_name").unwrap_or_default(),
        text: text_field(event, "message").unwrap_or_default(),
        mine: false,
        poke: true,
        // A poke carries no timestamp of its own.
        at: crate::session::local_now(),
    })
}

/// Whether a message starts a new run of its sender's lines.
///
/// A chat groups what one person says in a row: only the first line of a run
/// carries the name, and the run ends when somebody else speaks or when a
/// poke — which is drawn as a line of its own — interrupts it.
pub(crate) fn starts_a_run_after(previous: Option<&ChatMessage>, message: &ChatMessage) -> bool {
    previous.is_none_or(|previous| {
        previous.at.date() != message.at.date()
            || previous.poke
            || previous.from_id != message.from_id
            || previous.mine != message.mine
    })
}

#[cfg(test)]
pub(crate) fn starts_a_run(messages: &[ChatMessage], index: usize) -> bool {
    messages.get(index).is_none_or(|message| {
        starts_a_run_after(
            index.checked_sub(1).and_then(|index| messages.get(index)),
            message,
        )
    })
}

#[cfg(test)]
pub(crate) fn starts_a_day(messages: &[ChatMessage], index: usize) -> bool {
    messages
        .get(index)
        .is_some_and(|message| index == 0 || messages[index - 1].at.date() != message.at.date())
}

/// Adds a message, keeping the log to its size.
///
/// The oldest message goes: a chat that only ever grows is a leak, and the
/// part of a conversation that matters is the recent one.
pub(crate) fn push_message(log: &mut ChatLog, message: ChatMessage) {
    let mut message = message;
    message.sequence = log.last().map_or(1, |last| last.sequence.saturating_add(1));
    log.push(message);
    let excess = log.len().saturating_sub(MAX_MESSAGES);
    if excess > 0 {
        log.drain(..excess);
    }
}

/// Whether a message belongs on screen.
///
/// The private scope shows one conversation at a time: the one with the
/// client the user is talking to.
#[cfg(test)]
pub(crate) fn is_in_scope(message: &ChatMessage, scope: ChatScope, peer_id: i32) -> bool {
    is_in_peer_scope(message, scope, peer_id, "")
}

pub(crate) fn is_in_peer_scope(
    message: &ChatMessage,
    scope: ChatScope,
    peer_id: i32,
    peer_uid: &str,
) -> bool {
    match scope {
        ChatScope::Channel => message.scope == ChatScope::Channel,
        ChatScope::Server => message.scope == ChatScope::Server,
        ChatScope::Private => {
            message.scope == ChatScope::Private
                && (peer_id == 0 || (message.peer_id == peer_id && message.peer_uid == peer_uid))
        }
    }
}

/// When the event says the message was sent.
///
/// `timestamp_ms` is the precise one; a server that only reports whole
/// seconds falls back to `timestamp`, and one that reports neither gets the
/// time it arrived. The value is UTC on the wire, so it is moved onto the
/// local clock the way the rest of the shell reads time.
pub(crate) fn event_time(event: &QueuedEvent) -> time::OffsetDateTime {
    let local = crate::session::local_now();
    let millis = long_field(event, "timestamp_ms");
    if millis > 0
        && let Ok(utc) =
            time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
    {
        return utc.to_offset(local.offset());
    }
    let seconds = long_field(event, "timestamp");
    if seconds > 0
        && let Ok(utc) = time::OffsetDateTime::from_unix_timestamp(seconds)
    {
        return utc.to_offset(local.offset());
    }
    local
}

fn long_field(event: &QueuedEvent, key: &str) -> i64 {
    event
        .data
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Value::Int(number) => Some(i64::from(*number)),
            Value::Long(number) => Some(*number),
            _ => None,
        })
        .unwrap_or(0)
}

fn text_field(event: &QueuedEvent, key: &str) -> Option<String> {
    event
        .data
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Value::Str(text) => Some(text.clone()),
            _ => None,
        })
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
