//! The line that marks a day in a list of events.
//!
//! The connection log and the chat both stamp their lines with a clock time
//! and nothing else — `14:02` says when within the day, not which day. A
//! session can outlast midnight, so both lists mark the day where it changes
//! rather than repeating a date on every line.

use gpui::{IntoElement, div, prelude::*, px, rgb};

use crate::theme::*;

/// A centred date, drawn where a list crosses into a new day.
///
/// `prefix` keeps the element ids of the two lists apart: the same date can
/// appear in both.
pub(crate) fn day_line(prefix: &'static str, at: time::OffsetDateTime) -> impl IntoElement {
    div()
        .id((prefix, at.date().to_julian_day() as usize))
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
