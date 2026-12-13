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

use gpui::{Context, Div, MouseButton, div, prelude::*, px, rgb};
use gpui_kit::component::input::Input;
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
        let language = self.language;
        let scope = self.chat_scope;
        let peer_id = self.chat_peer;
        let peer_name = self.chat_peer_name.clone();

        let messages: Vec<ChatMessage> = match &self.connection {
            Some(connection) => connection
                .chat
                .iter()
                .filter(|message| crate::chat::is_in_scope(message, scope, peer_id))
                .cloned()
                .collect(),
            None => Vec::new(),
        };

        if messages.len() != self.seen_chat_count {
            self.seen_chat_count = messages.len();
            // A new message means the view should follow it, the way every
            // chat does.
            self.chat_scroll.scroll_to_bottom();
        }

        let mut rows = div().flex().flex_col().py(px(6.));
        for (index, message) in messages.iter().enumerate() {
            // The day is marked where it changes: a conversation that outlasts
            // midnight would otherwise show every line as the same clock time.
            if crate::chat::starts_a_day(&messages, index) {
                rows = rows.child(Self::day_separator(message.at));
            }
            let starts_run = crate::chat::starts_a_run(&messages, index);
            rows = rows.child(self.render_message(message, starts_run, language));
        }

        div()
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .debug_selector(|| "chat-panel".to_string())
            .child(self.render_scope_row(cx, scope, peer_id, &peer_name, language))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .child(
                        div()
                            .id("chat-messages")
                            .size_full()
                            .track_scroll(&self.chat_scroll)
                            .overflow_y_scroll()
                            .child(rows),
                    )
                    .child(Scrollbar::vertical(&self.chat_scroll)),
            )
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
                    this.chat_scope = candidate;
                    this.set_chat_placeholder(window, cx);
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

        // Own messages sit on the right; everyone else's on the left. That
        // asymmetry already says who wrote it, so an own message carries no
        // name — the side of the window is the label.
        let mut bubble = div()
            .max_w(px(420.))
            .px(px(10.))
            .py(px(6.))
            .rounded_md()
            .bg(if message.mine {
                rgb(SELECTED)
            } else {
                rgb(INPUT)
            })
            .flex()
            .flex_col();
        // The name is on the first line of a run: repeating it above every
        // line of the same person says the same thing over and over, and the
        // run is what the eye follows.
        if !message.mine && starts_run {
            bubble = bubble.child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(message.from_name.clone()),
            );
        }
        let bubble = bubble.child(
            div()
                .text_sm()
                .text_color(rgb(TEXT))
                .child(message.text.clone()),
        );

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
                .id(("chat-message", message.from_id as usize))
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
                .id(("chat-message", message.from_id as usize))
                .flex()
                .items_end()
                .gap_2()
                .px(px(16.))
                .py(px(3.))
                .child(bubble)
                .child(sent)
                .into_any_element()
        }
    }

    /// A message's time, when the conversation has moved to a new day.
    fn day_separator(at: time::OffsetDateTime) -> impl IntoElement {
        div()
            .id(("chat-day", at.date().to_julian_day() as usize))
            .flex()
            .justify_center()
            .py(px(6.))
            .text_xs()
            .text_color(rgb(MUTED))
            .child(format!(
                "{:04}-{:02}-{:02}",
                at.year(),
                u8::from(at.month()),
                at.day()
            ))
    }

    /// The time a message was sent, as a clock reading: hours and minutes.
    ///
    /// Seconds are in the connection log; a conversation does not need them.
    pub(crate) fn sent_at(at: time::OffsetDateTime) -> String {
        format!("{:02}:{:02}", at.hour(), at.minute())
    }

    /// The box the message is typed in.
    fn render_composer(&mut self, cx: &mut Context<Self>, language: Language) -> Div {
        let can_send = !(self.chat_scope == ChatScope::Private && self.chat_peer == 0);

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
                    .px(px(10.))
                    .rounded_md()
                    .bg(rgb(INPUT))
                    .border_1()
                    .border_color(rgb(HAIRLINE))
                    .flex()
                    .items_center()
                    .child(Input::new(&self.chat_input).focus_bordered(false)),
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
                    .cursor_pointer()
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .when(!can_send, |this| this.opacity(0.5))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.send_chat_message(window, cx);
                        }),
                    )
                    .child(i18n::chat_send(language)),
            )
    }
}
