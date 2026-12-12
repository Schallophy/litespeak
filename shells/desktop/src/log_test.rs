//! How the connection log stamps a line.
//!
//! The log used to count seconds from the moment the connection started: the
//! first line was always `0.0s` and the numbers meant "how long the connection
//! has been up". A log is read against a clock and next to other logs, so the
//! stamp is the local time the line was written.

use crate::log_pane::stamp;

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
