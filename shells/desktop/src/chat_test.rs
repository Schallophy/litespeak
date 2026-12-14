//! The chat: which conversation a message belongs to, and what the log keeps.
//!
//! A message arrives as an event with a target and a sender, and the shell
//! decides from that which conversation it belongs to. That decision is the
//! thing worth pinning: a message filed under the wrong scope disappears
//! from the conversation it was said in.

use litespeak_client::QueuedEvent;

/// Two messages are two lines no matter how alike they read, and the same
/// message keeps its identity across frames: the selection highlight and the
/// context menu both key on it.
#[test]
fn a_messages_key_is_its_own() {
    let at = time::OffsetDateTime::from_unix_timestamp(1_700_000_000).expect("a timestamp");
    let one = ChatMessage {
        sequence: 1,
        scope: ChatScope::Channel,
        peer_id: 0,
        peer_uid: String::new(),
        from_id: 1,
        from_name: "Alice".to_string(),
        text: "same words".to_string(),
        mine: false,
        poke: false,
        at,
    };
    let mut other = one.clone();
    other.at = at + time::Duration::seconds(1);

    assert_eq!(
        crate::chat_pane::message_key(&one),
        crate::chat_pane::message_key(&one.clone())
    );
    assert_ne!(
        crate::chat_pane::message_key(&one),
        crate::chat_pane::message_key(&other),
        "two messages shared a key"
    );
}

use crate::chat::{
    ChatMessage, ChatScope, MAX_MESSAGES, event_time, is_in_scope, message_from_event,
    poke_from_event, push_message, starts_a_day, starts_a_run,
};

/// A `text_message` event the server would send for a channel message.
fn channel_message(from_id: i32, from_name: &str, text: &str, mine: bool) -> QueuedEvent {
    QueuedEvent::new("text_message")
        .str("target", "channel")
        .int("from_id", from_id)
        .str("from_name", from_name)
        .str("from_uid", "uid-1")
        .str("message", text)
        .int("to_id", 0)
        .bool("from_self", mine)
        .long("timestamp", 0)
        .long("timestamp_ms", 0)
}

/// A private message this client sent, addressed to `to_id`.
fn private_message_mine(to_id: i32, text: &str) -> QueuedEvent {
    QueuedEvent::new("text_message")
        .str("target", "client")
        .int("from_id", 1)
        .str("from_name", "Me")
        .str("from_uid", "uid-2")
        .str("message", text)
        .int("to_id", to_id)
        .bool("from_self", true)
        .long("timestamp", 0)
        .long("timestamp_ms", 0)
}

/// A private message that arrived, sent by `from_id`.
fn private_message_from(from_id: i32, from_name: &str, text: &str) -> QueuedEvent {
    QueuedEvent::new("text_message")
        .str("target", "client")
        .int("from_id", from_id)
        .str("from_name", from_name)
        .str("from_uid", "uid-3")
        .str("message", text)
        .int("to_id", 1)
        .bool("from_self", false)
        .long("timestamp", 0)
        .long("timestamp_ms", 0)
}

#[test]
fn a_channel_message_is_filed_under_the_channel() {
    let message =
        message_from_event(&channel_message(2, "Bob", "hello", false)).expect("a message");
    assert_eq!(message.scope, ChatScope::Channel);
    assert_eq!(message.from_id, 2);
    assert_eq!(message.from_name, "Bob");
    assert_eq!(message.text, "hello");
    assert!(!message.mine);
}

#[test]
fn an_event_that_is_not_a_message_is_not_one() {
    let other = QueuedEvent::new("disconnected");
    assert!(message_from_event(&other).is_none());
    assert!(poke_from_event(&other).is_none());
}

#[test]
fn a_message_i_sent_names_the_recipient_as_the_peer() {
    // A private message this client sent carries the recipient in `to_id`.
    // The conversation is with them, not with this client.
    let message = message_from_event(&private_message_mine(9, "hi")).expect("a message");
    assert_eq!(message.scope, ChatScope::Private);
    assert!(message.mine);
    assert_eq!(
        message.peer_id, 9,
        "the peer was not the client the message was sent to"
    );
}

#[test]
fn a_message_i_received_names_the_sender_as_the_peer() {
    // A private message that arrived carries the sender in `from_id`, and
    // the recipient in `to_id` is this client. The conversation is with the
    // sender.
    let message = message_from_event(&private_message_from(9, "Bob", "hi")).expect("a message");
    assert_eq!(message.scope, ChatScope::Private);
    assert!(!message.mine);
    assert_eq!(
        message.peer_id, 9,
        "the peer was not the client who sent the message"
    );
}

#[test]
fn a_poke_lands_in_the_private_conversation_with_its_sender() {
    let poke = QueuedEvent::new("poked")
        .int("from_id", 9)
        .str("from_name", "Bob")
        .str("message", "hey");
    let message = poke_from_event(&poke).expect("a poke");
    assert_eq!(message.scope, ChatScope::Private);
    assert_eq!(message.peer_id, 9);
    assert!(message.poke);
    assert!(!message.mine);
}

