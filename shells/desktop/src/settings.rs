//! Settings page shown in the right column.

use gpui::{Context, Div, MouseButton, div, prelude::*, px, rgb, svg};

use crate::app::Desktop;
use crate::i18n::{self, Language};
use crate::theme::*;

impl Desktop {
    pub(crate) fn render_settings(&self, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let current = match language {
            Language::ZhHans => "简体中文",
            Language::En => "English",
        };
        let chevron = svg()
            .path(if self.language_dropdown_open {
                "chevron-up.svg"
            } else {
                "chevron-down.svg"
            })
            .w(px(10.))
            .h(px(10.))
            .text_color(rgb(MUTED));

        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .pt(px(SETTINGS_PAD))
            .px(px(SETTINGS_PAD))
            .pb(px(SETTINGS_PAD))
            .child(
                div()
                    .h(px(SETTINGS_TITLE_H))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_lg()
                            .text_color(rgb(TEXT))
                            .child(i18n::settings_title(language)),
                    )
                    .child(
                        div()
                            .id("settings-close")
                            .cursor_pointer()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_md()
                            .text_lg()
                            .text_color(rgb(MUTED))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_settings = false;
                                cx.notify();
                            }))
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .mt(px(SETTINGS_GAP))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .h(px(SETTINGS_LABEL_H))
                            .flex()
                            .items_center()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(i18n::language_label(language)),
                    )
                    .child(
                        div()
                            .id("language-combo")
                            .h(px(CONTROL_HEIGHT))
                            .w(px(COMBO_WIDTH))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .rounded_md()
                            .bg(rgb(INPUT))
                            .border_1()
                            .border_color(rgb(HAIRLINE))
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.language_dropdown_open = !this.language_dropdown_open;
                                    cx.notify();
                                }),
                            )
                            .child(current)
                            .child(chevron),
                    ),
            )
    }
}
