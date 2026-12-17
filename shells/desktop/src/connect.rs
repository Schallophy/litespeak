//! The connect form window and the live session poll.

use std::time::Duration;

use gpui::{
    App, Context, Entity, KeyDownEvent, MouseButton, MouseDownEvent, Render, WeakEntity, Window,
    WindowBounds, WindowOptions, div, point, prelude::*, px, rgb, rgba, size,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use litespeak_client::SessionConfig;

use crate::Connections;
use crate::LanguagePreference;
use crate::app::Desktop;
use crate::app_menus;
use crate::i18n::{self, Language};
use crate::session::Connection;
use crate::theme::*;
use crate::window_root::WindowRoot;

const FORM_TOP_PAD: f32 = 8.;
const FORM_ROW_GAP: f32 = 12.;
const FOOTER_HEIGHT: f32 = 36.;
// Three fields and a footer that also fits the storage error and fallback link.
// An AppKit sheet starts animating as soon as it opens, so use its final size.
const CONNECT_WINDOW_HEIGHT: f32 = HEADER_HEIGHT
    + FORM_TOP_PAD
    + SETTINGS_PAD
    + 3. * CONTROL_HEIGHT
    + FOOTER_HEIGHT
    + 3. * FORM_ROW_GAP;

pub(crate) struct ConnectWindow {
    parent: gpui::AnyWindowHandle,
    desktop: WeakEntity<Desktop>,
    password_address: Option<String>,
    storage_failed: bool,
    language: Language,
    title_baseline: f32,
    title_metrics: Option<crate::typography::Metrics>,
    close_rect: Option<crate::window::DebugRect>,
    debug_alignment: bool,
    address: Entity<InputState>,
    nickname: Entity<InputState>,
    password: Entity<InputState>,
    error: Option<String>,
}

impl ConnectWindow {
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        parent: gpui::AnyWindowHandle,
        desktop: WeakEntity<Desktop>,
        language: Language,
    ) -> Self {
        let debug_alignment = crate::debug::show_alignment_debug();
        let (saved, error) = match crate::persist::load() {
            Ok(saved) => (saved, None),
            Err(_) => (
                Default::default(),
                Some(i18n::storage_error(language).to_owned()),
            ),
        };
        let address = cx.new(|cx| InputState::new(window, cx));
        let nickname = cx.new(|cx| InputState::new(window, cx));
        let password = cx.new(|cx| InputState::new(window, cx));
        password.update(cx, |state, cx| state.set_masked(true, window, cx));
        if !saved.address.is_empty() {
            address.update(cx, |state, cx| {
                state.set_value(saved.address.clone(), window, cx);
            });
        }
        if !saved.nickname.is_empty() {
            nickname.update(cx, |state, cx| {
                state.set_value(saved.nickname.clone(), window, cx);
            });
        }
        if !saved.password.is_empty() {
            password.update(cx, |state, cx| {
                state.set_value(saved.password.clone(), window, cx);
            });
        }
        address.update(cx, |state, cx| state.focus(window, cx));
        cx.subscribe_in(&address, window, Self::on_input_event)
            .detach();
        cx.subscribe_in(&nickname, window, Self::on_input_event)
            .detach();
        cx.subscribe_in(&password, window, Self::on_input_event)
            .detach();
        cx.on_release(|this, cx| {
            let _ = this.desktop.update(cx, |desktop, cx| {
                desktop.connect_dialog_open = false;
                cx.notify();
            });
        })
        .detach();

        let mut this = Self {
            title_baseline: 0.,
            title_metrics: None,
            close_rect: None,
            debug_alignment,
            parent,
            desktop,
            password_address: (!saved.password.is_empty()).then(|| saved.address.trim().to_owned()),
            storage_failed: error.is_some(),
            language,
            address,
            nickname,
            password,
            error,
        };
        this.refresh_text_metrics(window);

        // The traffic-light position is applied after the window exists. Poll
        // it for a few frames, update only when the frame actually changes,
        // then keep the settled rect.
        let entity = cx.entity();
        check_close_position(window, entity, 6);
        this
    }

    fn refresh_text_metrics(&mut self, window: &Window) {
        let layout = crate::typography::center_on(
            window,
            i18n::connections_menu(self.language),
            14.,
            HEADER_HEIGHT / 2.,
        );
        self.title_baseline = layout.baseline;
        self.title_metrics = layout.metrics;
    }

    fn sync_close_rect(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let current = crate::window::close_button_rect(window);
        if self.close_rect == current {
            return false;
        }
        self.close_rect = current;
        cx.notify();
        true
    }

    fn on_input_event(
        &mut self,
        source: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::Change) {
            if source == &self.address
                && self.password_address.as_deref() != Some(self.address.read(cx).value().trim())
            {
                self.password_address = None;
                self.password
                    .update(cx, |state, cx| state.set_value("", window, cx));
            } else if source == &self.password {
                self.password_address = Some(self.address.read(cx).value().trim().to_string());
            }
        }
        if matches!(event, InputEvent::PressEnter { .. }) {
            self.submit(window, cx);
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.connect(false, window, cx);
    }

    fn connect(&mut self, temporary: bool, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.address.read(cx).value().trim().to_string();
        if address.is_empty() {
            self.error = Some(i18n::address_required(self.language).to_string());
            cx.notify();
            return;
        }

        let nickname = self.nickname.read(cx).value().to_string();
        let nickname = if nickname.trim().is_empty() {
            "LiteSpeak".to_string()
        } else {
            nickname
        };
        let password = match self.password_address.as_deref() {
            Some(owner) if owner == address => self.password.read(cx).value().to_string(),
            _ => String::new(),
        };
        let identity = if temporary {
            String::new()
        } else {
            let saved = crate::persist::SavedConnection {
                address: address.clone(),
                nickname: nickname.clone(),
                password: password.clone(),
            };
            let Ok(identity) = crate::persist::prepare(&saved, self.storage_failed) else {
                self.storage_failed = true;
                self.error = Some(i18n::storage_error(self.language).to_owned());
                cx.notify();
                return;
            };
            self.storage_failed = false;
            identity
        };
        let config = SessionConfig {
            identity,
            address,
            nickname,
            server_password: (!password.is_empty()).then_some(password),
            ..SessionConfig::default()
        };

        let result = self.parent.update(cx, |_, parent, cx| {
            self.desktop.update(cx, |desktop, cx| {
                desktop.start_connection(config, parent, cx)
            })
        });
        match result {
            Ok(Ok(Ok(()))) => window.remove_window(),
            Ok(Ok(Err(error))) => {
                self.error = Some(error);
                cx.notify();
            }
            Ok(Err(error)) | Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }
}

impl Render for ConnectWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language;
        let close_center = self
            .close_rect
            .map(|rect| rect.top + rect.height / 2.)
            .unwrap_or(HEADER_HEIGHT / 2.);
        let title_top = self
            .title_metrics
            .map(|metrics| metrics.top_for_center(close_center, self.title_baseline))
            .unwrap_or(close_center - 10.);
        let close = self.close_rect.filter(|_| self.debug_alignment);
        let title_ink = if self.debug_alignment {
            let width: f32 = window.viewport_size().width.into();
            self.title_metrics.map(|metrics| crate::window::DebugRect {
                left: (width - metrics.width) / 2.,
                top: title_top + metrics.ink_top_from_line_top(self.title_baseline),
                width: metrics.width,
                height: metrics.ink_height,
            })
        } else {
            None
        };
        let centre_y = close.map(|rect| rect.top + rect.height / 2.);

        let error = self.error.as_deref().unwrap_or("");
        let window_height: f32 = window.viewport_size().height.into();
        let window_width: f32 = window.viewport_size().width.into();
        let row_top =
            window_height - SETTINGS_PAD - FOOTER_HEIGHT + (FOOTER_HEIGHT - CONTROL_HEIGHT) / 2.;
        let row_center = row_top + CONTROL_HEIGHT / 2.;
        let error_ink = if self.debug_alignment && !error.is_empty() {
            let error_center = row_center - if self.storage_failed { 8. } else { 0. };
            let layout = crate::typography::center_on(window, error, 14., error_center);
            layout.metrics.map(|metrics| crate::window::DebugRect {
                left: SETTINGS_PAD,
                top: layout.top + metrics.ink_top_from_line_top(layout.baseline),
                width: metrics.width,
                height: metrics.ink_height,
            })
        } else {
            None
        };
        let button_rect = self.debug_alignment.then_some(crate::window::DebugRect {
            left: window_width - SETTINGS_PAD - 120.,
            top: row_top,
            width: 120.,
            height: CONTROL_HEIGHT,
        });
        let row_line = self.debug_alignment.then_some(row_center);

        div()
            .relative()
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key != "tab" {
                    return;
                }
                if event.keystroke.modifiers.shift {
                    window.focus_prev(cx);
                } else if !event.keystroke.modifiers.modified() {
                    window.focus_next(cx);
                } else {
                    return;
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    .h(px(HEADER_HEIGHT))
                    .flex_none()
                    .w_full()
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(title_top))
                            .text_center()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(i18n::connections_menu(language)),
                    ),
            )
            .child(
                div()
                    .relative()
                    .px(px(SETTINGS_PAD))
                    .pt(px(FORM_TOP_PAD))
                    .pb(px(SETTINGS_PAD))
                    .flex()
                    .flex_1()
                    .flex_col()
                    .gap(px(FORM_ROW_GAP))
                    .child(field(i18n::address_label(language), &self.address))
                    .child(field(i18n::nickname_label(language), &self.nickname))
                    .child(field(i18n::password_label(language), &self.password))
                    .child(
                        div()
                            .h(px(FOOTER_HEIGHT))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .text_sm()
                                    .line_height(px(16.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(rgba(0xE06C6CFF))
                                            .child(error.to_owned()),
                                    )
                                    .when(self.storage_failed, |footer| {
                                        footer.child(
                                            div()
                                                .id("temporary-connect")
                                                .text_color(rgb(TEXT))
                                                .cursor_pointer()
                                                .underline()
                                                .child(i18n::temporary_connect(language))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.connect(true, window, cx)
                                                })),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("connect-cancel")
                                    .px_3()
                                    .h(px(CONTROL_HEIGHT))
                                    .flex()
                                    .items_center()
                                    .rounded_md()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .cursor_pointer()
                                    .hover(|this| this.bg(rgb(HOVER)))
                                    .on_click(|_, window, _| window.remove_window())
                                    .child(i18n::cancel(language)),
                            )
                            .child(
                                div()
                                    .id("connect-submit")
                                    .w(px(120.))
                                    .h(px(CONTROL_HEIGHT))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_md()
                                    .bg(rgb(SELECTED))
                                    .border_1()
                                    .border_color(rgb(HAIRLINE))
                                    .cursor_pointer()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .hover(|this| this.bg(rgb(HOVER)))
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.submit(window, cx)),
                                    )
                                    .child(i18n::connect_button(language)),
                            ),
                    ),
            )
            .children(close.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0xFFC000CC))
            }))
            .children(title_ink.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0x66CCFFCC))
            }))
            .children(centre_y.map(|y| {
                div()
                    .absolute()
                    .left_0()
                    .top(px(y))
                    .w_full()
                    .h(px(1.))
                    .bg(rgba(0xFF4444CC))
            }))
            .children(error_ink.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0x66CCFFCC))
            }))
            .children(button_rect.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0xFFC000CC))
            }))
            .children(row_line.map(|y| {
                div()
                    .absolute()
                    .left_0()
                    .top(px(y))
                    .w_full()
                    .h(px(1.))
                    .bg(rgba(0x44FF88CC))
            }))
    }
}