#[test]
fn the_private_scope_shows_one_conversation() {
    let to_nine = message_from_event(&private_message_from(9, "Bob", "hi")).expect("a message");
    let to_ten = message_from_event(&private_message_from(10, "Carol", "hi")).expect("a message");

    assert!(crate::chat::is_in_peer_scope(
        &to_nine,
        ChatScope::Private,
        9,
        "uid-3"
    ));
    assert!(!crate::chat::is_in_peer_scope(
        &to_ten,
        ChatScope::Private,
        9,
        "uid-3"
    ));
}

#[test]
fn reused_client_ids_are_separated_by_uid() {
    let mut old_peer = private_message_from(9, "Bob", "earlier");
    old_peer
        .data
        .iter_mut()
        .find(|(key, _)| key == "from_uid")
        .unwrap()
        .1 = litespeak_client::Value::Str("uid-old".into());
    let mut new_peer = private_message_from(9, "Carol", "later");
    new_peer
        .data
        .iter_mut()
        .find(|(key, _)| key == "from_uid")
        .unwrap()
        .1 = litespeak_client::Value::Str("uid-new".into());
    let old_peer = message_from_event(&old_peer).unwrap();
    let new_peer = message_from_event(&new_peer).unwrap();

    assert!(crate::chat::is_in_peer_scope(
        &old_peer,
        ChatScope::Private,
        9,
        "uid-old"
    ));
    assert!(!crate::chat::is_in_peer_scope(
        &old_peer,
        ChatScope::Private,
        9,
        "uid-new"
    ));
    assert!(crate::chat::is_in_peer_scope(
        &new_peer,
        ChatScope::Private,
        9,
        "uid-new"
    ));
}

#[test]
fn the_channel_scope_hides_private_and_server_messages() {
    let channel = message_from_event(&channel_message(2, "Bob", "hi", false)).expect("a message");
    let private = message_from_event(&private_message_from(9, "Bob", "hi")).expect("a message");
    let server = {
        let mut event = channel_message(2, "Bob", "hi", false);
        event.data[0].1 = litespeak_client::Value::Str("server".to_string());
        event
    };
    let server = message_from_event(&server).expect("a message");

    assert!(is_in_scope(&channel, ChatScope::Channel, 0));
    assert!(!is_in_scope(&private, ChatScope::Channel, 0));
    assert!(!is_in_scope(&server, ChatScope::Channel, 0));
}

#[test]
fn the_log_stops_growing() {
    let mut log = Vec::new();
    for index in 0..(MAX_MESSAGES + 20) {
        push_message(
            &mut log,
            ChatMessage {
                sequence: index as u64 + 1,
                scope: ChatScope::Channel,
                peer_id: 0,
                peer_uid: String::new(),
                from_id: 1,
                from_name: "Me".to_string(),
                text: format!("{index}"),
                mine: true,
                poke: false,
                at: time::OffsetDateTime::UNIX_EPOCH,
            },
        );
    }
    assert_eq!(log.len(), MAX_MESSAGES, "the log grew past its bound");
    // The oldest went, and the newest stayed: the recent part of a
    // conversation is the part that matters.
    assert_eq!(log.first().expect("a message").text, "20");
    assert_eq!(
        log.last().expect("a message").text,
        (MAX_MESSAGES + 19).to_string()
    );
    assert_eq!(log.last().unwrap().sequence, (MAX_MESSAGES + 20) as u64);
}

#[test]
fn a_channel_message_goes_to_the_channel() {
    assert_eq!(
        crate::connect::send_text_args(ChatScope::Channel, 0, "hi").expect("args"),
        r#"{"target":"channel","message":"hi"}"#
    );
}

#[test]
fn a_private_message_goes_to_the_client() {
    assert_eq!(
        crate::connect::send_text_args(ChatScope::Private, 9, "hi").expect("args"),
        r#"{"target":"client","clientId":9,"message":"hi"}"#
    );
}

#[test]
fn a_private_message_with_nobody_to_send_to_is_not_sent() {
    // The private scope with no peer has no recipient, so there is no command
    // to build: sending one would be a command the server refuses.
    assert!(crate::connect::send_text_args(ChatScope::Private, 0, "hi").is_none());
}

