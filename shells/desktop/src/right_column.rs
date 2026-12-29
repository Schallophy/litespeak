//! The right column shows conversations or the settings page.

use gpui::{Context, Div, MouseButton, Window, div, prelude::*, px, rgb};

use crate::app::Desktop;
use crate::i18n;
use crate::theme::*;

impl Desktop {
    pub(crate) fn render_right_column(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        div()
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .pt(px(HEADER_HEIGHT))
            .debug_selector(|| "right-column".to_string())
            .child(self.render_chat(window, cx).flex_1().min_h_0())
    }

    pub(crate) fn delivery_notice(&self, cx: &mut Context<Self>) -> Option<Div> {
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
}
