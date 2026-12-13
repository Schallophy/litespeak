//! A member's avatar: initials on a colour derived from the name.
//!
//! Real avatars are server files or myTeamSpeak pictures, and fetching them is
//! a feature of its own. What the shell can always do is give the same person
//! the same colour and the same initials for as long as the window is open —
//! no server data, no download, and the same picture the Android shell draws.
//!
//! A talking member's circle carries a ring; an away member's is dimmed.

use gpui::{IntoElement, div, prelude::*, px, rgb};

use crate::theme::*;

/// The colours initials can land on.
///
/// Saturated enough for white text and close in weight to each other, so no
/// member reads as more important than another.
const PALETTE: [u32; 7] = [
    0x3E7CB1, 0x5B8C5A, 0x9C6B3F, 0x7A5FA8, 0xB05A6D, 0x3F8C8C, 0x8A7B3F,
];

/// One member's avatar, at the given size.
pub(crate) fn avatar(name: &str, talking: bool, away: bool, size: f32) -> impl IntoElement {
    let colour = PALETTE[palette_index(name)];
    // An away member is drawn back, the way the member list dims the name.
    let fill = rgb(colour).opacity(if away { 0.45 } else { 0.9 });

    div()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(fill)
        .when(talking, |this| this.border_2().border_color(rgb(SUCCESS)))
        .child(
            div()
                .text_size(px(size * 0.4))
                .text_color(rgb(0xFFFFFF))
                .child(initials(name)),
        )
}

/// Which colour a name takes.
///
/// FNV-1a rather than the standard hasher: the value has to be the same on
/// every run and every build, or a member changes colour when the shell is
/// restarted.
fn palette_index(name: &str) -> usize {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash % PALETTE.len() as u64) as usize
}

/// The letters drawn on the circle.
///
/// A CJK name is one character per word, so one reads better than two at this
/// size; a Latin name takes its first two.
fn initials(name: &str) -> String {
    let trimmed = name.trim();
    let Some(first) = trimmed.chars().next() else {
        return "?".to_string();
    };
    let take = if first as u32 > 0x2E80 { 1 } else { 2 };
    trimmed
        .chars()
        .take(take)
        .collect::<String>()
        .to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_name_always_gets_the_same_colour() {
        assert_eq!(palette_index("Alice"), palette_index("Alice"));
    }

    #[test]
    fn the_colour_stays_inside_the_palette() {
        for name in ["Alice", "Bob", "名字", "", "a-very-long-name"] {
            assert!(palette_index(name) < PALETTE.len());
        }
    }

    #[test]
    fn a_latin_name_takes_two_letters() {
        assert_eq!(initials("Alice"), "AL");
        assert_eq!(initials("bob"), "BO");
    }

    #[test]
    fn a_cjk_name_takes_one_character() {
        assert_eq!(initials("名字"), "名");
        assert_eq!(initials("姓"), "姓");
    }

    #[test]
    fn an_empty_name_gets_a_placeholder() {
        assert_eq!(initials(""), "?");
        assert_eq!(initials("   "), "?");
    }
}
