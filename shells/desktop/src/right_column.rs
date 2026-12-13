//! The right column: the chat and the connection log, one at a time.
//!
//! Both are worth having on screen, so they are tabs rather than one
//! replacing the other. The chat is what the user is there for; the log is
//! what they read when something went wrong.
//!
//! The settings page replaces the column entirely — it is a page, not a
//! pane, and it has its own way out.

use gpui::{Context, Div, MouseButton, Window, div, prelude::*, px, rgb};

use crate::app::{Desktop, RightTab};
use crate::i18n::{self, Language};
use crate::theme::*;

/// How tall the tab row is.
const TAB_HEIGHT: f32 = 40.;

impl Desktop {
    /// The right column.
    pub(crate) fn render_right_column(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let tab = self.right_tab;

        div()
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .pt(px(HEADER_HEIGHT))
            .debug_selector(|| "right-column".to_string())
            .child(self.render_tab_row(cx, tab, language))
            .child(
                match tab {
                    RightTab::Chat => self.render_chat(cx),
                    RightTab::Log => self.render_connection_log(window, cx),
                }
                .flex_1()
                .min_h(px(0.)),
            )
    }

    /// The row that picks which pane the column shows.
    fn render_tab_row(&mut self, cx: &mut Context<Self>, tab: RightTab, language: Language) -> Div {
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(TAB_HEIGHT))
            .px(px(16.))
            .debug_selector(|| "right-tabs".to_string())
            .border_b_1()
            .border_color(rgb(HAIRLINE))
            .child(self.render_tab(cx, RightTab::Chat, tab, i18n::tab_chat(language)))
            .child(self.render_tab(cx, RightTab::Log, tab, i18n::tab_log(language)))
    }

    /// One tab.
    fn render_tab(
        &mut self,
        cx: &mut Context<Self>,
        candidate: RightTab,
        current: RightTab,
        label: &'static str,
    ) -> impl IntoElement {
        let selected = candidate == current;
        div()
            .id(format!("right-tab-{label}"))
            .px(px(10.))
            .py(px(4.))
            .rounded_md()
            .cursor_pointer()
            .text_sm()
            .text_color(if selected { rgb(TEXT) } else { rgb(MUTED) })
            .when(selected, |this| this.bg(rgb(SELECTED)))
            .hover(|this| this.bg(rgb(HOVER)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.right_tab = candidate;
                    cx.notify();
                }),
            )
            .child(label)
            .into_any_element()
    }
}
