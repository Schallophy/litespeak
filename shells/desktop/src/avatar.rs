//! A member's avatar, or the picture that stands in for one.
//!
//! Real avatars are server files or myTeamSpeak pictures, and fetching them is
//! a feature of its own. Until then one placeholder is drawn: a silhouette on a
//! neutral disc, the same for everyone. A placeholder should sit in the row and
//! say "no picture yet", not carry a colour of its own — a hash of the nickname
//! is not information about the member, and two names landing on the same
//! colour only looks like a second style.
//!
//! The placeholder says nothing about what the member is doing either: the
//! state lives in the dot beside it, so the picture stays a picture.

use gpui::{IntoElement, div, prelude::*, px, rgb};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable};

use crate::theme::*;

/// How much white the disc carries over the row behind it.
///
/// An opacity rather than a fixed grey so the disc stays visible on a hovered
/// row: painted on top of the hover colour it is still a shade lighter, where a
/// fixed grey would disappear into it.
const DISC: f32 = 0.08;

/// One member's avatar, at the given size.
pub(crate) fn avatar(size: f32) -> impl IntoElement {
    div()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(0xFFFFFF).opacity(DISC))
        .child(
            Icon::new(IconName::UserRound)
                .with_size(px(size * 0.6))
                .text_color(rgb(MUTED)),
        )
}