impl Desktop {
    /// The prompt's field was used.
    fn on_password_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::PressEnter { .. }) {
            self.submit_channel_password(cx);
        }
    }

    pub(crate) fn can_send_chat(&self) -> bool {
        self.connection.as_ref().is_some_and(|c| {
            c.is_connected()
                && c.session.is_some()
                && !c.ended
                && c.outgoing.is_none()
                && (self.chat_scope != crate::chat::ChatScope::Private
                    || (!self.chat_peer_uid.is_empty()
                        && c.snapshot.users.iter().any(|user| {
                            user.id == self.chat_peer && user.uid == self.chat_peer_uid
                        })))
                && c.recipient(self.chat_scope, self.chat_peer).is_some()
        })
    }

    pub(crate) fn on_chat_input(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::PressEnter { shift: false, .. })
            && !input.read(cx).is_composing()
        {
            self.send_chat_message(window, cx);
        }
    }

    pub(crate) fn send_chat_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send_chat() || self.chat_input.read(cx).is_composing() {
            return;
        }
        let text = self.chat_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        let Some(recipient) = connection.recipient(self.chat_scope, self.chat_peer) else {
            return;
        };
        connection.send_chat(recipient, text);
        self.chat_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    pub(crate) fn select_private_chat(
        &mut self,
        peer: crate::chat::PeerKey,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_chat_draft(cx);
        let draft = self
            .chat_drafts
            .get(&(crate::chat::ChatScope::Private, peer.clone()))
            .cloned()
            .unwrap_or_default();
        self.chat_peer = peer.id;
        self.chat_peer_uid = peer.uid.clone();
        self.chat_scope = crate::chat::ChatScope::Private;
        self.right_tab = crate::app::RightTab::Chat;
        if let Some(conversation) = self.private_chats.iter_mut().find(|c| c.peer == peer) {
            conversation.unread = 0;
        } else {
            self.private_chats.push(crate::chat::PrivateConversation {
                peer,
                name,
                unread: 0,
                last_sequence: 0,
            });
        }
        self.chat_input
            .update(cx, |state, cx| state.set_value(draft, window, cx));
        self.set_chat_placeholder(window, cx);
        self.seen_chat_sequence = None;
        self.chat_scroll.scroll_to_bottom();
    }

    pub(crate) fn select_chat_scope(
        &mut self,
        scope: crate::chat::ChatScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_chat_draft(cx);
        self.chat_scope = scope;
        let peer = if scope == crate::chat::ChatScope::Private {
            crate::chat::PeerKey {
                id: self.chat_peer,
                uid: self.chat_peer_uid.clone(),
            }
        } else {
            crate::chat::PeerKey {
                id: 0,
                uid: String::new(),
            }
        };
        let draft = self
            .chat_drafts
            .get(&(scope, peer))
            .cloned()
            .unwrap_or_default();
        self.chat_input
            .update(cx, |state, cx| state.set_value(draft, window, cx));
        self.set_chat_placeholder(window, cx);
        self.seen_chat_sequence = None;
        self.chat_scroll.scroll_to_bottom();
    }

    fn save_chat_draft(&mut self, cx: &mut Context<Self>) {
        let peer = if self.chat_scope == crate::chat::ChatScope::Private {
            crate::chat::PeerKey {
                id: self.chat_peer,
                uid: self.chat_peer_uid.clone(),
            }
        } else {
            crate::chat::PeerKey {
                id: 0,
                uid: String::new(),
            }
        };
        let key = (self.chat_scope, peer);
        let text = self.chat_input.read(cx).value().to_string();
        if text.is_empty() {
            self.chat_drafts.remove(&key);
        } else {
            self.chat_drafts.insert(key, text);
        }
    }

    /// Folds a channel's member list away, or unfolds it.
    ///
    /// Everything starts expanded. Folding one channel says nothing about
    /// the others, so the folded set is the state: a channel that is not in
    /// it shows its members.
    pub(crate) fn toggle_channel_folded(&mut self, channel_id: i64) {
        if !self.folded_channels.remove(&channel_id) {
            self.folded_channels.insert(channel_id);
        }
        // The animation is keyed by this count: every click starts a fresh
        // one from the state the last one settled on.
        let toggles = self.fold_animations.entry(channel_id).or_insert(0);
        *toggles = toggles.wrapping_add(1);
    }

    /// A click on a channel name.
    ///
    /// A single click selects nothing and does nothing: only a double click
    /// asks to move into the channel. The count comes from the platform, which
    /// counts the clicks itself.
    pub(crate) fn on_channel_name_click(
        &mut self,
        event: &MouseDownEvent,
        channel_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !asks_for_channel(event) {
            return;
        }
        cx.stop_propagation();
        self.request_channel(channel_id, window, cx);
    }

    /// Asks the server to move this client into a channel.
    ///
    /// A channel with a password cannot be entered without one, so the move
    /// waits for the password: the prompt is a layer over the window, and the
    /// move goes out once the password is given.
    pub(crate) fn request_channel(
        &mut self,
        channel_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = &self.connection else {
            return;
        };
        let Some(channel) = connection
            .snapshot
            .channels
            .iter()
            .find(|channel| channel.id == channel_id)
        else {
            return;
        };

        if !channel.has_password {
            self.join_channel(channel_id, None);
            return;
        }

        let password = cx.new(|cx| InputState::new(window, cx));
        password.update(cx, |state, cx| state.set_masked(true, window, cx));
        // Enter in the field is the same gesture as the button.
        cx.subscribe_in(&password, window, Self::on_password_event)
            .detach();
        self.password_prompt = Some(crate::app::ChannelPrompt {
            channel_id: Some(channel_id),
            channel_name: channel.name.clone(),
            password: password.clone(),
        });
        // The prompt is a question, so the field that answers it has the
        // keyboard: the user should be able to type straight away.
        password.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn open_privilege_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .connection
            .as_ref()
            .is_some_and(|c| c.is_connected() && !c.ended)
        {
            return;
        }
        let password = cx.new(|cx| InputState::new(window, cx));
        password.update(cx, |state, cx| state.set_masked(true, window, cx));
        cx.subscribe_in(&password, window, Self::on_password_event)
            .detach();
        self.password_prompt = Some(crate::app::ChannelPrompt {
            channel_id: None,
            channel_name: String::new(),
            password: password.clone(),
        });
        password.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Sends the move into a channel.
    pub(crate) fn join_channel(&mut self, channel_id: i64, password: Option<String>) {
        let Some(connection) = &self.connection else {
            return;
        };
        let error = connection.exec(
            "join_channel",
            &join_channel_args(channel_id, password.as_deref()),
        );
        if !error.is_empty() {
            self.connection
                .as_mut()
                .expect("the connection is there")
                .push_error(&error);
        }
    }

    pub(crate) fn open_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connect_dialog_open {
            return;
        }
        self.connect_dialog_open = true;
        self.push_to_talk_active = false;
        self.apply_audio_state();
        cx.notify();
        let parent = window.window_handle();
        let desktop = cx.entity().downgrade();
        let language = self.language;
        let options = WindowOptions {
            kind: gpui::WindowKind::Dialog,
            window_bounds: Some(WindowBounds::centered(
                None,
                size(px(520.), px(CONNECT_WINDOW_HEIGHT)),
                cx,
            )),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(i18n::connections_menu(language).into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px(20.))),
            }),
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        let desktop_for_handle = desktop.clone();
        let window_task = cx.open_window(options, move |window, cx| {
            crate::window::pin_layer_contents(window);
            crate::window::hide_minimize_and_zoom(window);
            let content =
                cx.new(|cx| ConnectWindow::new(window, cx, parent, desktop.clone(), language));
            cx.new(|_cx| WindowRoot::new(content))
        });
        cx.spawn(async move |_this, cx| {
            if window_task.await.is_err() {
                let _ = desktop_for_handle.update(cx, |this, cx| {
                    this.connect_dialog_open = false;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn start_connection(
        &mut self,
        config: SessionConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let address = config.address.clone();
        // A signed-in account is announced on the join, which is what tells
        // other clients this one has a myTeamSpeak identity at all.
        let account = self.account.as_ref().filter(|account| account.logged_in());
        let connection =
            Connection::connect(1, config, address, account.map(|account| account.session()))?;
        self.reset_session(window, cx);
        self.channel_name_prompt = None;
        self.connection = Some(connection);
        self.voice_input_fallback = false;
        self.voice_output_fallback = false;
        self.start_audio();
        self.sync_connections(cx);

        cx.notify();
        Ok(())
    }

    /// Opens the microphone and the speaker for the connection that just
    /// opened.
    ///
    /// A device that will not open is logged and the rest of the shell carries
    /// on: a client without a microphone is a listener, which is still a
    /// perfectly good way to be on a server.
    pub(crate) fn start_audio(&mut self) {
        if let Some(audio) = self.audio.take() {
            audio.set_microphone_open(false);
        }
        let Some(session) = self
            .connection
            .as_ref()
            .filter(|c| !c.ended)
            .and_then(|c| c.session.as_ref())
        else {
            return;
        };
        let (audio, failures) = crate::audio::Audio::start(
            session.voice(),
            if self.voice_input_fallback {
                None
            } else {
                self.voice_preferences.input_device.as_deref()
            },
            if self.voice_output_fallback {
                None
            } else {
                self.voice_preferences.output_device.as_deref()
            },
        );
        if let Some(connection) = self.connection.as_mut() {
            for failure in failures {
                connection.push_device_error(failure.key());
            }
        }
        self.audio = Some(audio);
        self.apply_audio_state();
    }

    /// Follows the snapshot: the server's answer is what the devices obey.
    ///
    /// The controls already go through the server, so this is the one place
    /// that decides whether the microphone is captured and the speaker plays.
    /// A refused mute therefore leaves the device as it was, which matches the
    /// button.
    pub(crate) fn apply_audio_state(&self) {
        let (Some(connection), Some(audio)) = (&self.connection, &self.audio) else {
            return;
        };
        // A microphone that is open before this client has a channel has
        // nothing to send to: every frame would be encoded and dropped. The
        // device is open from the moment the connection starts, so the
        // permission prompt comes when the user clicks connect, but capture
        // begins when there is a channel to speak in.
        let joined = connection.is_connected() && connection.snapshot.own_channel_id.is_some();
        audio.set_microphone_open(
            joined
                && !connection.snapshot.input_muted
                && self.microphone_test.is_none()
                && (!self.voice_preferences.push_to_talk || self.push_to_talk_active),
        );
        audio.set_speaker_open(!connection.snapshot.output_muted);
    }

    /// Flips one of this client's own states on the server.
    ///
    /// The button follows the snapshot rather than guessing: the server
    /// answers with a `clientupdate` and the snapshot carries it back, so a
    /// refusal leaves the button where it was — which is the honest answer.
    pub(crate) fn toggle_control(&mut self, control: crate::app::SelfControl) {
        let Some(connection) = &mut self.connection else {
            return;
        };
        if connection.session.is_none() {
            // The demo's connection has no server behind it, so the switch is
            // local: nothing else will ever move it.
            let snapshot = &mut connection.snapshot;
            match control {
                crate::app::SelfControl::Mic => {
                    snapshot.input_muted = !snapshot.input_muted;
                }
                crate::app::SelfControl::Speaker => {
                    snapshot.output_muted = !snapshot.output_muted;
                }
                crate::app::SelfControl::Away => snapshot.away = !snapshot.away,
            }
            snapshot.rev = snapshot.rev.wrapping_add(1);
            return;
        }
        let snapshot = &connection.snapshot;
        let (name, args) = match control {
            crate::app::SelfControl::Mic => (
                "set_input_muted",
                format!(r#"{{"muted":{}}}"#, !snapshot.input_muted),
            ),
            crate::app::SelfControl::Speaker => (
                "set_output_muted",
                format!(r#"{{"muted":{}}}"#, !snapshot.output_muted),
            ),
            crate::app::SelfControl::Away => {
                ("set_away", format!(r#"{{"away":{}}}"#, !snapshot.away))
            }
        };
        let error = connection.exec(name, &args);
        if !error.is_empty() {
            self.connection
                .as_mut()
                .expect("the connection is there")
                .push_error(&error);
        }
    }

    /// Says goodbye on everything this window owns.
    ///
    /// Quitting ends the process moments later, so a session still held at
    /// that point would have its runtime torn down with the goodbye still
    /// queued. Closing here is what makes quitting a clean leave.
    pub(crate) fn close_everything(&mut self) {
        self.poll_task.take();
        // The devices go first: a stream still pushing into a session that is
        // being closed is a callback on a queue nobody will read.
        self.audio = None;
        self.connection.take();
    }

    pub(crate) fn reset_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.push_to_talk_active = false;
        self.microphone_test = None;
        self.audio = None;
        self.connection = None;
        self.password_prompt = None;
        self.channel_name_prompt = None;
        self.folded_channels.clear();
        self.fold_animations.clear();
        self.chat_selected = None;
        self.chat_peer = 0;
        self.chat_peer_uid.clear();
        self.private_chats.clear();
        self.chat_drafts.clear();
        self.chat_scope = crate::chat::ChatScope::Channel;
        self.right_tab = crate::app::RightTab::Chat;
        self.seen_chat_sequence = None;
        self.seen_log_revision = 0;
        self.chat_scroll = gpui::ScrollHandle::new();
        self.log_scroll = gpui::ScrollHandle::new();
        self.demo_status = None;
        self.chat_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.set_chat_placeholder(window, cx);
    }

    pub(crate) fn disconnect_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_session(window, cx);
        self.recompute_status(window);
        self.sync_connections(cx);
        cx.notify();
    }

    pub(crate) fn status_text(&self) -> String {
        let Some(connection) = &self.connection else {
            return i18n::not_connected(self.language).to_string();
        };
        if connection.is_connected() {
            if connection.snapshot.server.name.is_empty() {
                connection.address.clone()
            } else {
                connection.snapshot.server.name.clone()
            }
        } else if connection.failed {
            if connection.was_connected {
                i18n::connection_lost(self.language).to_string()
            } else {
                i18n::connection_failed(self.language).to_string()
            }
        } else if connection.ended {
            i18n::not_connected(self.language).to_string()
        } else {
            i18n::connecting(self.language).to_string()
        }
    }

    fn sync_connections(&self, cx: &mut App) {
        let entries: Vec<_> = self
            .connection
            .iter()
            .map(|connection| crate::ConnectionSummary {
                id: connection.id,
                label: connection.label(),
            })
            .collect();
        // A snapshot changes many times per second. Re-setting the native
        // menus for each of them closes one the user just opened, so only
        // rebuild them when the connection list (and therefore the Disconnect
        // submenu) actually changed.
        if cx.global::<Connections>().0 == entries {
            return;
        }
        cx.set_global(Connections(entries.clone()));
        let language = cx.global::<LanguagePreference>().0;
        cx.set_menus(app_menus(language, &entries));
    }

    pub(crate) fn start_poll(&mut self, cx: &mut Context<Self>) {
        self.poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let poll = this.update(cx, |this, cx| {
                    // The account first: a login decides whether account avatars
                    // can be fetched at all, and the connection's fetcher is
                    // told before it polls.
                    let mut changed = false;
                    if let Some(test) = this.microphone_test.as_ref() {
                        if test.failed() {
                            this.microphone_test = None;
                            this.voice_error =
                                Some(i18n::microphone_test_lost(this.language).into());
                            this.apply_audio_state();
                        }
                        cx.notify();
                    }
                    if let Some(account) = &mut this.account {
                        changed |= account.poll();
                    }
                    let signed_in = this
                        .account
                        .as_ref()
                        .is_some_and(|account| account.logged_in());
                    if signed_in
                        && !this.account_seen_signed_in
                        && let Some(connection) = &mut this.connection
                    {
                        connection.avatars.on_signed_in();
                    }
                    this.account_seen_signed_in = signed_in;
                    if let Some(account) = &this.account {
                        // Only a signed-in account can resolve an account
                        // avatar; asking without one would record every
                        // member's picture as refused.
                        let source = account
                            .logged_in()
                            .then(|| account.avatar_source())
                            .flatten();
                        if let Some(connection) = &mut this.connection {
                            connection.avatar_source = source;
                        }
                    }
                    let Some(connection) = &mut this.connection else {
                        if changed {
                            cx.notify();
                        }
                        return;
                    };
                    changed |= connection.poll();
                    let audio_failures = this
                        .audio
                        .as_ref()
                        .map(crate::audio::Audio::take_failures)
                        .unwrap_or_default();
                    let mut restart_audio = false;
                    for failure in audio_failures {
                        connection.push_device_error(failure.key());
                        this.push_to_talk_active = false;
                        let fallback = match failure {
                            crate::audio::AudioFailure::Microphone => {
                                &mut this.voice_input_fallback
                            }
                            crate::audio::AudioFailure::Speaker => &mut this.voice_output_fallback,
                        };
                        restart_audio |= !*fallback;
                        *fallback = true;
                        changed = true;
                    }
                    if !connection.is_connected() {
                        this.push_to_talk_active = false;
                        if let Some(audio) = this.audio.as_ref() {
                            audio.set_microphone_open(false);
                        }
                    }
                    if connection.ended {
                        this.audio = None;
                        restart_audio = false;
                    }
                    if changed {
                        this.refresh_private_chats();
                        this.sync_connections(cx);
                        cx.notify();
                    }
                    this.apply_audio_state();
                    if restart_audio {
                        this.start_audio();
                    }
                });
                if poll.is_err() {
                    break;
                }
            }
        }));
    }
}

fn field(label: &'static str, state: &Entity<InputState>) -> impl IntoElement {
    div()
        .h(px(CONTROL_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .w(px(96.))
                .text_sm()
                .text_color(rgb(MUTED))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .on_mouse_down(MouseButton::Left, {
                    let state = state.clone();
                    move |_, window, cx| {
                        state.update(cx, |state, cx| state.focus(window, cx));
                    }
                })
                .child(Input::new(state).focus_bordered(false)),
        )
}

fn check_close_position(window: &mut Window, entity: Entity<ConnectWindow>, remaining: usize) {
    if remaining == 0 {
        return;
    }
    window.on_next_frame(move |window, cx| {
        let changed = entity.update(cx, |this, cx| this.sync_close_rect(window, cx));
        if changed {
            check_close_position(window, entity.clone(), remaining - 1);
        }
    });
}

/// Whether a click on a channel name asks to move into that channel.
///
/// Only a double click does. A single click asks for nothing, so the tree
/// cannot be entered by accident — and the fold arrow, which is a target of
/// its own, does not have to be careful about the click reaching the name.
pub(crate) fn asks_for_channel(event: &MouseDownEvent) -> bool {
    event.button == MouseButton::Left && event.click_count >= 2
}

/// The arguments of the command that moves this client into a channel.
///
/// A password is quoted as JSON, so a password with a quote or a backslash in
/// it says what it is instead of breaking the command.
pub(crate) fn join_channel_args(channel_id: i64, password: Option<&str>) -> String {
    match password {
        Some(password) => format!(
            r#"{{"channelId":{channel_id},"password":{}}}"#,
            serde_json::to_string(password).unwrap_or_default()
        ),
        None => format!(r#"{{"channelId":{channel_id}}}"#),
    }
}

/// A string as a JSON value.
///
/// A message is a message: it may hold a quote, a backslash or a newline,
/// and the command it travels in is JSON.
fn json(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// The arguments of the command that sends a message.
///
/// The scope decides the target: the channel this client is in, the whole
/// server, or one other client by id.
pub(crate) fn send_text_args(
    scope: crate::chat::ChatScope,
    peer_id: i32,
    text: &str,
) -> Option<String> {
    let quoted = json(text);
    match scope {
        crate::chat::ChatScope::Channel => {
            Some(format!(r#"{{"target":"channel","message":{quoted}}}"#))
        }
        crate::chat::ChatScope::Server => {
            Some(format!(r#"{{"target":"server","message":{quoted}}}"#))
        }
        crate::chat::ChatScope::Private => {
            if peer_id == 0 {
                return None;
            }
            Some(format!(
                r#"{{"target":"client","clientId":{peer_id},"message":{quoted}}}"#
            ))
        }
    }
}
