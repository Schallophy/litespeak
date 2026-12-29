//! The channel tree: folding a channel's member list, and moving into a
//! channel.
//!
//! The tree is the shell's navigation, so its two gestures are pinned here:
//! the arrow folds one channel's members away without touching the others,
//! and a double click on a channel name asks the server to move this client
//! into it.
//!
//! The server is not involved. The tree draws what the snapshot holds, and
//! the move is a command the shell sends; what the server does with it is
//! the server's own test's business.

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext, px, size};
use gpui_kit::component::ResizableState;
use litespeak_client::state::ChannelNode;
use litespeak_client::{ChannelEntry, UserEntry};

use crate::app::Desktop;
use crate::i18n::Language;

/// The channel the fixture server has.
const CHANNEL_ID: i64 = 7;
/// A second channel, so the tests can tell one channel's fold from another's.
const OTHER_CHANNEL_ID: i64 = 8;

/// A member of the fixture server's channel.
fn member(id: i32, nickname: &str, channel_id: i64) -> UserEntry {
    UserEntry {
        id,
        database_id: id as i64,
        uid: String::new(),
        nickname: nickname.to_string(),
        channel_id,
        ..UserEntry::default()
    }
}

/// A channel of the fixture server.
fn channel(id: i64, name: &str) -> ChannelEntry {
    ChannelEntry {
        id,
        name: name.to_string(),
        ..ChannelEntry::default()
    }
}

