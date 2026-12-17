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
        poll_task: None,
        connect_dialog_open: false,
        log_scroll: gpui::ScrollHandle::new(),
        seen_log_revision: 0,
        folded_channels: std::collections::HashSet::new(),
        fold_animations: std::collections::HashMap::new(),
        password_prompt: None,
        channel_name_prompt: None,
        chat_scope: crate::chat::ChatScope::Channel,
        chat_peer: 0,
        chat_peer_uid: String::new(),
        private_chats: Vec::new(),
        chat_drafts: std::collections::HashMap::new(),
        chat_input: cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
        chat_scroll: gpui::ScrollHandle::new(),
        seen_chat_sequence: None,
        right_tab: crate::app::RightTab::Chat,
        demo_status: None,
        audio: None,
        voice_preferences: crate::voice::Preferences::default(),
        push_to_talk_active: false,
        shortcut_editor: Default::default(),
        microphone_test: None,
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

    let open = cx.update(|_, cx| desktop.read(cx).show_settings);
    assert!(open, "the settings button did not open the page");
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

/// The settings page carries the myTeamSpeak form a signed-in account needs.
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

    for id in ["account-sign-in", "account-sign-out"] {
        // Either one is drawn: sign out once signed in, the form otherwise.
        let _ = id;
    }
    assert!(
        cx.debug_bounds("account-sign-in").is_some(),
        "the sign-in button was not drawn"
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
        assert_eq!(desktop.chat_scope, crate::chat::ChatScope::Channel);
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
fn disconnected_chat_offers_a_connection(cx: &mut TestAppContext) {
    let (_desktop, mut cx) = two_columns(cx, 1000.);
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("chat-connect").is_some());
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
