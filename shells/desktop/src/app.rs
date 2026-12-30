//! Main view state and root layout.

use std::collections::{HashMap, HashSet};

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ScrollHandle, TitlebarOptions, Window, WindowBounds, WindowOptions, canvas, div,
    point, prelude::*, px, rgb, rgba, size,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable;
use gpui_kit::component::input::InputState;
use gpui_kit::component::{ResizableState, h_resizable, resizable_panel};

use crate::Connections;
use crate::LanguagePreference;
use crate::debug::{show_alignment_debug, show_drag_region};
use crate::demo;
use crate::divider;
use crate::i18n::{self, Language};
use crate::install_app_menus;
use crate::theme::*;
use crate::typography;
use crate::window::{self, DebugRect};
use crate::window_move::{self, WindowMoveState};
use crate::window_root::WindowRoot;

pub struct Desktop {
    pub(crate) focus_handle: FocusHandle,
    /// The state of the two columns.
    ///
    /// The group holds the channel tree and the column beside it, and the
    /// state holds how wide each one is. The tree keeps the width the user
    /// gave it; the column takes what is left.
    pub(crate) columns: Entity<ResizableState>,
    /// A press on the title bar that may yet become a window move.
    ///
    /// The move is not asked for on the press itself: macOS starts a drag
    /// session for a press that never moved and complains about it. The press
    /// is remembered here and the move is asked for once the pointer travels.
    pub(crate) window_move: WindowMoveState,
    pub(crate) show_drag_region: bool,
    pub(crate) show_alignment_debug: bool,
    pub(crate) language: Language,
    pub(crate) status_top: f32,
    pub(crate) status_baseline: f32,
    pub(crate) status_metrics: Option<typography::Metrics>,
    pub(crate) traffic_light_rect: Option<DebugRect>,
    pub(crate) show_settings: bool,
    pub(crate) language_dropdown_open: bool,
    pub(crate) status_cache: String,
    pub(crate) connection: Option<crate::session::Connection>,
    pub(crate) blank_server_tab: Option<u64>,
    pub(crate) inactive_tabs: Vec<crate::server_tabs::ParkedTab>,
    pub(crate) server_tab_scroll: gpui::ScrollHandle,
    pub(crate) connection_menu_error: Option<String>,
    pub(crate) poll_task: Option<gpui::Task<()>>,
    pub(crate) connect_dialog_open: bool,
    pub(crate) seen_log_revision: u64,
    /// The channels whose member list the user has folded away.
    ///
    /// Every channel starts expanded, and a channel the user folds stays
    /// folded until they unfold it. The set is the folded ones, not the open
    /// ones, because a channel that has not arrived yet is not folded — it is
    /// simply not there.
    pub(crate) folded_channels: HashSet<i64>,
    /// How many times each channel's fold has been toggled.
    ///
    /// The counter is the animation's key: a click makes a new element id, so
    /// the list animates from its settled state each time instead of a first
    /// render animating on its own.
    pub(crate) fold_animations: std::collections::HashMap<i64, u64>,
    /// The channel whose password is being asked for.
    ///
    /// A channel with a password cannot be entered without it, so the click
    /// that would enter it opens a small prompt instead. The prompt is a
    /// floating layer over the window, not a row in the layout, so the tree
    /// does not jump when it opens.
    pub(crate) password_prompt: Option<ChannelPrompt>,
    /// The name form for creating or renaming a channel.
    pub(crate) channel_name_prompt: Option<ChannelNamePrompt>,
    pub(crate) management_prompt: Option<crate::management::Prompt>,
    /// Which conversation the chat is showing.
    pub(crate) chat_scope: crate::chat::ChatScope,
    /// The client the private conversation is with, or `0` for none.
    ///
    /// The private scope is only offered when there is a client to talk to:
    /// a private chat with nobody is an empty box.
    pub(crate) chat_peer: i32,
    /// The name of that client, shown in the scope row.
    pub(crate) chat_peer_uid: String,
    /// Conversations discovered from the member list or private events.
    pub(crate) private_chats: Vec<crate::chat::PrivateConversation>,
    /// Drafts are held in memory and keyed by stable peer identity.
    pub(crate) chat_drafts: HashMap<(crate::chat::ChatScope, crate::chat::PeerKey), String>,
    /// The message being typed.
    pub(crate) chat_input: Entity<gpui_kit::component::input::InputState>,
    pub(crate) chat_scroll: ScrollHandle,
    /// The newest visible message from the previous frame, even at the history limit.
    pub(crate) seen_chat_sequence: Option<u64>,
    /// What the demo carousel is showing, when there is one.
    pub(crate) demo_status: Option<DemoStatus>,
    /// The microphone and the speaker, while a session is open.
    ///
    /// Dropping this stops both devices, which is what a disconnect is.
    pub(crate) audio: Option<crate::audio::Audio>,
    /// Persisted local voice routing and talk mode.
    pub(crate) voice_preferences: crate::voice::Preferences,
    pub(crate) volume_gate_slider: Option<(
        Entity<gpui_kit::base::slider::SliderState>,
        gpui::FocusHandle,
    )>,
    pub(crate) push_to_talk_active: bool,
    pub(crate) shortcut_editor: crate::shortcuts::Editor,
    pub(crate) microphone_test: crate::audio::MicrophoneTest,
    pub(crate) voice_error: Option<String>,
    /// Runtime-only fallback flags; keep the user's selected IDs persisted.
    pub(crate) voice_input_fallback: bool,
    pub(crate) voice_output_fallback: bool,
    /// The myTeamSpeak account side, when it could be started.
    ///
    /// Not part of the connection: signing in works before a server is chosen
    /// and survives a disconnect.
    pub(crate) account: Option<crate::account::Account>,
    /// Whether the account was signed in at the last poll.
    ///
    /// A sign-in replaces this client's own picture: the cache is the
    /// account's, and a different account must not keep the previous one.
    pub(crate) account_seen_signed_in: bool,
    /// The sign-in form.
    pub(crate) account_email: Entity<gpui_kit::component::input::InputState>,
    pub(crate) account_password: Entity<gpui_kit::component::input::InputState>,
    /// The second-factor answer, shown only after the service asks for it.
    pub(crate) account_otp: Entity<gpui_kit::component::input::InputState>,
    pub(crate) account_recovery: Entity<gpui_kit::component::input::InputState>,
    /// Which second-factor form the row shows.
    pub(crate) account_use_recovery_key: bool,
    /// Whether the password is masked, so its eye can say what it will switch
    /// to.
    pub(crate) account_password_masked: bool,
    /// The bubble whose menu is open, for its selected look.
    ///
    /// One bubble at a time: each bubble has its own menu, and the selection
    /// of a text run inside it is the window's, not the shell's.
    pub(crate) chat_selected: Option<u64>,
}

