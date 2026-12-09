//! The connection form and its session polling.

use std::time::Duration;

use gpui::{App, Context, Div, Entity, MouseButton, Window, div, prelude::*, px, rgb, rgba};
use gpui_kit::component::input::{Input, InputState};
use litespeak_client::SessionConfig;

use crate::Connections;
use crate::LanguagePreference;
use crate::app::Desktop;
use crate::app_menus;
use crate::i18n::{self, Language};
use crate::session::Connection;
use crate::theme::*;

pub(crate) struct ConnectFields {
    pub(crate) address: Entity<InputState>,
    pub(crate) nickname: Entity<InputState>,
    pub(crate) password: Entity<InputState>,
}

impl ConnectFields {
    fn new(window: &mut Window, cx: &mut Context<Desktop>, language: Language) -> Self {
        let address =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::address_label(language)));
        let nickname =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::nickname_label(language)));
        let password =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::password_label(language)));
        password.update(cx, |state, cx| state.set_masked(true, window, cx));
        Self {
            address,
            nickname,
            password,
        }
    }
}

impl Desktop {
    pub(crate) fn open_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connect_fields.is_none() {
            self.connect_fields = Some(ConnectFields::new(window, cx, self.language));
        }
        self.show_connect = true;
        self.show_settings = false;
        self.language_dropdown_open = false;
        if let Some(fields) = &self.connect_fields {
            fields
                .address
                .update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn submit_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fields) = &self.connect_fields else {
            return;
        };
        let address = fields.address.read(cx).value().to_string();
        if address.trim().is_empty() {
            self.connect_error = Some(i18n::address_required(self.language).to_string());
            cx.notify();
            return;
        }

        let nickname = fields.nickname.read(cx).value().to_string();
        let nickname = if nickname.trim().is_empty() {
            "LiteSpeak".to_string()
        } else {
            nickname
        };
        let password = fields.password.read(cx).value().to_string();

        let config = SessionConfig {
            address: address.clone(),
            nickname,
            server_password: (!password.is_empty()).then_some(password),
            ..SessionConfig::default()
        };

        match Connection::connect(1, config, address) {
            Ok(connection) => {
                self.connection = Some(connection);
                self.show_connect = false;
                self.connect_error = None;
                self.recompute_status(window);
                self.sync_connections(cx);
                self.start_poll(window, cx);
                cx.notify();
            }
            Err(error) => {
                self.connect_error = Some(error);
                cx.notify();
            }
        }
    }

    pub(crate) fn disconnect_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(connection) = self.connection.take() {
            connection.disconnect();
        }
        self.poll_task.take();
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
        cx.set_global(Connections(entries.clone()));
        let language = cx.global::<LanguagePreference>().0;
        cx.set_menus(app_menus(language, &entries));
    }

    fn start_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.poll_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let alive = this.update_in(cx, |this, window, cx| {
                    let Some(connection) = &mut this.connection else {
                        return false;
                    };
                    if connection.poll() {
                        this.recompute_status(window);
                        this.sync_connections(cx);
                        cx.notify();
                    }
                    true
                });
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    pub(crate) fn render_connect(&self, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let Some(fields) = &self.connect_fields else {
            return div();
        };

        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .bg(rgb(BG))
            .p(px(SETTINGS_PAD))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mb(px(SETTINGS_GAP))
                    .child(
                        div()
                            .text_lg()
                            .text_color(rgb(TEXT))
                            .child(i18n::connections_menu(language)),
                    )
                    .child(
                        div()
                            .id("connect-close")
                            .w(px(24.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .cursor_pointer()
                            .text_lg()
                            .text_color(rgb(MUTED))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_connect = false;
                                cx.notify();
                            }))
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .w(px(380.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(field(i18n::address_label(language), &fields.address))
                    .child(field(i18n::nickname_label(language), &fields.nickname))
                    .child(field(i18n::password_label(language), &fields.password))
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
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_connect(window, cx);
                            }))
                            .child(i18n::connect_button(language)),
                    )
                    .child(
                        div()
                            .h(px(20.))
                            .text_sm()
                            .text_color(rgba(0xE06C6CFF))
                            .child(self.connect_error.clone().unwrap_or_default()),
                    ),
            )
    }
}

fn field(label: &'static str, state: &Entity<InputState>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_sm().text_color(rgb(MUTED)).child(label))
        .child(
            div()
                .w_full()
                .on_mouse_down(MouseButton::Left, {
                    let state = state.clone();
                    move |_, window, cx| {
                        state.update(cx, |state, cx| state.focus(window, cx));
                    }
                })
                .child(Input::new(state)),
        )
}
