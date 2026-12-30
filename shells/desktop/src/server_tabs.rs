//! Keep inactive server sessions connected while the current tab owns the UI and audio.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{Context, MouseButton, ScrollHandle, Window, div, prelude::*, px, rgb};
use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable};

use crate::app::Desktop;
use crate::chat::{ChatScope, PeerKey, PrivateConversation};
use crate::shortcuts::local;
use crate::theme::*;
use crate::{i18n, session::Connection};

pub(crate) struct ParkedTab {
    pub(crate) id: u64,
    pub(crate) connection: Option<Connection>,
    folded_channels: HashSet<i64>,
    chat_scope: ChatScope,
    chat_peer: i32,
    chat_peer_uid: String,
    private_chats: Vec<PrivateConversation>,
    chat_drafts: HashMap<(ChatScope, PeerKey), String>,
    composer: String,
    chat_scroll: ScrollHandle,
    seen_chat_sequence: Option<u64>,
    seen_log_revision: u64,
}

pub(crate) fn next_server_tab_id() -> u64 {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

fn tab_is_connected(connection: &Connection) -> bool {
    !connection.ended && connection.is_connected()
}

impl Desktop {
    pub(crate) fn active_server_tab_id(&self) -> Option<u64> {
        self.connection
            .as_ref()
            .map(|connection| connection.id)
            .or(self.blank_server_tab)
    }

    fn add_server_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.park_current_tab(cx);
        self.reset_session(window, cx);
        self.blank_server_tab = Some(next_server_tab_id());
        self.server_tab_scroll
            .scroll_to_item(self.inactive_tabs.len());
        cx.notify();
    }

    pub(crate) fn park_current_tab(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.active_server_tab_id() else {
            return;
        };
        self.blank_server_tab = None;
        if let Some(audio) = &self.audio {
            audio.set_microphone_open(false);
        }
        self.inactive_tabs.push(ParkedTab {
            id,
            connection: self.connection.take(),
            folded_channels: std::mem::take(&mut self.folded_channels),
            chat_scope: self.chat_scope,
            chat_peer: self.chat_peer,
            chat_peer_uid: std::mem::take(&mut self.chat_peer_uid),
            private_chats: std::mem::take(&mut self.private_chats),
            chat_drafts: std::mem::take(&mut self.chat_drafts),
            composer: self.chat_input.read(cx).value().to_string(),
            chat_scroll: self.chat_scroll.clone(),
            seen_chat_sequence: self.seen_chat_sequence,
            seen_log_revision: self.seen_log_revision,
        });
    }

    pub(crate) fn switch_server_tab(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.inactive_tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let tab = self.inactive_tabs.remove(index);
        self.park_current_tab(cx);
        self.restore_server_tab(tab, window, cx);
    }

    fn restore_server_tab(&mut self, tab: ParkedTab, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_session(window, cx);
        self.connection = tab.connection;
        self.blank_server_tab = self.connection.is_none().then_some(tab.id);
        self.folded_channels = tab.folded_channels;
        self.chat_scope = tab.chat_scope;
        self.chat_peer = tab.chat_peer;
        self.chat_peer_uid = tab.chat_peer_uid;
        self.private_chats = tab.private_chats;
        self.chat_drafts = tab.chat_drafts;
        self.chat_scroll = tab.chat_scroll;
        self.seen_chat_sequence = tab.seen_chat_sequence;
        self.seen_log_revision = tab.seen_log_revision;
        self.chat_input
            .update(cx, |input, cx| input.set_value(tab.composer, window, cx));
        self.set_chat_placeholder(window, cx);
        self.refresh_private_chats();
        self.voice_input_fallback = false;
        self.voice_output_fallback = false;
        self.start_audio();
        self.recompute_status(window);
        self.sync_connections(cx);
        cx.notify();
    }

    pub(crate) fn disconnect_server_tab(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let language = self.notification_language(cx);
        if let Some(connection) = self.connection.as_mut().filter(|c| c.id == id) {
            self.audio = None;
            connection.disconnect();
            for cue in connection.notification_cues.drain(..) {
                cue.play(
                    language,
                    true,
                    self.voice_preferences.output_device.as_deref(),
                );
            }
            self.push_to_talk_active = false;
            self.microphone_test.stop();
            self.password_prompt = None;
            self.channel_name_prompt = None;
            self.management_prompt = None;
            self.disarm_background_talk();
            self.recompute_status(window);
        } else if let Some(tab) = self.inactive_tabs.iter_mut().find_map(|tab| {
            tab.connection
                .as_mut()
                .filter(|connection| connection.id == id)
        }) {
            tab.disconnect();
            for cue in tab.notification_cues.drain(..) {
                cue.play(
                    language,
                    false,
                    self.voice_preferences.output_device.as_deref(),
                );
            }
        }
        self.sync_connections(cx);
        cx.notify();
    }

    pub(crate) fn close_server_tab(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let connected = self
            .connection
            .iter()
            .chain(
                self.inactive_tabs
                    .iter()
                    .filter_map(|tab| tab.connection.as_ref()),
            )
            .any(|connection| connection.id == id && tab_is_connected(connection));
        if connected {
            self.disconnect_server_tab(id, window, cx);
            return;
        }

        if self.active_server_tab_id() == Some(id) {
            if self.inactive_tabs.is_empty() && self.connection.is_none() {
                return;
            }
            // Drop the active session before attaching the next tab's devices.
            self.reset_session(window, cx);
            if let Some(tab) = self.inactive_tabs.pop() {
                self.restore_server_tab(tab, window, cx);
                return;
            }
            self.blank_server_tab = Some(id);
        } else if let Some(index) = self.inactive_tabs.iter().position(|tab| tab.id == id) {
            self.inactive_tabs.remove(index);
        }
        self.recompute_status(window);
        self.sync_connections(cx);
        cx.notify();
    }

    pub(crate) fn render_server_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.active_server_tab_id();
        let mut tabs: Vec<_> = self
            .inactive_tabs
            .iter()
            .map(|tab| (tab.id, tab.connection.as_ref()))
            .chain(active.map(|id| (id, self.connection.as_ref())))
            .collect();
        tabs.sort_by_key(|(id, _)| *id);
        let multiple_tabs = tabs.len() > 1;
        let language = self.language;
        let center = self
            .traffic_light_rect
            .map(|rect| rect.top + rect.height / 2.)
            .unwrap_or(HEADER_HEIGHT / 2.);
        const TAB_HEIGHT: f32 = 28.;
        div()
            .id("server-tab-bar")
            .debug_selector(|| "server-tab-bar".into())
            .absolute()
            .top(px(center - TAB_HEIGHT / 2.))
            .left(px(96.))
            .right(px(52.))
            .h(px(TAB_HEIGHT))
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id("server-tab-scroll")
                    .h_full()
                    .min_w_0()
                    .flex()
                    .gap_1()
                    .overflow_x_scroll()
                    .track_scroll(&self.server_tab_scroll)
                    .children(tabs.into_iter().map(|(id, connection)| {
                        let selected = active == Some(id);
                        let can_close = multiple_tabs || connection.is_some();
                        let close_label = if connection.is_some_and(tab_is_connected) {
                            local(language, "断开连接", "Disconnect")
                        } else {
                            local(language, "关闭标签页", "Close tab")
                        };
                        let title = connection.map_or_else(
                            || i18n::not_connected(language).to_owned(),
                            |connection| {
                                let name = &connection.snapshot.server.name;
                                if name.trim().is_empty() {
                                    connection.address.clone()
                                } else {
                                    name.clone()
                                }
                            },
                        );
                        let mut details =
                            connection.map_or_else(|| title.clone(), Connection::label);
                        if selected && let Some(error) = &self.connection_menu_error {
                            details.push('\n');
                            details.push_str(error);
                        }
                        div()
                            .id(("server-tab", id))
                            .debug_selector(move || format!("server-tab-{id}"))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .h_full()
                            .min_w(px(64.))
                            .max_w(px(180.))
                            .pl(px(9.))
                            .pr(px(if can_close { 3. } else { 9. }))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(rgb(if selected { TEXT } else { MUTED }))
                            .when(selected, |tab| tab.bg(rgb(SELECTED)))
                            .when(!selected, |tab| tab.hover(|tab| tab.bg(rgb(HOVER))))
                            .tooltip(move |window, cx| {
                                Tooltip::new(details.clone()).build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.switch_server_tab(id, window, cx);
                            }))
                            .child(div().flex_1().min_w_0().truncate().child(title))
                            .when(can_close, |tab| {
                                tab.child(
                                    div()
                                        .id(("server-tab-close", id))
                                        .debug_selector(move || format!("server-tab-close-{id}"))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(22.))
                                        .rounded(px(4.))
                                        .text_color(rgb(MUTED))
                                        .hover(|button| {
                                            button.bg(rgb(HAIRLINE)).text_color(rgb(TEXT))
                                        })
                                        .child(Icon::new(IconName::X).with_size(px(12.)))
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(close_label).build(window, cx)
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.close_server_tab(id, window, cx);
                                        })),
                                )
                            })
                    })),
            )
            .child(self.render_add_server_tab(cx))
    }

    pub(crate) fn render_add_server_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language;
        div()
            .id("server-tab-add")
            .debug_selector(|| "server-tab-add".to_string())
            .flex_none()
            .size(px(26.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(rgb(MUTED))
            .hover(|button| button.bg(rgb(HOVER)).text_color(rgb(TEXT)))
            .child(Icon::new(IconName::Plus).with_size(px(15.)))
            .tooltip(move |window, cx| {
                Tooltip::new(local(language, "新建标签页", "New tab")).build(window, cx)
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| this.add_server_tab(window, cx)))
    }
}
