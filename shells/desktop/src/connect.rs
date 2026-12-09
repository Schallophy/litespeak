//! The connect form window and the live session poll.

use std::time::Duration;

use gpui::{
    App, Context, Entity, MouseButton, Render, WeakEntity, Window, WindowBounds, WindowOptions,
    div, point, prelude::*, px, rgb, rgba, size,
};
use gpui_kit::component::input::{Input, InputState};
use litespeak_client::SessionConfig;

use crate::Connections;
use crate::LanguagePreference;
use crate::app::Desktop;
use crate::app_menus;
use crate::i18n::{self, Language};
use crate::session::Connection;
use crate::theme::*;

pub(crate) struct ConnectWindow {
    desktop: WeakEntity<Desktop>,
    language: Language,
    address: Entity<InputState>,
    nickname: Entity<InputState>,
    password: Entity<InputState>,
    error: Option<String>,
}

impl ConnectWindow {
    pub(crate) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        desktop: WeakEntity<Desktop>,
        language: Language,
    ) -> Self {
        let address =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::address_label(language)));
        let nickname =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::nickname_label(language)));
        let password =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::password_label(language)));
        password.update(cx, |state, cx| state.set_masked(true, window, cx));
        address.update(cx, |state, cx| state.focus(window, cx));

        Self {
            desktop,
            language,
            address,
            nickname,
            password,
            error: None,
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.address.read(cx).value().to_string();
        if address.trim().is_empty() {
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
        let password = self.password.read(cx).value().to_string();
        let config = SessionConfig {
            address: address.clone(),
            nickname,
            server_password: (!password.is_empty()).then_some(password),
            ..SessionConfig::default()
        };

        match self
            .desktop
            .update(cx, |desktop, cx| desktop.start_connection(config, cx))
        {
            Ok(Ok(())) => window.remove_window(),
            Ok(Err(error)) => {
                self.error = Some(error);
                cx.notify();
            }
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }
}

impl Render for ConnectWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language;
        div()
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(52.))
                    .w_full()
                    .flex()
                    .items_center()
                    .pl(px(88.))
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                    .child(i18n::connections_menu(language)),
            )
            .child(
                div()
                    .flex_1()
                    .px(px(SETTINGS_PAD))
                    .pb(px(SETTINGS_PAD))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(field(i18n::address_label(language), &self.address))
                    .child(field(i18n::nickname_label(language), &self.nickname))
                    .child(field(i18n::password_label(language), &self.password))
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
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                            .child(i18n::connect_button(language)),
                    )
                    .child(
                        div()
                            .h(px(20.))
                            .text_sm()
                            .text_color(rgba(0xE06C6CFF))
                            .child(self.error.clone().unwrap_or_default()),
                    ),
            )
    }
}

impl Desktop {
    pub(crate) fn open_connect(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let desktop = cx.entity().downgrade();
        let language = self.language;
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(520.), px(430.)), cx)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(i18n::connections_menu(language).into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(14.))),
            }),
            is_movable: true,
            app_owns_titlebar_drag: true,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| {
            crate::window::hide_minimize_and_zoom(window);
            cx.new(|cx| ConnectWindow::new(window, cx, desktop.clone(), language))
        })
        .detach_and_log_err(cx);
    }

    pub(crate) fn start_connection(
        &mut self,
        config: SessionConfig,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let address = config.address.clone();
        let connection = Connection::connect(1, config, address)?;
        self.connection = Some(connection);
        self.sync_connections(cx);
        self.start_poll(cx);
        cx.notify();
        Ok(())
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

    fn start_poll(&mut self, cx: &mut Context<Self>) {
        self.poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    let Some(connection) = &mut this.connection else {
                        return false;
                    };
                    if connection.poll() {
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
}

fn field(label: &'static str, state: &Entity<InputState>) -> impl IntoElement {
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
