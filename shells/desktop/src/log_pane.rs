//! The right-column connection log: connection lifecycle and failures.

use gpui::{Context, Div, Window, div, prelude::*, px, rgb, rgba};
use gpui_kit::component::scroll::Scrollbar;

use crate::app::Desktop;
use crate::session::LogLevel;
use crate::theme::*;

impl Desktop {
    pub(crate) fn render_connection_log(
        &mut self,
        window: &Window,
        _cx: &mut Context<Self>,
    ) -> Div {
        let (entries, revision) = match &self.connection {
            Some(connection) => (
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

        // Measured once for the whole pane: the shift depends on the two font
        // sizes and the font, not on the line.
        let stamp_shift = stamp_shift(window);
        let debug = self.show_alignment_debug;
        let mut rows = div()
            .flex()
            .flex_col()
            .py(px(6.))
            .debug_selector(|| "log-rows".to_string());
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
            let stamp_text = stamp(*at);
            // Only measured when the overlay is on: a shaped line per half of
            // a row is not worth paying for in a live log.
            let stamp_ink = debug
                .then(|| ink_of(window, &stamp_text, STAMP_FONT))
                .flatten();
            let message_ink = debug.then(|| ink_of(window, text, MESSAGE_FONT)).flatten();
            rows = rows.child(log_row(
                stamp_text,
                text.clone(),
                color,
                stamp_shift,
                stamp_ink,
                message_ink,
            ));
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
            .relative()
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
            .children(debug.then(|| {
                // The stamp's left, middle and right, down the whole log.
                // Whether every stamp shares the column is easier to see
                // against lines than by comparing rows by eye; they sit on the
                // text, not on the column, because the text is narrower than
                // the column it is aligned in.
                let right = STAMP_LEFT + STAMP_WIDTH;
                let width = stamp_advance(window).unwrap_or(STAMP_WIDTH);
                let left = right - width;
                let mut lines = div().absolute().top_0().left_0().size_full();
                for (x, colour) in [
                    (left, STAMP_LEFT_LINE),
                    (left + width / 2., STAMP_MIDDLE_LINE),
                    (right, STAMP_RIGHT_LINE),
                ] {
                    lines = lines.child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(x))
                            .w(px(1.))
                            .h_full()
                            .bg(rgba(colour)),
                    );
                }
                lines
            }))
    }
}

/// The alignment overlay's boxes: the stamp's ink in cyan, the message's in
/// orange, the same cyans and oranges the header's overlay uses.
const STAMP_INK_BOX: u32 = 0x66CCFFCC;
const MESSAGE_INK_BOX: u32 = 0xFF8C42CC;

/// The overlay's centre lines: the stamp's in cyan, the message's in the red
/// the header already uses for its centre line.
const STAMP_INK_LINE: u32 = 0x66CCFFCC;
const MESSAGE_INK_LINE: u32 = 0xFF4444CC;

/// The width of a stamp, set the way the view sets it.
///
/// All stamps are eight characters in tabular figures, so one sample is enough
/// and every row lines up on it.
fn stamp_advance(window: &Window) -> Option<f32> {
    crate::typography::measure_with_features(window, "00:00:00", STAMP_FONT, tabular())
        .map(|metrics| metrics.width)
}

/// Digits of equal advance, so a column of clock readings lines up on both
/// sides. The system font has proportional figures by default, which leaves
/// the left edge of a right-aligned column ragged.
fn tabular() -> gpui::FontFeatures {
    gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)]))
}

/// The row's vertical padding, in the units the centre lines are measured in.
const ROW_PAD_Y: f32 = 4.;

/// The width the stamp is given, so messages line up in a column.
const STAMP_WIDTH: f32 = 56.;

/// Where that column starts inside a row.
const STAMP_LEFT: f32 = 16.;

/// The stamp column's three guide lines, for the alignment overlay.
const STAMP_LEFT_LINE: u32 = 0x66CCFFCC;
const STAMP_MIDDLE_LINE: u32 = 0xFF66CCCC;
const STAMP_RIGHT_LINE: u32 = 0xFFCC66CC;

/// The sizes the two halves of a log line are set in.
pub(crate) const STAMP_FONT: f32 = 12.;
pub(crate) const MESSAGE_FONT: f32 = 14.;

/// How far the stamp has to move so its ink centre sits on the message's.
///
/// Both are text elements, so their tops are what the row aligns. The ink of a
/// twelve point stamp and of a fourteen point message have their centres at
/// different heights above the baseline; without this the stamp reads high
/// even when the baselines agree.
pub(crate) fn stamp_shift(window: &Window) -> f32 {
    let (Some(stamp), Some(message)) = (
        crate::typography::measure(window, "0", STAMP_FONT),
        crate::typography::measure(window, "x", MESSAGE_FONT),
    ) else {
        return 0.;
    };
    let stamp_baseline = crate::typography::line_baseline_offset(window, "0", STAMP_FONT);
    let message_baseline = crate::typography::line_baseline_offset(window, "x", MESSAGE_FONT);
    let stamp_centre = stamp_baseline - stamp.ink_center_from_baseline;
    let message_centre = message_baseline - message.ink_center_from_baseline;
    message_centre - stamp_centre
}

