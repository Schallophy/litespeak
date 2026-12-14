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
            .when(tab == RightTab::Chat, |el| {
                el.children(self.delivery_notice(cx))
            })
            .child(
                match tab {
                    RightTab::Chat => self.render_chat(cx),
                    RightTab::Log => self.render_connection_log(window, cx),
                }
                .flex_1()
                .min_h(px(0.)),
            )
    }

    fn delivery_notice(&self, cx: &mut Context<Self>) -> Option<Div> {
        let connection = self.connection.as_ref()?;
        let outgoing = connection.outgoing.as_ref().filter(|m| m.failed)?;
        let retry = connection.is_connected()
            && !connection.ended
            && connection
                .recipient(self.chat_scope, self.chat_peer)
                .as_ref()
                == Some(&outgoing.recipient);
        let action = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_color(rgb(TEXT))
                .hover(|el| el.bg(rgb(HOVER)))
                .child(label)
        };
        Some(
            div()
                .flex()
                .items_center()
                .px_3()
                .gap_1()
                .text_sm()
                .text_color(rgb(DANGER))
                .child(div().flex_1().min_w(px(0.)).truncate().child(format!(
                    "{} · {}",
                    i18n::recover_message(self.language),
                    outgoing.text
                )))
                .child(
                    action("copy-failed", i18n::chat_copy(self.language)).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if let Some(m) =
                                this.connection.as_ref().and_then(|c| c.outgoing.as_ref())
                            {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    m.text.clone(),
                                ));
                            }
                        }),
                    ),
                )
                .when(retry, |el| {
                    el.child(
                        action("retry-send", i18n::retry(self.language)).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                let Some(c) = this.connection.as_mut() else {
                                    return;
                                };
                                let Some(m) = c.outgoing.as_ref() else { return };
                                if m.failed
                                    && c.is_connected()
                                    && !c.ended
                                    && c.recipient(this.chat_scope, this.chat_peer).as_ref()
                                        == Some(&m.recipient)
                                {
                                    c.send_chat(m.recipient.clone(), m.text.clone());
                                    cx.notify();
                                }
                            }),
                        ),
                    )
                })
                .child(
                    action("dismiss-failed", i18n::cancel(self.language)).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if let Some(c) = this.connection.as_mut() {
                                c.outgoing.take_if(|m| m.failed);
                                cx.notify();
                            }
                        }),
                    ),
                ),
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