/// Opens a window showing a tree with one channel and one member in it.
fn tree_with_a_member(cx: &mut TestAppContext) -> (Entity<Desktop>, VisualTestContext) {
    // The divider's appearance asks the theme for its colours.
    cx.update(gpui_kit::init);
    let window = cx.open_window(size(px(1000.), px(600.)), |window, cx| {
        let mut snapshot = litespeak_client::Snapshot::default();
        snapshot.channel_tree = vec![ChannelNode {
            id: CHANNEL_ID,
            depth: 0,
        }];
        snapshot.channels = vec![channel(CHANNEL_ID, "Lobby")];
        snapshot.users = vec![member(1, "Alice", CHANNEL_ID)];
        let connection = crate::session::Connection::for_test(1, snapshot);
        Desktop {
            focus_handle: cx.focus_handle(),
            columns: cx.new(|_| ResizableState::default()),
            window_move: crate::window_move::WindowMoveState::default(),
            show_drag_region: false,
            show_alignment_debug: false,
            language: Language::En,
            status_top: 0.,
            status_baseline: 0.,
            status_metrics: None,
            traffic_light_rect: None,
            show_settings: false,
            language_dropdown_open: false,
            status_cache: String::new(),
            connection: Some(connection),
            inactive_tabs: Vec::new(),
            blank_server_tab: None,
            server_tab_scroll: gpui::ScrollHandle::new(),
            connection_menu_error: None,
            poll_task: None,
            connect_dialog_open: false,
            seen_log_revision: 0,
            folded_channels: std::collections::HashSet::new(),
            fold_animations: std::collections::HashMap::new(),
            password_prompt: None,
            channel_name_prompt: None,
            management_prompt: None,
            chat_scope: crate::chat::ChatScope::Server,
            chat_peer: 0,
            chat_peer_uid: String::new(),
            private_chats: Vec::new(),
            chat_drafts: std::collections::HashMap::new(),
            chat_input: cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
            chat_scroll: gpui::ScrollHandle::new(),
            seen_chat_sequence: None,
            demo_status: None,
            audio: None,
            voice_preferences: crate::voice::Preferences::default(),
            volume_gate_slider: None,
            push_to_talk_active: false,
            shortcut_editor: Default::default(),
            microphone_test: Default::default(),
            voice_error: None,
            voice_input_fallback: false,
            voice_output_fallback: false,
            account: None,
            account_seen_signed_in: false,
            account_email: cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
            account_password: cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
            account_otp: cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
            account_recovery: cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
            account_use_recovery_key: false,
            account_password_masked: true,
            chat_selected: None,
        }
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    let desktop = cx
        .update(|window, _| window.root::<Desktop>())
        .flatten()
        .expect("the window had no root");
    (desktop, cx)
}

#[gpui::test]
fn a_folded_channel_hides_its_members(cx: &mut TestAppContext) {
    let (desktop, mut cx) = tree_with_a_member(cx);
    // Reduced motion: the fold's animation jumps to its end, so the test sees
    // the settled layout instead of a frame of the transition.
    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    // The member is there to begin with: the tree starts expanded.
    assert!(
        cx.debug_bounds("Alice").is_some(),
        "the member was not drawn"
    );

    cx.update(|_, cx| {
        desktop.update(cx, |this, cx| {
            this.toggle_channel_folded(CHANNEL_ID);
            cx.notify();
        });
    });
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    let members = cx
        .debug_bounds("channel-members")
        .expect("the member container was not drawn");
    assert_eq!(
        f32::from(members.size.height),
        0.,
        "the members still take height after the channel was folded"
    );
}

#[gpui::test]
fn unfolding_a_channel_shows_its_members_again(cx: &mut TestAppContext) {
    let (desktop, mut cx) = tree_with_a_member(cx);
    // Reduced motion: the unfold jumps to its end, so the test measures the
    // settled layout rather than the first frame of the transition.
    cx.update(|_, cx| cx.set_reduce_motion(true));

    cx.update(|_, cx| {
        desktop.update(cx, |this, cx| {
            this.toggle_channel_folded(CHANNEL_ID);
            this.toggle_channel_folded(CHANNEL_ID);
            cx.notify();
        });
    });
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    let members = cx
        .debug_bounds("channel-members")
        .expect("the member container was not drawn");
    assert!(
        f32::from(members.size.height) > 0.,
        "the members take no height after the channel was unfolded"
    );
    assert!(
        cx.debug_bounds("Alice").is_some(),
        "the member was not drawn after the channel was unfolded"
    );
}

#[gpui::test]
fn folding_one_channel_leaves_the_others_alone(cx: &mut TestAppContext) {
    let (desktop, mut cx) = tree_with_a_member(cx);

    // A channel that was never folded is not folded. The set holds the
    // folded ones, so a channel that is not in it shows its members.
    cx.update(|_, cx| {
        desktop.update(cx, |this, cx| {
            this.toggle_channel_folded(OTHER_CHANNEL_ID);
            cx.notify();
        });
    });
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    assert!(
        cx.debug_bounds("Alice").is_some(),
        "folding another channel took this one's members away"
    );
}

#[gpui::test]
fn only_a_double_click_asks_to_move_into_a_channel(_cx: &mut TestAppContext) {
    let click = |count: usize| gpui::MouseDownEvent {
        position: gpui::Point::new(px(10.), px(10.)),
        button: gpui::MouseButton::Left,
        click_count: count,
        ..Default::default()
    };

    // A click that never becomes a double click asks for nothing: the shell
    // has no way to enter a channel by accident.
    assert!(
        !crate::connect::asks_for_channel(&click(1)),
        "a single click asked to move into the channel"
    );
    assert!(
        crate::connect::asks_for_channel(&click(2)),
        "a double click did not ask to move into the channel"
    );
}

/// The command that moves into a channel carries the channel and the
/// password, and quotes the password the way JSON wants it quoted.
#[gpui::test]
fn the_move_into_a_channel_carries_its_password(_cx: &mut TestAppContext) {
    assert_eq!(
        crate::connect::join_channel_args(CHANNEL_ID, None),
        r#"{"channelId":7}"#
    );
    assert_eq!(
        crate::connect::join_channel_args(CHANNEL_ID, Some("secret")),
        r#"{"channelId":7,"password":"secret"}"#
    );
    // A password with a quote in it has to survive the trip: the command is
    // JSON, and a raw quote would end the string early.
    assert_eq!(
        crate::connect::join_channel_args(CHANNEL_ID, Some(r#"a"b"#)),
        r#"{"channelId":7,"password":"a\"b"}"#
    );
}

/// The fold arrow and the channel name do not sit against each other.
///
/// The arrow is its own click target and draws a chevron inside an 18-point
/// box; with no gap after it the chevron's edge was almost touching the first
/// letter of the name it folds. The test measures the two bounds, so a future
/// row rewrite cannot quietly close the space again.
#[gpui::test]
fn the_fold_arrow_leaves_room_before_the_name(cx: &mut TestAppContext) {
    let (_desktop, mut cx) = tree_with_a_member(cx);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    let arrow = cx
        .debug_bounds("channel-fold")
        .expect("the fold arrow was not drawn");
    let name = cx
        .debug_bounds("channel-name")
        .expect("the channel name was not drawn");

    let gap = f32::from(name.origin.x) - f32::from(arrow.origin.x + arrow.size.width);
    assert!(
        gap >= 4.,
        "only {gap} points between the fold arrow and the name"
    );
}

#[gpui::test]
fn server_chat_shows_logs_in_the_timeline(cx: &mut TestAppContext) {
    use crate::chat::{ChatMessage, ChatScope};
    use crate::session::{LogEntry, LogKind};

    let (desktop, mut cx) = tree_with_a_member(cx);
    cx.update(|window, cx| {
        desktop.update(cx, |this, cx| {
            assert_eq!(this.chat_scope, ChatScope::Server);
            let connection = this.connection.as_mut().unwrap();
            let greeting_at = time::OffsetDateTime::now_utc();
            connection.log.push(LogEntry {
                at: greeting_at,
                kind: LogKind::ServerGreeting(
                    "  [color=#ff0000]欢迎  Alice\n[color=blue][b]Bob[/b][/color][/color]  ".into(),
                ),
            });
            let at = greeting_at + time::Duration::seconds(1);
            connection.log.push(LogEntry {
                at,
                kind: LogKind::Disconnected,
            });
            connection.chat.push(ChatMessage {
                sequence: 1,
                scope: ChatScope::Server,
                peer_id: 0,
                peer_uid: String::new(),
                from_id: 2,
                from_name: "Bob".into(),
                text: "hello".into(),
                mine: false,
                poke: false,
                at: at + time::Duration::seconds(1),
            });
            cx.notify();
        });
        _ = window.draw(cx);
    });

    let scopes = cx.debug_bounds("chat-scope-row").unwrap();
    let server = cx.debug_bounds("chat-scope-server").unwrap();
    let channel = cx.debug_bounds("chat-scope-channel").unwrap();
    assert!(server.origin.x + server.size.width <= channel.origin.x);
    let log = cx.debug_bounds("server-log-entry").unwrap();
    let greeting_stamp = cx.debug_bounds("server-greeting-stamp").unwrap();
    let log_stamp = cx.debug_bounds("server-log-stamp").unwrap();
    let continuation = cx.debug_bounds("server-greeting-continuation").unwrap();
    assert_eq!(greeting_stamp.size, log_stamp.size);
    assert_eq!(greeting_stamp.origin.x, log_stamp.origin.x);
    assert_eq!(continuation.origin.x, greeting_stamp.origin.x);
    assert!(continuation.origin.y > greeting_stamp.origin.y);
    let message = cx.debug_bounds("chat-bubble").unwrap();
    assert!(log.origin.y >= scopes.origin.y + scopes.size.height);
    assert!(log.origin.y + log.size.height <= message.origin.y);
    assert!(cx.debug_bounds("right-tabs").is_none());

    cx.update(|window, cx| {
        desktop.update(cx, |this, cx| {
            this.select_chat_scope(ChatScope::Channel, window, cx);
            cx.notify();
        });
        _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("server-log-entry").is_none());
}

/// A name belongs to the conversation, not to the thing that person said: it
/// is drawn above the bubble, outside its background.
#[gpui::test]
fn a_name_sits_outside_the_bubble(cx: &mut TestAppContext) {
    use crate::chat::{ChatMessage, ChatScope};

    let (desktop, mut cx) = tree_with_a_member(cx);
    let message = ChatMessage {
        sequence: 1,
        scope: ChatScope::Channel,
        peer_id: 0,
        peer_uid: String::new(),
        from_id: 2,
        from_name: "Bob".to_string(),
        text: "hello".to_string(),
        mine: false,
        poke: false,
        at: time::OffsetDateTime::now_utc(),
    };
    cx.update(|_, cx| {
        desktop.update(cx, |this, cx| {
            this.connection
                .as_mut()
                .expect("a connection")
                .chat
                .push(message);
            this.chat_scope = ChatScope::Channel;
            cx.notify();
        });
    });
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    let name = cx
        .debug_bounds("chat-name")
        .expect("the name was not drawn");
    let bubble = cx
        .debug_bounds("chat-bubble")
        .expect("the bubble was not drawn");
    let name_bottom = f32::from(name.origin.y) + f32::from(name.size.height);
    let bubble_top = f32::from(bubble.origin.y);
    assert!(
        name_bottom <= bubble_top + 0.5,
        "the name ran into the bubble: name ends at {name_bottom}, bubble starts at {bubble_top}"
    );
}

/// Every toggle counts, so each click restarts the animation and the final
/// state always matches the parity of the clicks.
#[gpui::test]
fn folding_counts_every_toggle(cx: &mut TestAppContext) {
    let (desktop, mut cx) = tree_with_a_member(cx);

    for expected in 1..=5u64 {
        cx.update(|_, cx| {
            desktop.update(cx, |this, _| this.toggle_channel_folded(CHANNEL_ID));
        });
        let (folded, toggles) = cx.update(|_, cx| {
            let desktop = desktop.read(cx);
            (
                desktop.folded_channels.contains(&CHANNEL_ID),
                desktop.fold_animations.get(&CHANNEL_ID).copied(),
            )
        });
        assert_eq!(toggles, Some(expected), "click {expected} did not count");
        assert_eq!(
            folded,
            expected % 2 == 1,
            "click {expected} left the list in the wrong state"
        );
    }
}

/// The foot of the tree carries this client's own state.
#[gpui::test]
fn the_tree_shows_this_clients_controls(cx: &mut TestAppContext) {
    let (_desktop, mut cx) = tree_with_a_member(cx);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    assert!(
        cx.debug_bounds("self-status").is_some(),
        "the strip of own-state controls was not drawn"
    );
}

/// A member row says what that member is doing, the way the status bar says
/// what this client is doing.
#[gpui::test]
fn a_member_row_carries_the_state_mark(cx: &mut TestAppContext) {
    let (_desktop, mut cx) = tree_with_a_member(cx);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    let row = cx
        .debug_bounds("Alice")
        .expect("the member row was not drawn");
    let mark = cx
        .debug_bounds("member-state-1")
        .expect("the member row had no state mark");

    let above = f32::from(mark.origin.y - row.origin.y);
    let below = f32::from(row.origin.y + row.size.height - mark.origin.y - mark.size.height);
    assert!(
        above >= 4. && below >= 4.,
        "the state mark is {above} from the top and {below} from the bottom of the row"
    );
    assert!(
        mark.origin.x >= row.origin.x,
        "the state mark is drawn outside the row"
    );
}

/// The strip is a row of targets, not a footnote: its controls sit in it with
/// room above and below rather than filling it edge to edge.
#[gpui::test]
fn the_state_bar_leaves_room_around_its_controls(cx: &mut TestAppContext) {
    let (_desktop, mut cx) = tree_with_a_member(cx);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    let bar = cx
        .debug_bounds("self-status")
        .expect("the strip of own-state controls was not drawn");

    for id in [
        "self-control-mic",
        "self-control-speaker",
        "self-control-away",
    ] {
        let control = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("{id} was not drawn"));
        let above = f32::from(control.origin.y - bar.origin.y);
        let below =
            f32::from(bar.origin.y + bar.size.height - control.origin.y - control.size.height);
        assert!(
            above >= 6. && below >= 6.,
            "{id} sits {above} above and {below} below the strip"
        );
    }
}

/// A connection with no server behind it flips its own state.
///
/// That is the demo: there is nobody to tell, so the switch is local — and it
/// is the only path in the shell that does not go through the server.
#[gpui::test]
fn a_control_flips_without_a_server(cx: &mut TestAppContext) {
    let (desktop, mut cx) = tree_with_a_member(cx);

    let muted = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            desktop
                .read(cx)
                .connection
                .as_ref()
                .expect("a connection")
                .snapshot
                .input_muted
        })
    };

    let before = muted(&mut cx);
    cx.update(|_, cx| {
        desktop.update(cx, |this, cx| {
            this.toggle_control(crate::app::SelfControl::Mic);
            cx.notify();
        });
    });
    let after = muted(&mut cx);

    assert_ne!(before, after, "the microphone control did nothing");
}

/// The dot left of the avatar shows one state, worst first.
#[test]
fn the_self_state_follows_its_precedence() {
    use crate::channels::{SelfState, self_state};

    // Nothing to report.
    assert_eq!(self_state(false, false, false, false), SelfState::Idle);
    // Talking only shows when nothing is wrong.
    assert_eq!(self_state(false, false, false, true), SelfState::Talking);
    // The microphone outranks talking.
    assert_eq!(self_state(false, false, true, true), SelfState::MicMuted);
    // Not hearing outranks not being heard.
    assert_eq!(
        self_state(false, true, true, true),
        SelfState::SpeakerMuted,
        "the speaker was hidden behind the microphone"
    );
    // Away hides everything.
    assert_eq!(
        self_state(true, true, true, true),
        SelfState::Away,
        "away was hidden behind the speaker"
    );
}

/// A channel commander's dot is orange, and only the dot's colour changes.
#[test]
fn a_channel_commander_gets_the_orange_dot() {
    use crate::channels::{SelfState, state_dot_colour};
    use crate::theme::{
        STATUS_COMMANDER_IDLE, STATUS_COMMANDER_TALKING, STATUS_IDLE, STATUS_TALKING,
    };

    assert_eq!(state_dot_colour(SelfState::Idle, false), Some(STATUS_IDLE));
    assert_eq!(
        state_dot_colour(SelfState::Talking, false),
        Some(STATUS_TALKING)
    );
    assert_eq!(
        state_dot_colour(SelfState::Idle, true),
        Some(STATUS_COMMANDER_IDLE)
    );
    assert_eq!(
        state_dot_colour(SelfState::Talking, true),
        Some(STATUS_COMMANDER_TALKING)
    );

    // The states that draw an icon never reach a dot, commander or not.
    for state in [
        SelfState::Away,
        SelfState::SpeakerMuted,
        SelfState::MicMuted,
    ] {
        assert_eq!(state_dot_colour(state, true), None);
    }
}

/// The carousel walks the four looks of the ball, and only those.
///
/// The microphone, the speaker and away have icons of their own and are one
/// click away, so the carousel does not spend a phase on them — and must not,
/// because a phase that set them would also move the controls.
#[test]
fn the_demo_carousel_walks_the_four_looks_of_the_ball() {
    use crate::channels::{SelfState, self_state, state_dot_colour};
    use crate::theme::{
        STATUS_COMMANDER_IDLE, STATUS_COMMANDER_TALKING, STATUS_IDLE, STATUS_TALKING,
    };

    let looks: Vec<(SelfState, Option<u32>)> = crate::demo::PHASES
        .iter()
        .map(|&(talking, commander)| {
            let state = self_state(false, false, false, talking);
            (state, state_dot_colour(state, commander))
        })
        .collect();

    for look in [
        (SelfState::Idle, Some(STATUS_IDLE)),
        (SelfState::Talking, Some(STATUS_TALKING)),
        (SelfState::Idle, Some(STATUS_COMMANDER_IDLE)),
        (SelfState::Talking, Some(STATUS_COMMANDER_TALKING)),
    ] {
        assert!(looks.contains(&look), "{look:?} is not in the carousel");
    }

    // The three icon states are reached by pressing a control, so they are not
    // part of the rotation.
    for state in [
        SelfState::MicMuted,
        SelfState::SpeakerMuted,
        SelfState::Away,
    ] {
        assert!(
            !looks.iter().any(|(seen, _)| *seen == state),
            "{state:?} is in the carousel"
        );
    }
}

// The carousel moves the dot, not what the controls read.
///
/// Checked after every phase, not at the end: the last phase happens to leave
/// the controls where they started, so a single comparison at the end would
/// pass while every phase in between moved them.
#[gpui::test]
fn the_carousel_leaves_the_controls_alone(cx: &mut TestAppContext) {
    let (desktop, mut cx) = tree_with_a_member(cx);

    let controls = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let connection = desktop.read(cx).connection.as_ref().expect("a connection");
            (
                connection.snapshot.input_muted,
                connection.snapshot.output_muted,
                connection.snapshot.away,
            )
        })
    };

    let before = controls(&mut cx);
    for phase in 0..crate::demo::PHASES.len() {
        cx.update(|_, cx| {
            desktop.update(cx, |this, cx| {
                crate::demo::apply_phase(this, phase);
                cx.notify();
            });
        });
        assert_eq!(
            before,
            controls(&mut cx),
            "phase {phase} moved the controls along with the dot"
        );
    }
}
