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
use gpui::{Context, Div, MouseButton, div, prelude::*, px, rgb};
use gpui_kit::component::input::Input;
#[cfg(not(target_os = "macos"))]
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::scroll::Scrollbar;

use crate::app::Desktop;
use crate::chat::{ChatMessage, ChatScope};
use crate::i18n::{self, Language};
use crate::theme::*;

/// How tall the scope row is.
const SCOPE_HEIGHT: f32 = 36.;

impl Desktop {
    /// The chat panel.
    pub(crate) fn render_chat(&mut self, cx: &mut Context<Self>) -> Div {
        self.refresh_private_chats();
        let language = self.language;
        let scope = self.chat_scope;
        let peer_id = self.chat_peer;
        let peer_name = self.chat_peer_name.clone();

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

        let at_bottom = self.chat_scroll.offset().y >= -self.chat_scroll.max_offset().y + px(48.);
        if messages.len() != self.seen_chat_count && at_bottom {
            self.seen_chat_count = messages.len();
            // A new message means the view should follow it, the way every
            // chat does.
            self.chat_scroll.scroll_to_bottom();
        } else {
            self.seen_chat_count = messages.len();
        }

        let mut rows = div().flex().flex_col().py(px(6.));
        for (index, message) in messages.iter().enumerate() {
            // The day is marked where it changes: a conversation that outlasts
            // midnight would otherwise show every line as the same clock time.
            if crate::chat::starts_a_day(&messages, index) {
                rows = rows.child(crate::day_line::day_line("chat-day", message.at));
            }
            let starts_run = crate::chat::starts_a_run(&messages, index);
            rows = rows.child(self.render_message(cx, message, starts_run, language));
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
            .child(Scrollbar::vertical(&self.chat_scroll));
        let message_area = if disconnected || (connecting && messages.is_empty()) {
            let label = self.status_text();
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(div().text_sm().text_color(rgb(MUTED)).child(label))
                .when(disconnected, |this| {
                    this.child(
                        div()
                            .id("chat-connect")
                            .debug_selector(|| "chat-connect".to_string())
                            .h(px(CONTROL_HEIGHT))
                            .px(px(14.))
                            .rounded_md()
                            .bg(rgb(SELECTED))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.open_connect(window, cx);
                                }),
                            )
                            .child(i18n::connect_button(language)),
                    )
                })
        } else {
            message_area
        };

        div()
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .debug_selector(|| "chat-panel".to_string())
            .child(self.render_scope_row(cx, scope, peer_id, &peer_name, language))
            .child(message_area)
            .child(self.render_composer(cx, language))
    }

    /// The row that picks which conversation is on screen.
    fn render_scope_row(
        &mut self,
        cx: &mut Context<Self>,
        scope: ChatScope,
        peer_id: i32,
        peer_name: &str,
        language: Language,
    ) -> Div {
        let mut row = div()
            .flex()
            .items_center()
            .gap_4()
            .h(px(SCOPE_HEIGHT))
            .px(px(16.))
            .border_b_1()
            .border_color(rgb(HAIRLINE));

        for (candidate, label, id) in [
            (
                ChatScope::Channel,
                i18n::chat_scope_channel(language),
                "channel",
            ),
            (
                ChatScope::Server,
                i18n::chat_scope_server(language),
                "server",
            ),
        ] {
            row = row.child(self.render_scope_button(cx, candidate, scope, label, id));
        }

        // The private scope needs a client to talk to, so it is only offered
        // when there is one: a private chat with nobody is an empty box.
        if peer_id != 0 {
            row = row.child(self.render_scope_button(
                cx,
                ChatScope::Private,
                scope,
                peer_name,
                "private",
            ));
        }

        for conversation in self.private_chats.clone() {
            let active = scope == ChatScope::Private
                && peer_id == conversation.peer.id
                && (self.chat_peer_uid.is_empty() || self.chat_peer_uid == conversation.peer.uid);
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

        row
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
            .px(px(2.))
            .cursor_pointer()
            .text_xs()
            .text_color(if selected { rgb(TEXT) } else { rgb(MUTED) })
            // The scopes sit under the tabs, so they are quieter than them:
            // a filled pill on both rows would read as two equal levels.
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

    fn refresh_private_chats(&mut self) {
        let Some(connection) = self.connection.as_ref() else {
            return;
        };
        let mut found: Vec<crate::chat::PrivateConversation> = Vec::new();
        for message in connection
            .chat
            .iter()
            .filter(|m| m.scope == ChatScope::Private)
        {
            if message.peer_id == 0 {
                continue;
            }
            let uid = if !message.peer_uid.is_empty() {
                message.peer_uid.clone()
            } else {
                connection
                    .snapshot
                    .users
                    .iter()
                    .find(|u| u.id == message.peer_id)
                    .map(|u| u.uid.clone())
                    .unwrap_or_default()
            };
            let peer = crate::chat::PeerKey {
                id: message.peer_id,
                uid,
            };
            let name = if message.mine {
                connection
                    .snapshot
                    .users
                    .iter()
                    .find(|u| u.id == peer.id)
                    .map(|u| u.nickname.clone())
                    .unwrap_or_else(|| message.from_name.clone())
            } else {
                message.from_name.clone()
            };
            let read_sequence = self.chat_read_counts.get(&peer).copied().unwrap_or(0) as u64;
            if let Some(existing) = found.iter_mut().find(|c| c.peer == peer) {
                if !name.is_empty() {
                    existing.name = name.clone();
                }
                existing.last_sequence = existing.last_sequence.max(message.sequence);
                if !message.mine && message.sequence > read_sequence {
                    existing.unread += 1;
                }
            } else {
                found.push(crate::chat::PrivateConversation {
                    peer,
                    name,
                    unread: usize::from(!message.mine && message.sequence > read_sequence),
                    last_sequence: message.sequence,
                });
            }
        }
        for conversation in &mut found {
            let read_here = self.chat_scope == ChatScope::Private
                && self.chat_peer == conversation.peer.id
                && (self.chat_peer_uid.is_empty() || self.chat_peer_uid == conversation.peer.uid);
            let read = self
                .chat_read_counts
                .entry(conversation.peer.clone())
                .or_default();
            if read_here {
                *read = conversation.last_sequence as usize;
            }
            if read_here {
                conversation.unread = 0;
            }
        }
        for conversation in &self.private_chats {
            if !found.iter().any(|c| c.peer == conversation.peer) {
                found.push(conversation.clone());
            }
        }
        self.private_chats = found;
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