/// The time of an entry, as the clock reads it.
///
/// Hours, minutes and seconds, 24-hour, in every language: a log line is a
/// reading off the clock, and `12:04:05` is the same reading everywhere.
pub(crate) fn stamp(at: time::OffsetDateTime) -> String {
    format!("{:02}:{:02}:{:02}", at.hour(), at.minute(), at.second())
}

fn log_row(
    stamp: String,
    text: String,
    color: u32,
    stamp_shift: f32,
    stamp_ink: Option<Ink>,
    message_ink: Option<Ink>,
) -> Div {
    div()
        .flex()
        .items_start()
        .gap_2()
        .pl(px(STAMP_LEFT))
        .pr(px(24.))
        .py(px(ROW_PAD_Y))
        // The centre lines are measured from the row's own top, so the row has
        // to be the box they are placed in.
        .relative()
        .child(
            // The timestamp keeps its width so the messages stay aligned in a
            // column; it is the one thing in the row that must not reflow.
            //
            // It is right-aligned inside that width. Left-aligned, a short
            // stamp like `0.0s` left twenty points of its box empty and the
            // gap before the message read as twice the one the row asks for.
            div()
                .w(px(STAMP_WIDTH))
                .flex_none()
                .flex()
                .justify_end()
                .text_xs()
                .text_color(rgb(MUTED))
                // Tabular figures: the eight characters of a clock make the
                // same advance every time, so the column's left edge is as
                // straight as its right one.
                .font_features(tabular())
                // The ink centre of a smaller stamp sits lower above the
                // baseline than a larger message's, so it is moved down by the
                // difference. Baselines alone line up the wrong part of the two
                // sizes.
                .relative()
                .top(px(stamp_shift))
                .child(stamp)
                .children(stamp_ink.map(|ink| {
                    // Right-aligned like the stamp itself, so the box lands on
                    // the ink rather than on the empty part of the width.
                    div()
                        .absolute()
                        .top(px(ink.top))
                        .right(px(0.))
                        .w(px(ink.width))
                        .h(px(ink.height))
                        .border_1()
                        .border_color(rgba(STAMP_INK_BOX))
                })),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_sm()
                .text_color(rgb(color))
                .child(text)
                .children(message_ink.map(|ink| {
                    div()
                        .absolute()
                        .top(px(ink.top))
                        .left(px(0.))
                        .w(px(ink.width))
                        .h(px(ink.height))
                        .border_1()
                        .border_color(rgba(MESSAGE_INK_BOX))
                })),
        )
        // One line through the middle of each ink, across the whole row. When
        // the stamp sits on the message's centre the two lines are the same
        // line; when they do not, there are two and the gap shows which moved.
        .children(
            message_ink
                .map(|ink| ink.centre_from_top() + ROW_PAD_Y)
                .map(|top| row_line(top, MESSAGE_INK_LINE)),
        )
        .children(
            stamp_ink
                .map(|ink| ink.centre_from_top() + stamp_shift + ROW_PAD_Y)
                .map(|top| stamp_line(top, STAMP_INK_LINE)),
        )
}

/// A horizontal line across the whole row, at `top`.
fn row_line(top: f32, colour: u32) -> Div {
    div()
        .absolute()
        .top(px(top))
        .left(px(STAMP_LEFT))
        .right(px(24.))
        .h(px(1.))
        .bg(rgba(colour))
}

/// A horizontal line over the stamp's column, at `top`.
///
/// Only the stamp's column: the message's line already crosses the row, so a
/// second full-width line would hide under it and leave nothing to compare
/// when the two agree.
fn stamp_line(top: f32, colour: u32) -> Div {
    div()
        .absolute()
        .top(px(top))
        .left(px(STAMP_LEFT))
        .w(px(STAMP_WIDTH))
        .h(px(1.))
        .bg(rgba(colour))
}

/// The line's drawn ink, for the alignment overlay.
///
/// `top` is where the ink starts below the text element's top edge, which is
/// what the overlay has to place a box against.
#[derive(Clone, Copy, Debug)]
struct Ink {
    top: f32,
    width: f32,
    height: f32,
}

impl Ink {
    fn centre_from_top(self) -> f32 {
        self.top + self.height / 2.
    }
}

fn ink_of(window: &Window, text: &str, size: f32) -> Option<Ink> {
    let metrics = crate::typography::measure(window, text, size)?;
    let baseline = crate::typography::line_baseline_offset(window, text, size);
    Some(Ink {
        top: metrics.ink_top_from_line_top(baseline),
        width: metrics.width,
        height: metrics.ink_height,
    })
}
