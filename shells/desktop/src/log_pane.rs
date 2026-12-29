//! Rows for connection events inside the server conversation.

use gpui::{App, Div, SharedString, StyledText, Window, div, prelude::*, px, rgb, rgba};
use gpui_kit::component::Theme;

use crate::i18n::Language;
use crate::session::{LogEntry, LogKind, LogLevel};
use crate::theme::*;

pub(crate) fn render_entry(
    entry: &LogEntry,
    language: Language,
    window: &Window,
    shift: f32,
    debug: bool,
    cx: &App,
) -> Div {
    let time = stamp(entry.at);
    let stamp_ink = debug.then(|| ink_of(window, &time, STAMP_FONT)).flatten();
    if let LogKind::ServerGreeting(source) = &entry.kind {
        return render_greeting(
            time,
            source,
            shift,
            stamp_ink,
            Theme::global(cx).mono_font_family.clone(),
        )
        .debug_selector(|| "server-log-entry".to_string());
    }
    let text = entry.kind.text(language);
    let color = match entry.kind.level() {
        LogLevel::Info => MUTED,
        LogLevel::Success => SUCCESS,
        LogLevel::Error => DANGER,
    };
    let message_ink = debug.then(|| ink_of(window, &text, MESSAGE_FONT)).flatten();
    log_row(time, text, color, shift, stamp_ink, message_ink)
        .debug_selector(|| "server-log-entry".to_string())
}

fn render_greeting(
    time: String,
    source: &str,
    shift: f32,
    stamp_ink: Option<Ink>,
    mono_font: SharedString,
) -> Div {
    const LINE_HEIGHT: f32 = 16.;
    let (message, highlights) = crate::greeting::parse(source);
    let body = |text: StyledText| {
        div()
            .line_height(px(LINE_HEIGHT))
            .font_family(mono_font.clone())
            .child(text)
    };
    let first_end = message.find('\n').unwrap_or(message.len());
    let first_highlights = highlights.iter().filter_map(|(range, style)| {
        (range.start < first_end).then(|| (range.start..range.end.min(first_end), *style))
    });
    let first = StyledText::new(message[..first_end].to_owned()).with_highlights(first_highlights);
    let continuation = message.get(first_end + 1..).map(|rest| {
        let offset = first_end + 1;
        let highlights = highlights.iter().filter_map(|(range, style)| {
            (range.end > offset).then(|| {
                (
                    range.start.saturating_sub(offset)..range.end - offset,
                    *style,
                )
            })
        });
        body(StyledText::new(rest.to_owned()).with_highlights(highlights))
            .min_h(px(LINE_HEIGHT))
            .debug_selector(|| "server-greeting-continuation".to_string())
    });

    div()
        .flex()
        .flex_col()
        .pl(px(STAMP_LEFT))
        .pr(px(24.))
        .py(px(ROW_PAD_Y))
        .text_sm()
        .text_color(rgb(0x11de4d))
        .child(
            div()
                .relative()
                .min_h(px(LINE_HEIGHT))
                .child(
                    render_stamp(time, shift, stamp_ink)
                        .absolute()
                        .left_0()
                        .debug_selector(|| "server-greeting-stamp".to_string()),
                )
                .child(body(first).pl(px(STAMP_WIDTH)).ml_2()),
        )
        .children(continuation)
}

pub(crate) fn alignment_guides(window: &Window) -> Div {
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
            render_stamp(stamp, stamp_shift, stamp_ink)
                .debug_selector(|| "server-log-stamp".to_string()),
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

fn render_stamp(stamp: String, shift: f32, stamp_ink: Option<Ink>) -> Div {
    div()
        .w(px(STAMP_WIDTH))
        .flex_none()
        .flex()
        .justify_end()
        .text_xs()
        .text_color(rgb(MUTED))
        .font_features(tabular())
        // Align the smaller timestamp's ink centre with the message.
        .relative()
        .top(px(shift))
        .child(stamp)
        .children(stamp_ink.map(|ink| {
            div()
                .absolute()
                .top(px(ink.top))
                .right(px(0.))
                .w(px(ink.width))
                .h(px(ink.height))
                .border_1()
                .border_color(rgba(STAMP_INK_BOX))
        }))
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
