//! A member's avatar, or the picture that stands in for one.
//!
//! A real avatar is a file on the server, fetched by [`crate::avatars`]; when
//! there is one it is drawn as a picture. Otherwise a placeholder is: a
//! silhouette on a neutral disc, the same for everyone. A placeholder should
//! sit in the row and say "no picture yet", not carry a colour of its own.
//!
//! Neither says anything about what the member is doing: the state lives in the
//! dot beside the avatar, so the picture stays a picture.

use std::path::Path;

use gpui::{IntoElement, ObjectFit, div, img, prelude::*, px, rgb};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable};

use crate::theme::*;

/// How much white the placeholder disc carries over the row behind it.
///
/// An opacity rather than a fixed grey so the disc stays visible on a hovered
/// row: painted on top of the hover colour it is still a shade lighter, where a
/// fixed grey would disappear into it.
const DISC: f32 = 0.08;

/// One member's avatar, at the given size.
///
/// `picture` is the file the shell downloaded; without one the placeholder is
/// drawn.
pub(crate) fn avatar(picture: Option<&Path>, size: f32) -> impl IntoElement {
    match picture {
        Some(picture) => div()
            .flex_none()
            .w(px(size))
            .h(px(size))
            .rounded_full()
            .overflow_hidden()
            .child(
                img(picture.to_path_buf())
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element(),
        None => placeholder(size).into_any_element(),
    }
}

/// The picture drawn when a member has none.
fn placeholder(size: f32) -> impl IntoElement {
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
