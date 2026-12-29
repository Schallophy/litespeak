//! The chat panel: what was said, and the box to say it in.
//!
//! Three scopes, chosen by the row at the top: the channel this client is
//! in, the whole server, and one other client. The scope is a filter over
//! one log of every message, so switching between them shows what was said
//! all along rather than starting a new conversation.
//!
//! Own messages are the only right-aligned ones, which is what makes a busy
//! channel readable at a glance. A poke is not text: it arrives in the
//! conversation of the client that sent it and is drawn as an amber line.

#[cfg(not(target_os = "macos"))]
use gpui::DismissEvent;
#[cfg(target_os = "macos")]
use gpui::MouseDownEvent;
use gpui::{Context, Div, MouseButton, Window, div, prelude::*, px, rgb};
use gpui_kit::component::input::Input;
#[cfg(not(target_os = "macos"))]
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::scroll::{ScrollableElement, Scrollbar};

use crate::app::Desktop;
use crate::chat::{ChatMessage, ChatScope};
use crate::i18n::{self, Language};
use crate::session::LogEntry;
use crate::theme::*;

/// How tall the scope row is.
const SCOPE_HEIGHT: f32 = 36.;

enum ConversationEntry<'a> {
    Message(&'a ChatMessage),
    Log(&'a LogEntry),
}

impl ConversationEntry<'_> {
    fn at(&self) -> time::OffsetDateTime {
        match self {
            Self::Message(message) => message.at,
            Self::Log(entry) => entry.at,
        }
    }
}

impl Desktop {
    /// The chat panel.
    pub(crate) fn render_chat(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        self.refresh_private_chats();
        let language = self.language;
        let scope = self.chat_scope;
        let peer_id = self.chat_peer;

        let messages: Vec<ChatMessage> = match &self.connection {
            Some(connection) => connection
                .chat
                .iter()
                .filter(|message| {
                    crate::chat::is_in_peer_scope(message, scope, peer_id, &self.chat_peer_uid)
                })
                .cloned()
                .collect(),
            None => Vec::new(),
        };

        let disconnected = self
            .connection
            .as_ref()
            .is_none_or(|connection| connection.failed || connection.ended);
        let connecting = self.connection.as_ref().is_some_and(|connection| {
            !connection.is_connected() && !connection.failed && !connection.ended
        });
        let empty_disconnected = disconnected
            && self
                .connection
                .as_ref()
                .is_none_or(|connection| connection.chat.is_empty() && connection.log.is_empty());

        let server_log = self
            .connection
            .as_ref()
            .filter(|_| scope == ChatScope::Server);
        let log_revision = server_log.map_or(0, |connection| connection.log_revision);
        let at_bottom = self.chat_scroll.offset().y <= -self.chat_scroll.max_offset().y + px(48.);
        let newest = messages.last().map(|message| message.sequence);
        if at_bottom
            && (newest != self.seen_chat_sequence || log_revision != self.seen_log_revision)
        {
            self.chat_scroll.scroll_to_bottom();
        }
        self.seen_chat_sequence = newest;
        self.seen_log_revision = log_revision;

        let mut timeline: Vec<_> = messages.iter().map(ConversationEntry::Message).collect();
        let has_log = server_log.is_some_and(|connection| !connection.log.is_empty());
        if let Some(connection) = server_log {
            timeline.extend(connection.log.iter().map(ConversationEntry::Log));
            timeline.sort_by_key(ConversationEntry::at);
        }
        let shift = if has_log {
            crate::log_pane::stamp_shift(window)
        } else {
            0.
        };
        let has_history = !timeline.is_empty();
        let mut rows = div().flex().flex_col().py(px(6.));
        let mut previous_day = None;
        let mut previous_chat = None;
        for entry in timeline {
            let at = entry.at();
            if previous_day != Some(at.date()) {
                rows = rows.child(crate::day_line::day_line("chat-day", at));
                previous_day = Some(at.date());
            }
            match entry {
                ConversationEntry::Message(message) => {
                    let starts_run = crate::chat::starts_a_run_after(previous_chat, message);
                    rows = rows.child(self.render_message(cx, message, starts_run, language));
                    previous_chat = Some(message);
                }
                ConversationEntry::Log(entry) => {
                    rows = rows.child(crate::log_pane::render_entry(
                        entry,
                        language,
                        window,
                        shift,
                        self.show_alignment_debug,
                        cx,
                    ));
                    previous_chat = None;
                }
            }
        }

        let message_area = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .id("chat-messages")
                    .size_full()
                    .track_scroll(&self.chat_scroll)
                    .overflow_y_scroll()
                    // A press elsewhere in the panel does not need
                    // to undo anything: the menu is the only cue a
                    // right-click leaves, and it paints itself.
                    .child(rows),
            )
            .child(Scrollbar::vertical(&self.chat_scroll))
            .children(
                (has_log && self.show_alignment_debug)
                    .then(|| crate::log_pane::alignment_guides(window)),
            );
        let message_area = if empty_disconnected || (connecting && !has_history) {
            let label = self.status_text();
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .items_center()
                .justify_center()
                .debug_selector(|| "chat-status".to_string())
                .child(div().text_sm().text_color(rgb(MUTED)).child(label))
        } else {
            message_area
        };