/// One of this client's own states, shown at the foot of the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelfControl {
    /// The microphone.
    Mic,
    /// The speaker.
    Speaker,
    /// Away from the keyboard.
    Away,
}

/// The part of the status dot the demo carousel drives.
///
/// Only the ball: whether the client is talking and whether it is a channel
/// commander. The microphone, the speaker and away stay with the snapshot, so
/// the controls keep working and their icons are shown by pressing them.
pub(crate) struct DemoStatus {
    pub(crate) talking: bool,
    pub(crate) commander: bool,
}

/// A prompt for a channel password or a server privilege key.
pub(crate) struct ChannelPrompt {
    /// The channel to enter, or no channel when redeeming a privilege key.
    pub(crate) channel_id: Option<i64>,
    /// The channel's name, shown so the prompt says what it is for.
    pub(crate) channel_name: String,
    /// The password field.
    pub(crate) password: Entity<InputState>,
}

/// The channel and operation targeted by the name form.
pub(crate) struct ChannelNamePrompt {
    pub(crate) action: crate::NameChannel,
    pub(crate) name: Entity<InputState>,
}

impl Desktop {
    pub(crate) fn recompute_status(&mut self, window: &Window) {
        let text = self.status_text();
        let center = self
            .traffic_light_rect
            .map(|rect| rect.top + rect.height / 2.)
            .unwrap_or(HEADER_HEIGHT / 2.);
        let layout = typography::center_on(window, &text, 14., center);
        self.status_top = layout.top;
        self.status_baseline = layout.baseline;
        self.status_metrics = layout.metrics;
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.status_text();
        if status != self.status_cache {
            self.status_cache = status.clone();
            self.recompute_status(window);
        }
        let viewport_width: f32 = window.viewport_size().width.into();
        // How wide the channel tree is. The group owns the widths, but the
        // header's drag regions have to stop at the divider.
        let tree_width: f32 = self
            .columns
            .read(cx)
            .sizes()
            .first()
            .copied()
            .unwrap_or(px(SIDEBAR_DEFAULT))
            .into();
        let header_bg = if self.show_drag_region {
            rgba(0xE0634B40)
        } else {
            rgba(0x00000000)
        };
        let traffic_light_rect = self
            .traffic_light_rect
            .filter(|_| self.show_alignment_debug);
        let status_ink = if self.show_alignment_debug {
            self.status_metrics.map(|metrics| DebugRect {
                left: 96.,
                top: self.status_top + metrics.ink_top_from_line_top(self.status_baseline),
                width: metrics.width,
                height: metrics.ink_height,
            })
        } else {
            None
        };
        let centre_line = traffic_light_rect.map(|rect| rect.top + rect.height / 2.);
        let traffic_center = self
            .traffic_light_rect
            .map_or(HEADER_HEIGHT / 2., |rect| rect.top + rect.height / 2.);
        let has_server_tabs =
            self.active_server_tab_id().is_some() || !self.inactive_tabs.is_empty();
        let right_pane = if self.show_settings {
            self.render_settings(cx)
                .when(has_server_tabs, |pane| pane.pt(px(HEADER_HEIGHT)))
                .into_any_element()
        } else {
            self.render_right_column(window, cx).into_any_element()
        };
        let entity = cx.entity();

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(BG))
            .track_focus(&self.focus_handle)
            .when(self.connect_dialog_open, |root| {
                // A macOS menu action can still be routed to the main window
                // while its sheet has keyboard focus.
                root.capture_action(|_: &crate::CloseWindow, _, cx| cx.stop_propagation())
            })
            .when(!self.connect_dialog_open, |root| {
                root.key_context("Desktop")
                    .capture_key_down(cx.listener(|this, event, window, cx| {
                        if !window.default_prevented() {
                            this.shortcut_down(event, window, cx);
                        }
                    }))
                    .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, cx| {
                        this.shortcut_up(&event.keystroke, cx)
                    }))
                    .on_modifiers_changed(cx.listener(
                        |this, event: &gpui::ModifiersChangedEvent, _, cx| {
                            this.shortcut_modifiers_changed(event.modifiers, cx);
                        },
                    ))
                    .on_action(cx.listener(|_this, _: &crate::CopySelection, window, cx| {
                        let copied = gpui_kit::base::TextSelection::selected_text(window, cx);
                        let text = copied.trim();
                        if text.is_empty() {
                            cx.propagate();
                            return;
                        }
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_string()));
                    }))
                    .on_action(
                        cx.listener(|this, action: &crate::CopyChatMessage, window, cx| {
                            // The system menu runs an action, not a closure, so the
                            // message is found again by the key the menu carried.
                            let bubble = this
                                .connection
                                .as_ref()
                                .and_then(|connection| {
                                    connection
                                        .chat
                                        .iter()
                                        .find(|message| {
                                            crate::chat_pane::message_key(message) == action.key
                                        })
                                        .map(|message| message.text.clone())
                                })
                                .unwrap_or_default();
                            let selected = gpui_kit::base::TextSelection::selected_text(window, cx);
                            let text = if selected.trim().is_empty() {
                                bubble
                            } else {
                                selected
                            };
                            if !text.trim().is_empty() {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                            }
                            cx.notify();
                        }),
                    )
                    .on_action(cx.listener(|this, _: &crate::OpenSettings, _, cx| {
                        this.show_settings = true;
                        cx.notify();
                    }))
                    .on_action(cx.listener(
                        |this, action: &crate::settings::SelectAudioDevice, _, cx| {
                            this.select_audio_device(action, cx);
                        },
                    ))
                    .on_action(cx.listener(
                        |this, action: &crate::settings::SelectNotificationLanguage, _, cx| {
                            this.select_notification_language(action, cx);
                        },
                    ))
                    .on_action(cx.listener(|this, _: &crate::UsePrivilegeKey, window, cx| {
                        this.open_privilege_key(window, cx);
                    }))
                    .on_action(
                        cx.listener(|this, action: &crate::NameChannel, window, cx| {
                            this.open_channel_name(action.clone(), window, cx);
                        }),
                    )
                    .on_action(cx.listener(Self::manage))
                    .on_action(cx.listener(Self::open_channel_files))
                    .on_action(cx.listener(|this, _: &crate::Connect, window, cx| {
                        this.open_connect(window, cx);
                    }))
                    .on_action(
                        cx.listener(|this, action: &crate::DisconnectServer, window, cx| {
                            this.disconnect_server_tab(action.id, window, cx);
                        }),
                    )
                    // Paint the selection and expose its clipboard action.
                    .child(gpui_kit::base::TextSelectionLayer)
            })
            .on_action(cx.listener(|this, _: &crate::Quit, _window, cx| {
                // Quitting is leaving too. The goodbye has to go out before
                // the process ends, so it happens here and not in the
                // application-wide handler, which knows nothing about this
                // window's connection.
                this.close_everything();
                cx.stop_propagation();
                cx.quit();
            }))
            .child(
                // The two columns, with the divider between them.
                //
                // The group owns the widths: the tree keeps the width the user
                // gave it, the column takes what is left, and a divider the
                // user drags moves them both. The tree is fixed, so it keeps
                // its width when the window changes size.
                div().flex_1().min_h_0().w_full().child(
                    h_resizable("columns")
                        .with_state(&self.columns)
                        .with_handle_appearance(divider::divider_appearance())
                        .child(
                            resizable_panel()
                                .size(px(SIDEBAR_DEFAULT))
                                .size_range(px(SIDEBAR_MIN)..px(SIDEBAR_MAX))
                                .fixed()
                                .child(self.render_channels(cx)),
                        )
                        .child(resizable_panel().child(right_pane)),
                ),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _cx| {
                        window.on_mouse_event({
                            let entity = entity.clone();
                            move |event: &MouseMoveEvent, _, window, cx| {
                                // A press on the title bar becomes a window
                                // move once the pointer has travelled. Asking
                                // for the move on the press alone starts a drag
                                // session that never begins, which AppKit
                                // complains about.
                                let moved = entity.update(cx, |this, _| {
                                    window_move::move_window_on_drag(
                                        &mut this.window_move,
                                        event,
                                        window,
                                    )
                                });
                                if moved {
                                    cx.stop_propagation();
                                }
                            }
                        });
                        window.on_mouse_event({
                            let entity = entity.clone();
                            move |_: &MouseUpEvent, _, _, cx| {
                                entity.update(cx, |this, _| {
                                    this.window_move.release();
                                });
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .when(has_server_tabs, |root| {
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(HEADER_HEIGHT))
                        .bg(rgb(BG))
                        .border_b_1()
                        .border_color(rgb(HAIRLINE)),
                )
            })
            .child(
                // Invisible drag region at the top; only the env-gated tint
                // gives it a color. The divider between the columns has its
                // own handle, so the regions stop short of it.
                div()
                    .id("header-left")
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px((tree_width - DIVIDER_HIT).max(0.)))
                    .h(px(HEADER_HEIGHT))
                    .bg(header_bg)
                    .when(!has_server_tabs, |header| {
                        header.child(
                            div()
                                .absolute()
                                .left(px(96.))
                                .right(px(8.))
                                .top(px(traffic_center - 14.))
                                .h(px(28.))
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .self_start()
                                        .relative()
                                        .top(px(self.status_top - (traffic_center - 14.)))
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .text_color(rgb(MUTED))
                                        .child(status),
                                )
                                .child(self.render_add_server_tab(cx)),
                        )
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            if this.window_move.press(event) {
                                // A double click in the title bar zooms the
                                // window, the way the platform's own title
                                // bar does.
                                window.zoom_window();
                                cx.stop_propagation();
                            }
                        }),
                    ),
            )
            .child(
                div()
                    .id("header-right")
                    .absolute()
                    .top_0()
                    .left(px(tree_width + DIVIDER_HIT))
                    .w(px((viewport_width - tree_width - DIVIDER_HIT).max(0.)))
                    .h(px(HEADER_HEIGHT))
                    .bg(header_bg)
                    .when(!self.show_settings, |this| {
                        this.child(
                            div()
                                .id("open-settings")
                                .debug_selector(|| "open-settings".to_string())
                                .absolute()
                                .right(px(12.))
                                .top(px((HEADER_HEIGHT - 28.) / 2.))
                                .w(px(28.))
                                .h(px(28.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|this| this.bg(rgb(HOVER)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        // The press belongs to the button, not
                                        // to the title bar's drag region.
                                        cx.stop_propagation();
                                        this.show_settings = true;
                                        cx.notify();
                                    }),
                                )
                                .child(
                                    Icon::new(IconName::Settings)
                                        .with_size(px(16.))
                                        .text_color(rgb(MUTED)),
                                ),
                        )
                    })
                    // The page's close button lives in the same layer as the
                    // gear: a child of the title bar's press region, so it is
                    // dispatched before that region and a double click on it
                    // never reaches the region's zoom.
                    .when(self.show_settings, |this| {
                        this.child(
                            div()
                                .id("settings-done")
                                .debug_selector(|| "settings-done".to_string())
                                .absolute()
                                .right(px(12.))
                                .top(px((HEADER_HEIGHT - 28.) / 2.))
                                .w(px(28.))
                                .h(px(28.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|this| this.bg(rgb(HOVER)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.show_settings = false;
                                        this.shortcut_editor.recording = None;
                                        this.shortcut_editor.error = None;
                                        this.microphone_test.clear();
                                        if let Some(audio) = &this.audio {
                                            audio.set_input_monitoring(false);
                                        }
                                        this.apply_audio_state();
                                        this.language_dropdown_open = false;
                                        cx.notify();
                                    }),
                                )
                                .child(
                                    Icon::new(IconName::X)
                                        .with_size(px(16.))
                                        .text_color(rgb(MUTED)),
                                ),
                        )
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            if this.window_move.press(event) {
                                // A double click in the title bar zooms the
                                // window, the way the platform's own title
                                // bar does.
                                window.zoom_window();
                                cx.stop_propagation();
                            }
                        }),
                    ),
            )
            .children(traffic_light_rect.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0xFFC000CC))
            }))
            .children(status_ink.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0x66CCFFCC))
            }))
            .children(centre_line.map(|y| {
                div()
                    .absolute()
                    .left_0()
                    .top(px(y))
                    .w_full()
                    .h(px(1.))
                    .bg(rgba(0xFF4444CC))
            }))
            .when(has_server_tabs, |root| {
                root.child(self.render_server_tabs(cx))
            })
            .children(self.render_password_prompt(cx))
            .children(self.render_channel_name_prompt(cx))
            .children(self.render_management(cx))
            .children(self.render_channel_files(cx))
    }
}

