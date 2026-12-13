//! A member's avatar, or the picture that stands in for one.
//!
//! Real avatars are server files or myTeamSpeak pictures, and fetching them is
//! a feature of its own. Until then one placeholder is drawn: a silhouette on
//! a disc faintly tinted from the name. The tint is a whisper — a few percent
//! over the sidebar — because a placeholder should sit in the row, not compete
//! with the controls beside it.
//!
//! A talking member's circle carries a ring; an away member's is dimmed.

use gpui::{IntoElement, div, prelude::*, px, rgb};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable};

use crate::theme::*;

/// The colours the placeholder can land on.
///
/// Saturated enough for a white silhouette and close in weight to each other,
/// so no member reads as more important than another.
const PALETTE: [u32; 7] = [
    0x3E7CB1, 0x5B8C5A, 0x9C6B3F, 0x7A5FA8, 0xB05A6D, 0x3F8C8C, 0x8A7B3F,
];

/// One member's avatar, at the given size.
pub(crate) fn avatar(name: &str, talking: bool, away: bool, size: f32) -> impl IntoElement {
    let colour = PALETTE[palette_index(name)];
    // Barely there on purpose: enough that two members differ at a glance,
    // far too little to pull the eye off what the row is for.
    let fill = rgb(colour).opacity(if away { 0.10 } else { 0.18 });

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
            Icon::new(IconName::UserRound)
                .with_size(px(size * 0.6))
                .text_color(rgb(MUTED)),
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

    /// Different people have to be able to land on different colours, or the
    /// placeholder stops telling them apart at all.
    #[test]
    fn different_names_do_not_all_land_on_one_colour() {
        let colours: std::collections::BTreeSet<usize> = ["Alice", "Bob", "Carol", "Dave", "Erin"]
            .iter()
            .map(|name| palette_index(name))
            .collect();
        assert!(colours.len() > 1, "every name landed on the same colour");
    }
}
