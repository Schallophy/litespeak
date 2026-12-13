//! How the connection log stamps a line.
//!
//! The log used to count seconds from the moment the connection started: the
//! first line was always `0.0s` and the numbers meant "how long the connection
//! has been up". A log is read against a clock and next to other logs, so the
//! stamp is the local time the line was written.

use crate::log_pane::stamp;

/// A window needs a view; this test only needs its text system.
struct Blank;

impl gpui::Render for Blank {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div()
    }
}

/// The stamp is a clock reading: hours, minutes and seconds, zero-padded.
#[test]
fn a_line_is_stamped_with_the_clock() {
    let midnight = time::OffsetDateTime::from_unix_timestamp(0).expect("the epoch");
    assert_eq!(stamp(midnight), "00:00:00");

    // 1970-01-01 01:02:03 UTC — every field needs its leading zero.
    let odd = time::OffsetDateTime::from_unix_timestamp(3723).expect("a timestamp");
    assert_eq!(stamp(odd), "01:02:03");
}

/// The stamp does not carry the sub-second part the old stopwatch showed.
#[test]
fn a_line_is_not_stamped_to_tenths() {
    let at = time::OffsetDateTime::from_unix_timestamp(0)
        .expect("the epoch")
        .replace_nanosecond(123_456_789)
        .expect("a nanosecond");
    assert_eq!(stamp(at), "00:00:00");
}

/// The two halves of a line meet at the middle of their ink, not at their
/// baselines.
///
/// A twelve point stamp and a fourteen point message put their ink centres at
/// different heights above a shared baseline, so a baseline-aligned row still
/// reads as if the stamp floats above the line.
#[gpui::test]
fn the_stamp_meets_the_message_at_its_ink_centre(cx: &mut gpui::TestAppContext) {
    use crate::log_pane::{MESSAGE_FONT, STAMP_FONT, stamp_shift};
    use crate::typography::{line_baseline_offset, measure};
    use gpui::{AppContext as _, px, size};

    let window = cx.open_window(size(px(400.), px(300.)), |_, _| Blank);
    cx.update_window(window.into(), |_, window, _| {
        let shift = stamp_shift(window);
        let stamp = measure(window, "0", STAMP_FONT).expect("the stamp font did not measure");
        let message = measure(window, "x", MESSAGE_FONT).expect("the message font did not measure");
        let stamp_centre =
            line_baseline_offset(window, "0", STAMP_FONT) - stamp.ink_center_from_baseline + shift;
        let message_centre =
            line_baseline_offset(window, "x", MESSAGE_FONT) - message.ink_center_from_baseline;

        assert!(
            (stamp_centre - message_centre).abs() < 0.5,
            "the two centres are {:.2} apart after a shift of {shift:.2}",
            stamp_centre - message_centre
        );
        assert!(
            shift > 0.5,
            "the stamp was not moved, so the sizes must have met already: {shift}"
        );
    })
    .expect("the window went away");
}
