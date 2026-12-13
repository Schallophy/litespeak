//! The right-column connection log: connection lifecycle and failures.

use gpui::{Context, Div, div, prelude::*, px, rgb};
use gpui_kit::component::scroll::Scrollbar;

use crate::app::Desktop;
use crate::i18n;
use crate::session::LogLevel;
use crate::theme::*;

impl Desktop {
    pub(crate) fn render_connection_log(&mut self, _cx: &mut Context<Self>) -> Div {
        let (language, address, entries, revision) = match &self.connection {
            Some(connection) => (
                self.language,
                connection.address.clone(),
                connection
                    .log
                    .iter()
                    .map(|entry| (entry.at, entry.kind.text(self.language), entry.kind.level()))
                    .collect::<Vec<_>>(),
                connection.log_revision,
            ),
            None => {
                return div()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .bg(rgb(BG))
                    .debug_selector(|| "right-column".to_string());
            }
        };

        if revision != self.seen_log_revision {
            self.seen_log_revision = revision;
            self.log_scroll.scroll_to_bottom();
        }

        let mut rows = div().flex().flex_col().py(px(6.));
        for (index, (at, text, level)) in entries.iter().enumerate() {
            // A connection can stay up past midnight; the clock alone does not
            // say which day a line belongs to then.
            if index == 0 || entries[index - 1].0.date() != at.date() {
                rows = rows.child(crate::day_line::day_line("log-day", *at));
            }
            let color = match level {
                LogLevel::Info => MUTED,
                LogLevel::Success => SUCCESS,
                LogLevel::Error => DANGER,
            };
            rows = rows.child(log_row(stamp(*at), text.clone(), color));
        }

        div()
            // The panel group owns the column's width; this fills it. The
            // column already clears the window header above the tab row, so
            // this pane starts where the tabs end — the header padding used
            // to be here as well, when the log was the window's own child, and
            // leaving it in pushed the log a whole header-height down.
            .size_full()
            .bg(rgb(BG))
            .debug_selector(|| "right-column".to_string())
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(40.))
                    .debug_selector(|| "log-header".to_string())
                    .px(px(16.))
                    .border_b_1()
                    .border_color(rgb(HAIRLINE))
                    .child(
                        div()
                            .flex_none()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(i18n::connection_log_title(language)),
                    )
                    .child(
                        div().flex_1().min_w(px(0.)).flex().justify_end().child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(address),
                        ),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .child(
                        div()
                            .id("connection-log")
                            .size_full()
                            .track_scroll(&self.log_scroll)
                            .overflow_y_scroll()
                            .child(rows),
                    )
                    .child(Scrollbar::vertical(&self.log_scroll)),
            )
    }
}

/// The time of an entry, as the clock reads it.
///
/// Hours, minutes and seconds, 24-hour, in every language: a log line is a
/// reading off the clock, and `12:04:05` is the same reading everywhere.
pub(crate) fn stamp(at: time::OffsetDateTime) -> String {
    format!("{:02}:{:02}:{:02}", at.hour(), at.minute(), at.second())
}

fn log_row(stamp: String, text: String, color: u32) -> Div {
    div()
        .flex()
        .items_start()
        .gap_2()
        .pl(px(16.))
        .pr(px(24.))
        .py(px(4.))
        .child(
            // The timestamp keeps its width so the messages stay aligned in a
            // column; it is the one thing in the row that must not reflow.
            //
            // It is right-aligned inside that width. Left-aligned, a short
            // stamp like `0.0s` left twenty points of its box empty and the
            // gap before the message read as twice the one the row asks for.
            div()
                .w(px(56.))
                .flex_none()
                .flex()
                .justify_end()
                .text_xs()
                .text_color(rgb(MUTED))
                .child(stamp),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_sm()
                .text_color(rgb(color))
                .child(text),
        )
}