#[test]
fn a_message_with_a_quote_in_it_survives_the_trip() {
    // The command is JSON, so a raw quote in the text would end the string
    // early and change the command.
    let args =
        crate::connect::send_text_args(ChatScope::Channel, 0, r#"he said "hi""#).expect("args");
    assert_eq!(args, r#"{"target":"channel","message":"he said \"hi\""}"#);
    // And the server-side parser has to read it back as what was typed.
    let parsed: serde_json::Value = serde_json::from_str(&args).expect("valid JSON");
    assert_eq!(parsed["message"], r#"he said "hi""#);
}

/// One line, built directly rather than through an event.
fn line(from_id: i32, from_name: &str, mine: bool, poke: bool) -> ChatMessage {
    ChatMessage {
        sequence: 0,
        scope: ChatScope::Channel,
        peer_id: 0,
        peer_uid: String::new(),
        from_id,
        from_name: from_name.to_string(),
        text: "x".to_string(),
        mine,
        poke,
        at: time::OffsetDateTime::UNIX_EPOCH,
    }
}

#[test]
fn a_single_message_starts_its_own_run() {
    let messages = vec![line(2, "Bob", false, false)];
    assert!(starts_a_run(&messages, 0));
}

#[test]
fn a_person_speaking_twice_is_one_run() {
    let messages = vec![line(2, "Bob", false, false), line(2, "Bob", false, false)];
    assert!(starts_a_run(&messages, 0));
    assert!(
        !starts_a_run(&messages, 1),
        "the second line repeated the name"
    );
}

#[test]
fn somebody_else_ends_the_run() {
    let messages = vec![
        line(2, "Bob", false, false),
        line(2, "Bob", false, false),
        line(3, "Carol", false, false),
        line(2, "Bob", false, false),
    ];
    assert!(starts_a_run(&messages, 2), "Carol did not start a run");
    assert!(
        starts_a_run(&messages, 3),
        "Bob's line after Carol did not start a new run"
    );
}

#[test]
fn a_poke_ends_the_run() {
    // A poke is drawn as a line of its own, so the text after it needs its
    // name again even when the same person sent both.
    let messages = vec![line(4, "Dave", false, true), line(4, "Dave", false, false)];
    assert!(
        starts_a_run(&messages, 1),
        "the name was dropped after a poke"
    );
}

#[test]
fn a_run_of_own_lines_is_one_run() {
    let messages = vec![line(1, "Alice", true, false), line(1, "Alice", true, false)];
    assert!(starts_a_run(&messages, 0));
    assert!(!starts_a_run(&messages, 1));
}

/// The event's timestamp is the time the message was sent.
#[test]
fn a_message_carries_the_time_it_was_sent() {
    let millis = 1_700_000_000_123i64;
    let event = QueuedEvent::new("text_message")
        .str("target", "channel")
        .int("from_id", 2)
        .str("from_name", "Bob")
        .str("message", "hi")
        .int("to_id", 0)
        .bool("from_self", false)
        .long("timestamp", 1_700_000_000)
        .long("timestamp_ms", millis);
    let at = event_time(&event);
    assert_eq!(
        at.to_utc().unix_timestamp(),
        1_700_000_000,
        "the message was not stamped with the time it was sent"
    );
}

/// A server that only reports whole seconds still gets a time.
#[test]
fn a_message_without_milliseconds_uses_the_seconds() {
    let event = QueuedEvent::new("text_message")
        .str("target", "channel")
        .int("from_id", 2)
        .str("from_name", "Bob")
        .str("message", "hi")
        .long("timestamp", 1_700_000_000)
        .long("timestamp_ms", 0);
    assert_eq!(event_time(&event).to_utc().unix_timestamp(), 1_700_000_000);
}

/// No timestamp at all falls back to the time the event arrived.
#[test]
fn a_message_without_a_timestamp_is_stamped_now() {
    let event = QueuedEvent::new("text_message")
        .str("target", "channel")
        .int("from_id", 2)
        .str("from_name", "Bob")
        .str("message", "hi")
        .long("timestamp", 0)
        .long("timestamp_ms", 0);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let stamp = event_time(&event).to_utc().unix_timestamp();
    assert!(
        (stamp - now).abs() < 5,
        "the fallback stamped {stamp}, not about now ({now})"
    );
}

/// The bubble's time is hours and minutes, zero-padded.
#[test]
fn a_message_shows_the_clock_without_seconds() {
    let at = time::OffsetDateTime::from_unix_timestamp(3723)
        .expect("a timestamp")
        .to_offset(time::UtcOffset::from_hms(8, 0, 0).expect("an offset"));
    assert_eq!(crate::app::Desktop::sent_at(at), "09:02");
}

/// A line stamped at the given Unix second, read in UTC so the date is fixed.
fn at(second: i64) -> ChatMessage {
    let mut message = line(2, "Bob", false, false);
    message.at = time::OffsetDateTime::from_unix_timestamp(second)
        .expect("a timestamp")
        .to_offset(time::UtcOffset::UTC);
    message
}

#[test]
fn the_first_message_starts_its_day() {
    assert!(starts_a_day(&[at(0)], 0));
}

#[test]
fn messages_on_one_day_are_one_day() {
    let messages = vec![at(0), at(60), at(86_399)];
    assert!(starts_a_day(&messages, 0));
    assert!(!starts_a_day(&messages, 1));
    assert!(!starts_a_day(&messages, 2));
}

#[test]
fn crossing_midnight_starts_a_new_day() {
    // 1970-01-01 23:59:59 then 1970-01-02 00:00:00.
    let messages = vec![at(86_399), at(86_400)];
    assert!(
        starts_a_day(&messages, 1),
        "a message after midnight was left on the previous day"
    );
}

#[test]
fn a_new_day_starts_a_new_run() {
    // The same person, either side of midnight. The date line already breaks
    // the flow, so the first line of the new day needs its name back.
    let messages = vec![at(86_399), at(86_400)];
    assert!(
        starts_a_run(&messages, 1),
        "the name was dropped across the date line"
    );
}