        div()
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .debug_selector(|| "chat-panel".to_string())
            .when(!empty_disconnected, |pane| {
                pane.child(self.render_scope_row(cx, scope, peer_id, language))
                    .children(self.delivery_notice(cx))
            })
            .child(message_area)
            .when(!disconnected, |pane| {
                pane.child(self.render_composer(cx, language))
            })
    }

    /// The row that picks which conversation is on screen.
    fn render_scope_row(
        &mut self,
        cx: &mut Context<Self>,
        scope: ChatScope,
        peer_id: i32,
        language: Language,
    ) -> Div {
        let mut row = div()
            .debug_selector(|| "chat-scope-row".to_string())
            .flex()
            .items_center()
            .gap_4()
            .h(px(SCOPE_HEIGHT))
            .px(px(16.))
            .border_b_1()
            .border_color(rgb(HAIRLINE));

        for (candidate, label, id) in [
            (
                ChatScope::Server,
                i18n::chat_scope_server(language),
                "server",
            ),
            (
                ChatScope::Channel,
                i18n::chat_scope_channel(language),
                "channel",
            ),
        ] {
            row = row.child(self.render_scope_button(cx, candidate, scope, label, id));
        }

        for conversation in self.private_chats.clone() {
            let active = scope == ChatScope::Private
                && peer_id == conversation.peer.id
                && self.chat_peer_uid == conversation.peer.uid;
            let label = if conversation.unread > 0 {
                format!("{} · {}", conversation.name, conversation.unread)
            } else {
                conversation.name.clone()
            };
            let peer = conversation.peer.clone();
            let name = conversation.name.clone();
            row = row.child(
                div()
                    .id(format!("chat-peer-{}-{}", peer.id, peer.uid))
                    .px(px(2.))
                    .flex_none()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(if active { rgb(TEXT) } else { rgb(MUTED) })
                    .when(active, |this| this.border_b_1().border_color(rgb(TEXT)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.select_private_chat(peer.clone(), name.clone(), window, cx);
                            cx.notify();
                        }),
                    )
                    .child(label),
            );
        }

        div()
            .h(px(SCOPE_HEIGHT))
            .flex_none()
            .child(row.overflow_x_scrollbar())
    }

    /// One scope in the scope row.
    fn render_scope_button(
        &mut self,
        cx: &mut Context<Self>,
        candidate: ChatScope,
        current: ChatScope,
        label: &str,
        id: &'static str,
    ) -> impl IntoElement {
        let selected = candidate == current;
        div()
            .id(format!("chat-scope-{id}"))
            .debug_selector(move || format!("chat-scope-{id}"))
            .px(px(2.))
            .flex_none()
            .whitespace_nowrap()
            .cursor_pointer()
            .text_xs()
            .text_color(if selected { rgb(TEXT) } else { rgb(MUTED) })
            .when(selected, |this| this.border_b_1().border_color(rgb(TEXT)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.select_chat_scope(candidate, window, cx);
                    cx.notify();
                }),
            )
            .child(label.to_string())
            .into_any_element()
    }

    /// The hint that appears in the message box for the scope now on screen.
    pub(crate) fn set_chat_placeholder(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let language = self.language;
        let hint = match self.chat_scope {
            ChatScope::Channel => i18n::chat_hint_channel(language),
            ChatScope::Server => i18n::chat_hint_server(language),
            ChatScope::Private => i18n::chat_hint_private(language),
        };
        self.chat_input
            .update(cx, |state, cx| state.set_placeholder(hint, window, cx));
    }

    /// One message.
    fn render_message(
        &self,
        cx: &mut Context<Self>,
        message: &ChatMessage,
        starts_run: bool,
        language: Language,
    ) -> impl IntoElement {
        if message.poke {
            return div()
                .id(("chat-poke", message.from_id as usize))
                .px(px(16.))
                .py(px(3.))
                .text_sm()
                .text_color(rgb(DANGER))
                .child(i18n::chat_poke(language, &message.from_name, &message.text))
                .into_any_element();
        }

        // The bubble owns the context menu and the selection highlight, and
        // both need to find this line again, so each gets a key from the
        // message's content. The chat is append-only, so the key is stable.
        let key = message_key(message);
        let selected = self.chat_selected == Some(key);

        // Own messages sit on the right; everyone else's on the left. That
        // asymmetry already says who wrote it, so an own message carries no
        // name — the side of the window is the label.
        let bubble = div()
            .id(("chat-bubble", key as usize))
            .debug_selector(|| "chat-bubble".to_string())
            .max_w(px(420.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(BUBBLE_RADIUS))
            .bg(if selected {
                rgb(BUBBLE_SELECTED)
            } else if message.mine {
                rgb(BUBBLE_OUT)
            } else {
                rgb(BUBBLE_IN)
            })
            .flex()
            .flex_col()
            .child(div().text_sm().text_color(rgb(TEXT)).child(
                gpui_kit::base::SelectableText::new(
                    ("chat-text", key as usize),
                    message.text.clone(),
                ),
            ));
        // The name is on the first line of a run, above the bubble: repeating
        // it above every line of the same person says the same thing over and
        // over, and the run is what the eye follows. It sits outside the
        // bubble because it is not something that person said.
        let name = (!message.mine && starts_run).then(|| {
            div()
                .pl(px(10.))
                .text_sm()
                .text_color(rgb(MUTED))
                .debug_selector(|| "chat-name".to_string())
                .child(message.from_name.clone())
        });
        // The menu and the selection highlight both belong to the bubble.
        //
        // macOS keeps its system menu: the platform's own material, and it may
        // extend past the window. It tracks its own events, so the dismissing
        // press never reaches GPUI and AppKit fades it out while holding the
        // main thread; the task clears the selection once the loop returns, a
        // beat after the menu is gone.
        #[cfg(target_os = "macos")]
        let bubble = bubble
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.chat_selected = Some(key);
                    cx.notify();
                    gpui_kit::component::native_menu::NativeMenu::new()
                        .menu(
                            i18n::chat_copy(this.language),
                            Box::new(crate::CopyChatMessage { key }),
                        )
                        .show(event.position, window, cx);
                    cx.spawn(async move |this, cx| {
                        let _ = this.update(cx, |this, cx| {
                            if this.chat_selected.take().is_some() {
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }),
            )
            .into_any_element();

        // Windows and Linux have no system menu GPUI can borrow, so the shell
        // draws one: it dismisses through ordinary events, and it reports the
        // dismissal, so the selection lives exactly as long as the menu does.
        #[cfg(not(target_os = "macos"))]
        let bubble = {
            let desktop = cx.entity().downgrade();
            bubble
                .context_menu(move |menu, _window, cx| {
                    if let Some(desktop) = desktop.upgrade() {
                        desktop.update(cx, |this, cx| {
                            if this.chat_selected != Some(key) {
                                this.chat_selected = Some(key);
                                cx.notify();
                            }
                        });
                    }
                    let desktop_for_dismiss = desktop.clone();
                    cx.subscribe_self(move |_, _: &DismissEvent, cx| {
                        if let Some(desktop) = desktop_for_dismiss.upgrade() {
                            desktop.update(cx, |this, cx| {
                                if this.chat_selected.take().is_some() {
                                    cx.notify();
                                }
                            });
                        }
                    })
                    .detach();
                    menu.menu(
                        i18n::chat_copy(language),
                        Box::new(crate::CopyChatMessage { key }),
                    )
                })
                .into_any_element()
        };

        // The time sits on the outer side of the bubble: to the right of
        // somebody else's, to the left of this client's own, so an own bubble
        // stays flush against the right edge. It is bottom-aligned with the
        // bubble, so the two read as one line instead of the time floating in
        // the middle of a tall bubble.
        let sent = div()
            .flex_none()
            .text_xs()
            .text_color(rgb(MUTED))
            .child(Self::sent_at(message.at));

        if message.mine {
            div()
                .id(("chat-message", key as usize))
                .flex()
                .items_end()
                .justify_end()
                .gap_2()
                .px(px(16.))
                .py(px(3.))
                .child(sent)
                .child(bubble)
                .into_any_element()
        } else {
            div()
                .id(("chat-message", key as usize))
                .flex()
                .items_end()
                .gap_2()
                .px(px(16.))
                .py(px(3.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(name)
                        .child(bubble),
                )
                .child(sent)
                .into_any_element()
        }
    }

    /// The time a message was sent, as a clock reading: hours and minutes.
    ///
    /// Seconds are in the connection log; a conversation does not need them.
    pub(crate) fn sent_at(at: time::OffsetDateTime) -> String {
        format!("{:02}:{:02}", at.hour(), at.minute())
    }

    /// The box the message is typed in.
    fn render_composer(&mut self, cx: &mut Context<Self>, language: Language) -> Div {
        let can_send = self.can_send_chat();
        let offline = self
            .connection
            .as_ref()
            .is_none_or(|c| !c.is_connected() || c.ended);

        div()
            .debug_selector(|| "chat-composer".to_string())
            .border_t_1()
            .border_color(rgb(HAIRLINE))
            .p(px(12.))
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(CONTROL_HEIGHT))
                    // No horizontal padding of our own: the input keeps its
                    // text inset, and adding ours on top doubled it.
                    .rounded_md()
                    .bg(rgb(INPUT))
                    .border_1()
                    .border_color(rgb(HAIRLINE))
                    .flex()
                    .items_center()
                    .child(
                        Input::new(&self.chat_input)
                            .appearance(false)
                            .focus_bordered(false)
                            .disabled(offline),
                    ),
            )
            .child(
                div()
                    .id("chat-send")
                    .h(px(CONTROL_HEIGHT))
                    .px(px(14.))
                    .rounded_md()
                    .bg(rgb(SELECTED))
                    .flex()
                    .items_center()
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .when(!can_send, |this| this.opacity(0.5))
                    .when(can_send, |this| {
                        this.cursor_pointer().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.send_chat_message(window, cx);
                            }),
                        )
                    })
                    .child(i18n::chat_send(language)),
            )
    }

    pub(crate) fn refresh_private_chats(&mut self) {
        let Some(connection) = self.connection.as_ref() else {
            return;
        };
        for message in connection
            .chat
            .iter()
            .filter(|m| m.scope == ChatScope::Private && m.peer_id != 0)
        {
            let read_here = !self.show_settings
                && self.chat_scope == ChatScope::Private
                && self.chat_peer == message.peer_id
                && self.chat_peer_uid == message.peer_uid;
            let conversation = match self
                .private_chats
                .iter_mut()
                .find(|c| c.peer.id == message.peer_id && c.peer.uid == message.peer_uid)
            {
                Some(conversation) => conversation,
                None => {
                    let name = if message.mine {
                        connection
                            .snapshot
                            .users
                            .iter()
                            .find(|u| u.id == message.peer_id && u.uid == message.peer_uid)
                            .map_or_else(|| format!("#{}", message.peer_id), |u| u.nickname.clone())
                    } else {
                        message.from_name.clone()
                    };
                    self.private_chats.push(crate::chat::PrivateConversation {
                        peer: crate::chat::PeerKey {
                            id: message.peer_id,
                            uid: message.peer_uid.clone(),
                        },
                        name,
                        unread: 0,
                        last_sequence: 0,
                    });
                    self.private_chats.last_mut().unwrap()
                }
            };
            if read_here {
                conversation.unread = 0;
            }
            if message.sequence > conversation.last_sequence {
                conversation.last_sequence = message.sequence;
                if !message.mine {
                    if !message.from_name.is_empty() {
                        conversation.name.clone_from(&message.from_name);
                    }
                    if !read_here {
                        conversation.unread = conversation.unread.saturating_add(1);
                    }
                }
            }
        }
    }
}

/// A message's identity, for its selection highlight and its context menu.
///
/// The chat is append-only, so the key is the content: a line keeps its
/// identity across frames, two lines stay two lines, and a re-render after a
/// new message does not move the key under it.
pub(crate) fn message_key(message: &ChatMessage) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let source = format!(
        "{}|{}|{}|{}|{}",
        message.scope as u8,
        message.peer_id,
        message.from_id,
        message.at.unix_timestamp_nanos(),
        message.text
    );
    for byte in source.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
