//! The layout of the two columns, measured on a real window.
//!
//! The channel tree is navigation and the column beside it is the one that
//! gives way. These tests pin that: the tree keeps the width the user chose
//! while the window shrinks, and the column is the one that gets narrower.

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext, px, size};
use gpui_kit::component::ResizableState;

use crate::app::Desktop;
use crate::i18n::Language;
use crate::theme::{SIDEBAR_DEFAULT, SIDEBAR_MIN};

/// Opens a window of the given width showing the two columns.
///
/// The tree is rendered empty — no connection — because the width it takes is
/// decided by the layout, not by what is in it.
fn two_columns(cx: &mut TestAppContext, width: f32) -> (Entity<Desktop>, VisualTestContext) {
    desktop(cx, width, false, None)
}

/// The window fixture behind every layout test: a two-column window, with the
/// settings page and an account side left as the caller asks for them.
fn desktop(
    cx: &mut TestAppContext,
    width: f32,
    show_settings: bool,
    account: Option<crate::account::Account>,
) -> (Entity<Desktop>, VisualTestContext) {
    // The divider's appearance asks the theme for its colours.
    cx.update(gpui_kit::init);
    let window = cx.open_window(size(px(width), px(600.)), |window, cx| Desktop {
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
        show_settings,
        language_dropdown_open: false,
        status_cache: String::new(),
        connection: None,
        inactive_tabs: Vec::new(),
        blank_server_tab: Some(crate::server_tabs::next_server_tab_id()),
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
        account,
        account_seen_signed_in: false,
        account_email: cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
        account_password: cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
        account_otp: cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
        account_recovery: cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
        account_use_recovery_key: false,
        account_password_masked: true,
        chat_selected: None,
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    let desktop = cx
        .update(|window, _| window.root::<Desktop>())
        .flatten()
        .expect("the window had no root");
    (desktop, cx)
}

/// The width the channel tree was laid out at.
fn tree_width(cx: &mut VisualTestContext) -> f32 {
    cx.debug_bounds("channel-tree")
        .expect("the tree was not rendered")
        .size
        .width
        .into()
}

/// The width the right-hand column was laid out at.
fn column_width(cx: &mut VisualTestContext) -> Option<f32> {
    cx.debug_bounds("right-column")
        .map(|bounds| bounds.size.width.into())
}

/// Resizes the window and draws a frame.
fn resize(cx: &mut VisualTestContext, width: f32) {
    cx.simulate_resize(size(px(width), px(600.)));
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
}

#[gpui::test]
fn the_tree_keeps_its_width_while_the_window_shrinks(cx: &mut TestAppContext) {
    let (_desktop, mut cx) = two_columns(cx, 1000.);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
    assert_eq!(tree_width(&mut cx), SIDEBAR_DEFAULT);

    // Narrower, but still wide enough for both. The tree keeps the width the
    // user chose and the column takes the rest.
    resize(&mut cx, 600.);
    assert_eq!(tree_width(&mut cx), SIDEBAR_DEFAULT);

    // Narrower still: the column is what gives way now, not the tree.
    resize(&mut cx, 500.);
    assert_eq!(
        tree_width(&mut cx),
        SIDEBAR_DEFAULT,
        "the tree gave ground to the column"
    );
    // The column has the rest of the window.
    assert_eq!(
        column_width(&mut cx),
        Some(500. - SIDEBAR_DEFAULT),
        "the column did not take the room the tree left"
    );
}

/// The column's own minimum width must not squeeze the tree.
///
/// The column used to refuse to shrink below `CONTENT_MIN`, and flexbox took
/// the difference out of the tree instead — so a window that could not hold
/// both ended up with a tree narrower than its own minimum.
#[gpui::test]
fn a_narrow_column_does_not_squeeze_the_tree(cx: &mut TestAppContext) {
    let (_desktop, mut cx) = two_columns(cx, 1000.);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
    assert_eq!(tree_width(&mut cx), SIDEBAR_DEFAULT);

    // Now too narrow for both. The tree keeps the width the user chose; the
    // column is what has to give way.
    resize(&mut cx, 300.);
    assert_eq!(
        tree_width(&mut cx),
        SIDEBAR_DEFAULT,
        "the tree was squeezed by the column"
    );
}

/// The tree never goes below its own minimum, whatever the window does.
#[gpui::test]
fn the_tree_keeps_its_own_minimum(cx: &mut TestAppContext) {
    let (_desktop, mut cx) = two_columns(cx, 1000.);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    resize(&mut cx, 200.);
    assert!(
        tree_width(&mut cx) >= SIDEBAR_MIN,
        "the tree went below its own minimum: {}",
        tree_width(&mut cx)
    );
}

/// The corner button is on top of the title bar, so a press reaches it and
/// opens the settings page.
#[gpui::test]
fn the_settings_button_opens_the_page(cx: &mut TestAppContext) {
    let (desktop, mut cx) = desktop(cx, 1000., false, None);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    let button = cx
        .debug_bounds("open-settings")
        .expect("the settings button was not drawn");
    cx.simulate_click(button.center(), Default::default());

    let open = cx.update(|window, cx| {
        _ = window.draw(cx);
        desktop.read(cx).show_settings
    });
    assert!(open, "the settings button did not open the page");
    for id in [
        "voice-gate-threshold",
        "voice-mic-test",
        "voice-mic-playback",
    ] {
        assert!(cx.debug_bounds(id).is_some(), "missing voice control {id}");
    }
    let right = cx
        .debug_bounds("voice-volume-gate")
        .expect("missing volume gate checkbox")
        .right();
    for id in ["voice-noise-suppression", "voice-music-bypass", "voice-ptt"] {
        let checkbox = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing checkbox {id}"));
        assert_eq!(checkbox.right(), right, "{id} is not right-aligned");
    }

    let track = cx.debug_bounds("voice-gate-threshold").unwrap();
    let position =
        |fraction| gpui::point(track.left() + track.size.width * fraction, track.center().y);
    let button = gpui::MouseButton::Left;
    // Drag without releasing so the test never writes the user's settings.
    cx.simulate_mouse_down(position(0.25f32), button, Default::default());
    cx.simulate_mouse_move(position(0.50f32), button, Default::default());
    cx.simulate_mouse_move(position(0.75f32), button, Default::default());
    assert_eq!(
        cx.update(|_, cx| desktop.read(cx).voice_preferences.gate_threshold()),
        -20
    );
}

/// The close button must receive the press even though the title bar's drag
/// region covers the same strip. If it does not, the press falls through to
/// the drag region, which turns a double click into a window zoom.
#[gpui::test]
fn the_settings_page_close_button_is_clickable(cx: &mut TestAppContext) {
    let (desktop, mut cx) = desktop(cx, 1000., true, None);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    let button = cx
        .debug_bounds("settings-done")
        .expect("the close button was not drawn");
    cx.simulate_click(button.center(), Default::default());

    let open = cx.update(|_, cx| desktop.read(cx).show_settings);
    assert!(!open, "the close button did not close the page");
}

/// The myTeamSpeak sign-in form appears before the other settings.
#[gpui::test]
fn the_settings_page_carries_the_sign_in_form(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("litespeak-account-layout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let account = crate::account::Account::start(Some(dir.join("account.json")))
        .expect("the account side to start");

    let (_desktop, mut cx) = desktop(cx, 1000., true, Some(account));
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    let sign_in = cx
        .debug_bounds("account-sign-in")
        .expect("the sign-in button was not drawn");
    let avatar = cx
        .debug_bounds("account-avatar-placeholder")
        .expect("the signed-out avatar placeholder was not drawn");
    assert!(avatar.bottom() < sign_in.top());
    let language = cx
        .debug_bounds("language-combo")
        .expect("the interface language control was not drawn");
    assert!(
        sign_in.bottom() < language.top(),
        "sign-in should appear before the interface settings"
    );
}

/// Resetting a session clears conversation state and the chat draft.
#[gpui::test]
fn resetting_a_session_clears_chat_state(cx: &mut TestAppContext) {
    let (desktop, mut cx) = desktop(cx, 1000., false, None);
    cx.update(|window, cx| {
        desktop.update(cx, |desktop, cx| {
            desktop.chat_input.update(cx, |input, cx| {
                input.set_value("synthetic draft", window, cx);
            });
            desktop.select_private_chat(
                crate::chat::PeerKey {
                    id: 7,
                    uid: "uid-7".into(),
                },
                "Bob".into(),
                window,
                cx,
            );
            desktop.seen_chat_sequence = Some(3);
            desktop.seen_log_revision = 4;
            crate::demo::apply_phase(desktop, 1);
            desktop.reset_session(window, cx);
        });
    });

    cx.update(|_, cx| {
        let desktop = desktop.read(cx);
        assert_eq!(desktop.chat_peer, 0);
        assert_eq!(desktop.chat_scope, crate::chat::ChatScope::Server);
        assert_eq!(desktop.seen_chat_sequence, None);
        assert_eq!(desktop.seen_log_revision, 0);
        assert!(desktop.demo_status.is_none());
        assert!(desktop.connection.is_none());
        assert!(desktop.chat_input.read(cx).value().is_empty());
    });
}

/// A draft can be edited before connecting and must survive a send attempt.
#[gpui::test]
fn disconnected_chat_send_preserves_the_draft(cx: &mut TestAppContext) {
    let (desktop, mut cx) = desktop(cx, 1000., false, None);
    cx.update(|window, cx| {
        desktop.update(cx, |desktop, cx| {
            desktop.chat_input.update(cx, |input, cx| {
                input.set_value("synthetic draft", window, cx);
            });
            assert!(!desktop.can_send_chat());
            desktop.send_chat_message(window, cx);
        });
    });

    cx.update(|_, cx| {
        assert_eq!(
            desktop.read(cx).chat_input.read(cx).value(),
            "synthetic draft"
        );
    });
}

#[gpui::test]
fn disconnected_chat_without_history_shows_only_the_status(cx: &mut TestAppContext) {
    let (desktop, mut cx) = two_columns(cx, 1000.);
    cx.update(|window, cx| {
        assert_eq!(desktop.read(cx).status_text(), "Not connected");
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("chat-status").is_some());
    assert!(cx.debug_bounds("chat-connect").is_none());
    assert!(cx.debug_bounds("chat-scope-row").is_none());
    assert!(cx.debug_bounds("chat-composer").is_none());
}

#[gpui::test]
fn disconnect_keeps_channel_chat_and_server_logs_in_the_tab(cx: &mut TestAppContext) {
    use crate::chat::{ChatScope, message_from_event};
    use crate::session::{Connection, LogKind};
    use litespeak_client::QueuedEvent;

    let (desktop, mut cx) = two_columns(cx, 1000.);
    cx.update(|window, cx| {
        desktop.update(cx, |desktop, cx| {
            let mut connection = Connection::for_test(1, Default::default());
            connection.snapshot.connected = true;
            let event = QueuedEvent::new("text_message")
                .str("target", "channel")
                .int("from_id", 2)
                .str("from_name", "Bob")
                .str("message", "Hello");
            connection.chat.push(message_from_event(&event).unwrap());
            desktop.connection = Some(connection);
            desktop.select_chat_scope(ChatScope::Channel, window, cx);
            desktop.disconnect_server_tab(1, window, cx);
            let connection = desktop.connection.as_ref().unwrap();
            assert!(connection.ended);
            assert!(!connection.is_connected());
            assert!(matches!(
                connection.log.last().unwrap().kind,
                LogKind::Disconnected
            ));
            assert_eq!(desktop.chat_scope, ChatScope::Channel);
        });
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("server-tab-bar").is_some());
    assert!(cx.debug_bounds("chat-bubble").is_some());
    assert!(cx.debug_bounds("chat-status").is_none());
    assert!(cx.debug_bounds("chat-connect").is_none());

    cx.update(|window, cx| {
        desktop.update(cx, |desktop, cx| {
            desktop.select_chat_scope(ChatScope::Server, window, cx);
            cx.notify();
        });
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("server-log-entry").is_some());
    assert!(cx.debug_bounds("chat-status").is_none());

    let close = cx.debug_bounds("server-tab-close-1").unwrap();
    cx.simulate_click(close.center(), Default::default());
    cx.update(|window, cx| {
        let desktop = desktop.read(cx);
        assert!(desktop.connection.is_none());
        assert_eq!(desktop.blank_server_tab, Some(1));
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("chat-status").is_some());
    assert!(cx.debug_bounds("server-log-entry").is_none());
    assert!(cx.debug_bounds("server-tab-close-1").is_none());
}

#[gpui::test]
fn switching_conversations_preserves_each_draft(cx: &mut TestAppContext) {
    use crate::chat::{ChatScope, PeerKey};

    let (desktop, mut cx) = desktop(cx, 1000., false, None);
    cx.update(|window, cx| {
        desktop.update(cx, |this, cx| {
            let bob = PeerKey {
                id: 2,
                uid: "uid-2".into(),
            };
            let carol = PeerKey {
                id: 3,
                uid: "uid-3".into(),
            };
            assert_eq!(this.chat_scope, ChatScope::Server);
            this.chat_input
                .update(cx, |input, cx| input.set_value("server draft", window, cx));
            this.select_chat_scope(ChatScope::Channel, window, cx);
            assert!(this.chat_input.read(cx).value().is_empty());
            this.chat_input
                .update(cx, |input, cx| input.set_value("channel draft", window, cx));
            this.select_private_chat(bob.clone(), "Bob".into(), window, cx);
            assert!(this.chat_input.read(cx).value().is_empty());
            this.chat_input
                .update(cx, |input, cx| input.set_value("Bob draft", window, cx));
            this.select_private_chat(carol, "Carol".into(), window, cx);
            assert!(this.chat_input.read(cx).value().is_empty());
            this.select_private_chat(bob, "Bob".into(), window, cx);
            assert_eq!(this.chat_input.read(cx).value(), "Bob draft");
            this.select_chat_scope(ChatScope::Channel, window, cx);
            assert_eq!(this.chat_input.read(cx).value(), "channel draft");
            this.select_chat_scope(ChatScope::Server, window, cx);
            assert_eq!(this.chat_input.read(cx).value(), "server draft");
        });
    });
}

#[gpui::test]
fn private_unread_survives_chat_history_eviction(cx: &mut TestAppContext) {
    use crate::chat::{MAX_MESSAGES, message_from_event, push_message};

    let (desktop, mut cx) = desktop(cx, 1000., false, None);
    cx.update(|_, cx| {
        desktop.update(cx, |this, _| {
            this.connection = Some(crate::session::Connection::for_test(1, Default::default()));
            let message = message_from_event(
                &litespeak_client::QueuedEvent::new("text_message")
                    .str("target", "client")
                    .int("from_id", 2)
                    .str("from_uid", "uid-2")
                    .str("from_name", "Bob")
                    .str("message", "hello"),
            )
            .unwrap();
            for _ in 0..=MAX_MESSAGES {
                push_message(&mut this.connection.as_mut().unwrap().chat, message.clone());
                this.refresh_private_chats();
            }
            assert_eq!(this.private_chats[0].unread, MAX_MESSAGES + 1);
            this.refresh_private_chats();
            assert_eq!(this.private_chats[0].unread, MAX_MESSAGES + 1);
        });
    });
}

#[gpui::test]
fn bookmarks_open_in_one_separate_window(cx: &mut TestAppContext) {
    let (desktop, mut main) = two_columns(cx, 1000.);
    let parent = main.update(|window, _| window.window_handle());
    cx.update(|cx| {
        cx.set_global(crate::LanguagePreference(Language::En));
        cx.set_global(crate::connect::BookmarksWindow::new(
            parent,
            desktop.downgrade(),
        ));
        crate::connect::open_bookmarks_window(cx);
    });
    cx.run_until_parked();
    let bookmark = cx
        .update(|cx| cx.windows().into_iter().find(|handle| *handle != parent))
        .expect("bookmarks have their own window");
    cx.update(crate::connect::open_bookmarks_window);
    cx.run_until_parked();
    cx.update(|cx| {
        let windows = cx.windows();
        assert_eq!(windows.len(), 2);
        assert!(windows.contains(&parent));
        assert!(windows.contains(&bookmark));
    });
}

#[gpui::test]
fn bookmark_menu_dispatch_can_update_the_active_window(cx: &mut TestAppContext) {
    let (desktop, mut main) = two_columns(cx, 1000.);
    let parent = main.update(|window, _| window.window_handle());
    cx.update(|cx| {
        cx.set_global(crate::connect::BookmarksWindow::new(
            parent,
            desktop.downgrade(),
        ));
        cx.on_action(crate::connect::connect_from_bookmark_menu);
    });

    main.dispatch_action(crate::ConnectBookmark {
        account_uuid: "account-1".into(),
        uuid: "bookmark-1".into(),
        new_tab: false,
    });

    cx.update(|cx| {
        assert_eq!(
            desktop.read(cx).connection_menu_error.as_deref(),
            Some("This bookmark is unavailable. Reopen the Bookmarks menu.")
        );
    });
}

#[gpui::test]
fn switching_server_tabs_preserves_the_session_and_composer(cx: &mut TestAppContext) {
    let (desktop, mut view) = two_columns(cx, 1000.);
    view.update(|window, cx| {
        desktop.update(cx, |desktop, cx| {
            desktop.connection = Some(crate::session::Connection::for_test(1, Default::default()));
            desktop
                .chat_input
                .update(cx, |input, cx| input.set_value("Alice draft", window, cx));
            desktop.folded_channels.insert(5);
            desktop.park_current_tab(cx);
            desktop.reset_session(window, cx);
            desktop.connection = Some(crate::session::Connection::for_test(2, Default::default()));
            desktop
                .chat_input
                .update(cx, |input, cx| input.set_value("Bob draft", window, cx));

            desktop.switch_server_tab(1, window, cx);
            assert_eq!(
                desktop.connection.as_ref().map(|connection| connection.id),
                Some(1)
            );
            assert_eq!(desktop.chat_input.read(cx).value(), "Alice draft");
            assert!(desktop.folded_channels.contains(&5));
            assert_eq!(desktop.inactive_tabs[0].id, 2);

            desktop.close_server_tab(1, window, cx);
            assert_eq!(
                desktop.connection.as_ref().map(|connection| connection.id),
                Some(2)
            );
            assert_eq!(desktop.chat_input.read(cx).value(), "Bob draft");
            assert!(desktop.inactive_tabs.is_empty());
        });
    });
}

#[gpui::test]
fn server_tabs_fit_in_the_title_bar_and_remain_clickable(cx: &mut TestAppContext) {
    let (desktop, mut view) = two_columns(cx, 1000.);
    view.update(|window, cx| {
        _ = window.draw(cx);
    });
    let original_tree = view.debug_bounds("channel-tree").unwrap();
    assert!(view.debug_bounds("server-tab-bar").is_some());

    view.update(|window, cx| {
        desktop.update(cx, |desktop, cx| {
            let mut first = crate::session::Connection::for_test(1, Default::default());
            first.snapshot.server.name = "Example Server".into();
            first.snapshot.connected = true;
            first.push_error("Synthetic log entry");
            desktop.blank_server_tab = None;
            desktop.connection = Some(first);
            cx.notify();
        });
        _ = window.draw(cx);
    });
    let one_tab = view.debug_bounds("server-tab-1").unwrap();
    assert!(view.debug_bounds("server-tab-close-1").is_some());

    view.update(|window, cx| {
        desktop.update(cx, |desktop, cx| {
            desktop.park_current_tab(cx);
            let mut second = crate::session::Connection::for_test(2, Default::default());
            second.snapshot.connected = true;
            desktop.connection = Some(second);
            cx.notify();
        });
        _ = window.draw(cx);
    });

    let tabs = view.debug_bounds("server-tab-bar").unwrap();
    let settings = view.debug_bounds("open-settings").unwrap();
    assert!(tabs.origin.y + tabs.size.height < px(crate::theme::HEADER_HEIGHT));
    assert!(tabs.origin.x + tabs.size.width < settings.origin.x);
    assert_eq!(view.debug_bounds("channel-tree").unwrap(), original_tree);

    let first = view.debug_bounds("server-tab-1").unwrap();
    assert_eq!(first.origin, one_tab.origin);
    assert!(view.debug_bounds("server-tab-close-1").is_some());
    view.simulate_click(first.center(), Default::default());
    view.update(|window, cx| {
        assert_eq!(desktop.read(cx).connection.as_ref().unwrap().id, 1);
        _ = window.draw(cx);
    });

    let close = view.debug_bounds("server-tab-close-2").unwrap();
    view.simulate_click(close.center(), Default::default());
    view.update(|window, cx| {
        let desktop = desktop.read(cx);
        assert_eq!(desktop.connection.as_ref().unwrap().id, 1);
        let parked = desktop.inactive_tabs[0].connection.as_ref().unwrap();
        assert_eq!(parked.id, 2);
        assert!(parked.ended);
        assert!(!parked.is_connected());
        _ = window.draw(cx);
    });
    let close = view.debug_bounds("server-tab-close-2").unwrap();
    view.simulate_click(close.center(), Default::default());
    view.update(|window, cx| {
        let desktop = desktop.read(cx);
        assert_eq!(desktop.connection.as_ref().unwrap().id, 1);
        assert!(desktop.inactive_tabs.is_empty());
        _ = window.draw(cx);
    });
    assert_eq!(view.debug_bounds("server-tab-1"), Some(one_tab));
    let close = view.debug_bounds("server-tab-close-1").unwrap();
    view.simulate_click(close.center(), Default::default());
    view.update(|window, cx| {
        let desktop = desktop.read(cx);
        let connection = desktop.connection.as_ref().unwrap();
        assert_eq!(connection.id, 1);
        assert!(connection.ended);
        assert!(!connection.is_connected());
        assert_eq!(connection.log.len(), 2);
        assert!(desktop.blank_server_tab.is_none());
        _ = window.draw(cx);
    });
    assert!(view.debug_bounds("server-log-entry").is_some());
    let close = view.debug_bounds("server-tab-close-1").unwrap();
    view.simulate_click(close.center(), Default::default());
    view.update(|window, cx| {
        let desktop = desktop.read(cx);
        assert!(desktop.connection.is_none());
        assert_eq!(desktop.blank_server_tab, Some(1));
        _ = window.draw(cx);
    });
    assert!(view.debug_bounds("server-tab-bar").is_some());
    assert!(view.debug_bounds("server-tab-close-1").is_none());
}

#[gpui::test]
fn add_button_creates_and_switches_between_blank_server_tabs(cx: &mut TestAppContext) {
    let (desktop, mut view) = two_columns(cx, 1000.);
    let first = view.update(|window, cx| {
        let desktop = desktop.read(cx);
        assert!(desktop.connection.is_none());
        let id = desktop.blank_server_tab.unwrap();
        _ = window.draw(cx);
        id
    });
    let first_tab = view
        .debug_bounds(format!("server-tab-{first}").leak())
        .unwrap();
    let first_close = format!("server-tab-close-{first}").leak();
    assert!(view.debug_bounds(first_close).is_none());
    let add = view.debug_bounds("server-tab-add").unwrap();
    assert!(first_tab.origin.x + first_tab.size.width <= add.origin.x);
    assert!(view.debug_bounds("chat-status").is_some());
    view.simulate_click(add.center(), Default::default());

    view.update(|window, cx| {
        let desktop = desktop.read(cx);
        assert_ne!(desktop.blank_server_tab, Some(first));
        assert!(desktop.connection.is_none());
        assert_eq!(desktop.inactive_tabs[0].id, first);
        _ = window.draw(cx);
    });
    let first_tab = view
        .debug_bounds(format!("server-tab-{first}").leak())
        .unwrap();
    view.simulate_click(first_tab.center(), Default::default());
    view.update(|window, cx| {
        assert_eq!(desktop.read(cx).blank_server_tab, Some(first));
        _ = window.draw(cx);
    });

    let close = view.debug_bounds(first_close).unwrap();
    view.simulate_click(close.center(), Default::default());
    view.update(|window, cx| {
        desktop.update(cx, |desktop, cx| {
            let remaining = desktop.blank_server_tab.unwrap();
            assert_ne!(remaining, first);
            assert!(desktop.inactive_tabs.is_empty());
            desktop.close_server_tab(remaining, window, cx);
            assert_eq!(desktop.blank_server_tab, Some(remaining));
        });
    });
}

#[test]
fn native_bookmark_blueprint_pairs_both_actions_with_each_bookmark() {
    use gpui::MenuItem;
    let bookmarks = [
        crate::BookmarkMenuEntry {
            account_uuid: "account-1".into(),
            uuid: "bookmark-1".into(),
            name: "Alice".into(),
        },
        crate::BookmarkMenuEntry {
            account_uuid: "account-1".into(),
            uuid: "bookmark-2".into(),
            name: "Bob".into(),
        },
    ];
    let menus = crate::app_menus(Language::ZhHans, &[], &bookmarks);
    assert_eq!(menus[1].name.as_ref(), "连接");
    assert_eq!(menus[2].name.as_ref(), "书签");
    let [
        items @ ..,
        MenuItem::Separator,
        MenuItem::Action { name: edit, .. },
    ] = menus[2].items.as_slice()
    else {
        panic!("expected bookmark rows, a divider and an edit action")
    };
    assert_eq!(edit.as_ref(), "编辑书签…");
    #[cfg(target_os = "macos")]
    let (rows, labels) = {
        assert_eq!(items.len(), bookmarks.len() * 2);
        (
            items.chunks_exact(2).collect::<Vec<_>>(),
            bookmarks
                .iter()
                .map(|bookmark| [bookmark.name.as_str(); 2])
                .collect::<Vec<_>>(),
        )
    };
    #[cfg(not(target_os = "macos"))]
    let (rows, labels) = {
        assert_eq!(items.len(), bookmarks.len());
        let rows = items
            .iter()
            .zip(&bookmarks)
            .map(|(item, bookmark)| {
                let MenuItem::Submenu(row) = item else {
                    panic!("expected a bookmark submenu")
                };
                assert_eq!(row.name.as_ref(), bookmark.name);
                assert_eq!(row.items.len(), 2);
                row.items.as_slice()
            })
            .collect::<Vec<_>>();
        (rows, vec![["连接", "在新标签页连接"]; bookmarks.len()])
    };
    for ((row, labels), bookmark) in rows.into_iter().zip(labels).zip(&bookmarks) {
        for ((item, label), opens_new_tab) in row.iter().zip(labels).zip([false, true]) {
            let MenuItem::Action { name, action, .. } = item else {
                panic!("expected a connection action")
            };
            assert_eq!(name.as_ref(), label);
            let action = action
                .as_any()
                .downcast_ref::<crate::ConnectBookmark>()
                .unwrap();
            assert_eq!(action.uuid, bookmark.uuid);
            assert_eq!(action.account_uuid, bookmark.account_uuid);
            assert_eq!(action.new_tab, opens_new_tab);
        }
    }
}
