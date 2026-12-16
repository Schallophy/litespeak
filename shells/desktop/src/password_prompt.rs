//! The prompt that asks for a channel's password.
//!
//! A channel with a password cannot be entered without one, so the move into
//! it waits for the password to be given.
//!
//! The prompt floats over the window rather than taking a row in the layout:
//! the tree beside it must not jump because a question came up. It is drawn
//! as a layer over a dimmed backdrop, which also answers the click that
//! dismisses it — a click outside the prompt closes it, the way a sheet
//! behaves.

use gpui::{AnyElement, Context, MouseButton, div, prelude::*, px, rgb};
use gpui_kit::component::input::Input;

use crate::app::{ChannelPrompt, Desktop};
use crate::i18n;
use crate::theme::*;

/// How wide the prompt is.
const PROMPT_WIDTH: f32 = 320.;

impl Desktop {
    /// Enters the channel with the password that was given.
    ///
    /// The prompt's Enter key is the same gesture as the button: the user
    /// has typed the password and means to go.
    pub(crate) fn submit_channel_password(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.password_prompt.as_ref() else {
            return;
        };
        let password = prompt.password.read(cx).value().to_string();
        let channel_id = prompt.channel_id;
        if channel_id.is_none() && password.trim().is_empty() {
            return;
        }
        self.password_prompt = None;
        if let Some(channel_id) = channel_id {
            self.join_channel(channel_id, Some(password));
        } else if let Some(connection) = self
            .connection
            .as_mut()
            .filter(|c| c.is_connected() && !c.ended)
        {
            let args = serde_json::json!({"key": password.trim()}).to_string();
            let error = connection.exec("privilege_key_use", &args);
            if !error.is_empty() {
                connection.push_error(&error);
            }
        }
        cx.notify();
    }

    /// The prompt, drawn over the window.
    pub(crate) fn render_password_prompt(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.password_prompt.as_ref()?;
        let language = self.language;
        let channel_name = prompt.channel_name.clone();
        let is_key = prompt.channel_id.is_none();

        Some(
            div()
                .absolute()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.password_prompt = None;
                        cx.notify();
                    }),
                )
                .child(div().absolute().inset_0().bg(rgb(0x000000)).opacity(0.5))
                .child(
                    div()
                        .absolute()
                        // The prompt sits a little above the middle of the
                        // window, which is where the eye is when it follows a
                        // double click into the tree.
                        .top_1_3()
                        .left_1_2()
                        .w(px(PROMPT_WIDTH))
                        .mx(px(-PROMPT_WIDTH / 2.))
                        .rounded_lg()
                        .bg(rgb(BG))
                        .border_1()
                        .border_color(rgb(HAIRLINE))
                        .shadow_lg()
                        .p(px(SETTINGS_PAD))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .on_mouse_down(MouseButton::Left, |_, _, cx: &mut gpui::App| {
                            // The prompt itself is the one thing the
                            // backdrop does not dismiss.
                            cx.stop_propagation();
                        })
                        .child(div().text_sm().text_color(rgb(TEXT)).child(if is_key {
                            i18n::privilege_key_title(language)
                        } else {
                            i18n::channel_password_title(language)
                        }))
                        .children((!is_key).then(|| {
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child(i18n::channel_password_prompt(language, &channel_name))
                        }))
                        .child(
                            div()
                                .h(px(CONTROL_HEIGHT))
                                // No horizontal padding of our own: the input
                                // keeps its text inset.
                                .rounded_md()
                                .bg(rgb(INPUT))
                                .border_1()
                                .border_color(rgb(HAIRLINE))
                                .flex()
                                .items_center()
                                .child(
                                    Input::new(&prompt.password)
                                        .appearance(false)
                                        .focus_bordered(false),
                                ),
                        )
                        .child(self.render_prompt_buttons(cx, prompt)),
                )
                .into_any_element(),
        )
    }

    /// The prompt's two buttons.
    fn render_prompt_buttons(&self, cx: &mut Context<Self>, prompt: &ChannelPrompt) -> AnyElement {
        let language = self.language;
        let is_key = prompt.channel_id.is_none();

        div()
            .flex()
            .justify_end()
            .gap_3()
            .child(
                div()
                    .id("channel-password-cancel")
                    .h(px(CONTROL_HEIGHT))
                    .px(px(12.))
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(HAIRLINE))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.password_prompt = None;
                            cx.notify();
                        }),
                    )
                    .child(i18n::cancel(language)),
            )
            .child(
                div()
                    .id("channel-password-enter")
                    .h(px(CONTROL_HEIGHT))
                    .px(px(12.))
                    .rounded_md()
                    .bg(rgb(SELECTED))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.submit_channel_password(cx)),
                    )
                    .child(if is_key {
                        i18n::privilege_key_title(language)
                    } else {
                        i18n::enter_channel(language)
                    }),
            )
            .into_any_element()
    }
}