pub fn open_window(cx: &mut App) {
    let bounds = Bounds::centered(None, gpui::size(px(1000.), px(700.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // A window with no floor can be dragged to a size where nothing is
            // legible. `setContentMinSize` is the AppKit convention for this,
            // and the floor is the width at which the channel tree still shows
            // a name and the log still shows a timestamp.
            window_min_size: Some(size(px(WINDOW_MIN_WIDTH), px(WINDOW_MIN_HEIGHT))),
            // The header draws and drags the title area itself. On macOS this
            // also stops AppKit from delaying titlebar clicks while
            // disambiguating double-clicks.
            is_movable: true,
            app_owns_titlebar_drag: true,
            titlebar: Some(TitlebarOptions {
                title: Some("LiteSpeak".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px(20.))),
            }),
            ..Default::default()
        },
        |window, cx| {
            // Done before the first frame so the layer never shows a scaled
            // frame during a live resize.
            window::pin_layer_contents(window);
            let show_drag_region = show_drag_region();
            let show_alignment_debug = show_alignment_debug();
            let language = cx.global::<LanguagePreference>().0;
            let status_text = i18n::not_connected(language);
            let status_layout = typography::center_on(window, status_text, 14., HEADER_HEIGHT / 2.);
            let status_baseline = status_layout.baseline;
            let status_metrics = status_layout.metrics;
            let status_top = status_layout.top;
            let desktop = cx.new(|cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window, cx);
                let account_email =
                    cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx));
                let account_password =
                    cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx));
                account_password.update(cx, |state, cx| state.set_masked(true, window, cx));
                let account_otp =
                    cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx));
                let account_recovery =
                    cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx));
                account_email.update(cx, |state, cx| {
                    state.set_placeholder("name@example.com", window, cx)
                });
                account_password.update(cx, |state, cx| {
                    state.set_placeholder(i18n::account_required(language), window, cx)
                });
                account_otp.update(cx, |state, cx| {
                    state.set_placeholder(i18n::account_otp_placeholder(language), window, cx)
                });
                account_recovery.update(cx, |state, cx| {
                    state.set_placeholder(i18n::account_recovery_placeholder(language), window, cx)
                });
                // The two second-factor answers are shaped as they are typed:
                // the code is six digits, and the recovery key is upper-case
                // groups of four.
                for (input, digits_only) in [
                    (account_otp.clone(), true),
                    (account_recovery.clone(), false),
                ] {
                    cx.subscribe_in(
                        &input,
                        window,
                        move |_this: &mut Desktop,
                              entity: &Entity<gpui_kit::component::input::InputState>,
                              event: &gpui_kit::component::input::InputEvent,
                              window: &mut Window,
                              cx: &mut Context<Desktop>| {
                            if !matches!(event, gpui_kit::component::input::InputEvent::Change) {
                                return;
                            }
                            let value = entity.read(cx).value().to_string();
                            let clean: String = if digits_only {
                                value
                                    .chars()
                                    .filter(|c| c.is_ascii_digit())
                                    .take(6)
                                    .collect()
                            } else {
                                value
                                    .chars()
                                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                                    .flat_map(char::to_uppercase)
                                    .take(19)
                                    .collect()
                            };
                            if clean != value {
                                entity.update(cx, |state, cx| state.set_value(clean, window, cx));
                            }
                            // The sign-in button dims while an answer is empty.
                            cx.notify();
                        },
                    )
                    .detach();
                }
                let connection = demo::enabled().then(demo::connection);
                let blank_server_tab = connection
                    .is_none()
                    .then(crate::server_tabs::next_server_tab_id);
                let mut desktop = Desktop {
                    focus_handle,
                    columns: cx.new(|_| ResizableState::default()),
                    window_move: WindowMoveState::default(),
                    show_drag_region,
                    show_alignment_debug,
                    language,
                    status_top,
                    status_baseline,
                    status_metrics,
                    traffic_light_rect: None,
                    show_settings: false,
                    language_dropdown_open: false,
                    status_cache: i18n::not_connected(language).to_string(),
                    connection,
                    inactive_tabs: Vec::new(),
                    blank_server_tab,
                    server_tab_scroll: gpui::ScrollHandle::new(),
                    connection_menu_error: None,
                    poll_task: None,
                    connect_dialog_open: false,
                    seen_log_revision: 0,
                    folded_channels: HashSet::new(),
                    fold_animations: std::collections::HashMap::new(),
                    password_prompt: None,
                    management_prompt: None,
                    channel_name_prompt: None,
                    chat_scope: crate::chat::ChatScope::Server,
                    chat_peer: 0,
                    chat_peer_uid: String::new(),
                    private_chats: Vec::new(),
                    chat_drafts: HashMap::new(),
                    chat_input: cx
                        .new(|cx| gpui_kit::component::input::InputState::new(window, cx)),
                    chat_scroll: ScrollHandle::new(),
                    seen_chat_sequence: None,
                    demo_status: None,
                    audio: None,
                    voice_preferences: crate::voice::Preferences::load(),
                    volume_gate_slider: None,
                    push_to_talk_active: false,
                    shortcut_editor: Default::default(),
                    microphone_test: Default::default(),
                    voice_error: None,
                    voice_input_fallback: false,
                    voice_output_fallback: false,
                    account: crate::account::Account::start(Some(
                        litespeak_client::account::credentials::default_credential_file(),
                    )),
                    account_seen_signed_in: false,
                    account_email,
                    account_password,
                    account_otp,
                    account_recovery,
                    account_use_recovery_key: false,
                    account_password_masked: true,
                    chat_selected: None,
                };
                cx.subscribe_in(&desktop.chat_input, window, Desktop::on_chat_input)
                    .detach();
                desktop.start_poll(window.window_handle(), cx);
                #[cfg(target_os = "macos")]
                desktop.start_background_talk(cx);
                cx.observe_global_in::<LanguagePreference>(
                    window,
                    |this: &mut Desktop, window, cx| {
                        this.language = cx.global::<LanguagePreference>().0;
                        this.language_dropdown_open = false;
                        let language = this.language;
                        // The hints are set once when the inputs are built, so
                        // a new language has to set them again.
                        this.account_password.update(cx, |state, cx| {
                            state.set_placeholder(i18n::account_required(language), window, cx)
                        });
                        this.account_otp.update(cx, |state, cx| {
                            state.set_placeholder(
                                i18n::account_otp_placeholder(language),
                                window,
                                cx,
                            )
                        });
                        this.account_recovery.update(cx, |state, cx| {
                            state.set_placeholder(
                                i18n::account_recovery_placeholder(language),
                                window,
                                cx,
                            )
                        });
                        this.set_chat_placeholder(window, cx);
                        let connections = cx.global::<Connections>().0.clone();
                        let bookmarks = cx.global::<crate::BookmarkMenu>().0.clone();
                        install_app_menus(cx, this.language, &connections, &bookmarks);
                        this.recompute_status(window);
                        cx.notify();
                    },
                )
                .detach();
                desktop
            });
            let shortcut_window = window.window_handle().window_id();
            let shortcut_desktop = desktop.downgrade();
            let interceptor = cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle().window_id() != shortcut_window {
                    return;
                }
                if shortcut_desktop
                    .update(cx, |this, cx| this.record_shortcut(&event.keystroke, cx))
                    .unwrap_or(false)
                {
                    cx.stop_propagation();
                    window.prevent_default();
                }
            });
            desktop.update(cx, |this, _| {
                this.shortcut_editor.interceptor = Some(interceptor)
            });
            let focus_handle = desktop.read(cx).focus_handle.clone();
            let desktop_on_blur = desktop.downgrade();
            window
                .on_focus_out(&focus_handle, cx, move |_, _, cx| {
                    if let Some(desktop) = desktop_on_blur.upgrade() {
                        desktop.update(cx, |this, cx| {
                            if !this.background_talk_available() {
                                this.stop_shortcut_talk(cx);
                            }
                        });
                    }
                })
                .detach();
            desktop.update(cx, |_, cx| {
                cx.observe_window_activation(window, |this, window, cx| {
                    if !window.is_window_active() {
                        this.shortcut_editor.recording = None;
                        if !this.background_talk_available() {
                            this.stop_shortcut_talk(cx);
                        }
                        this.microphone_test.stop();
                        if let Some(audio) = &this.audio {
                            audio.set_input_monitoring(false);
                        }
                        this.apply_audio_state();
                        cx.notify();
                    }
                })
                .detach();
            });
            if demo::enabled() {
                demo::start_carousel(desktop.clone(), cx);
            }
            let update = desktop.clone();
            window.on_next_frame({
                let update = update.clone();
                move |window, cx| {
                    // The composer's hint belongs to the scope on screen, so
                    // the first hint is
                    // set here rather than waiting for a scope to be clicked.
                    update.update(cx, |this, cx| this.set_chat_placeholder(window, cx));
                }
            });
            window.on_next_frame(move |window, cx| {
                if let Some(rect) = window::traffic_light_rect(window)
                    && rect.top > 4.
                    && rect.top < 100.
                {
                    update.update(cx, |this, cx| {
                        this.traffic_light_rect = Some(rect);
                        this.recompute_status(window);
                        cx.notify();
                    });
                }
            });
            cx.set_global(crate::connect::BookmarksWindow::new(
                window.window_handle(),
                desktop.downgrade(),
            ));
            cx.new(|_cx| WindowRoot::new(desktop))
        },
    )
    .detach();
}
