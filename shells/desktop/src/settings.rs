//! Settings page shown in the right column.

use gpui::{Context, Div, MouseButton, div, prelude::*, px, rgb};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable;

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
        let chevron = Icon::new(if self.language_dropdown_open {
            IconName::ChevronUp
        } else {
            IconName::ChevronDown
        })
        .with_size(px(12.))
        .text_color(rgb(MUTED));

        div()
            .flex_1()
            // The column is the one that gives way when the window is too
            // narrow: it may shrink below its comfortable width. The tree
            // beside it keeps its own minimum, and the layout gives the
            // column whatever the tree leaves over.
            .min_w(px(0.))
            .h_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .pt(px(SETTINGS_PAD))
            .px(px(SETTINGS_PAD))
            .pb(px(SETTINGS_PAD))
            .debug_selector(|| "right-column".to_string())
            .child(
                div().h(px(SETTINGS_TITLE_H)).flex().items_center().child(
                    div()
                        .text_lg()
                        .text_color(rgb(TEXT))
                        .child(i18n::settings_title(language)),
                ),
            )
            .child(
                div()
                    .mt(px(SETTINGS_GAP))
                    .flex()
                    .flex_wrap()
                    .gap(px(SETTINGS_GAP))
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
                            // The control takes what the column has and gives
                            // the rest back; below its own minimum the label
                            // above it wraps onto its own line instead, so the
                            // pair never overlaps.
                            .flex_1()
                            .min_w(px(140.))
                            .max_w(px(COMBO_WIDTH))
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
                            .child(div().flex_1().min_w(px(0.)).truncate().child(current))
                            .child(chevron),
                    ),
            )
    }
}
