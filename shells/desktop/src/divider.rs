//! How the divider between the two columns is drawn.
//!
//! GPUI Kit's own divider grows a pill under the pointer: a short, bright
//! bar that says "this is a handle". The shell does not want that. The
//! divider is a hairline like any other, and a bright bar standing in the
//! middle of the window is louder than the thing it points at.
//!
//! So the divider is drawn here: a hairline that brightens when the pointer
//! is on it, and nothing else. The hit area, the cursor and the drag stay
//! with the handle — only the paint is ours.

use std::rc::Rc;

use gpui::{AnyElement, App, Axis, IntoElement, Styled, Window, div, prelude::*, px, rgba};
use gpui_kit::base::{ResizeHandleContext, ResizeHandleRenderer, ResizeHandleState};

use crate::theme::{DIVIDER_ACTIVE, DIVIDER_HOVER, HAIRLINE};

/// The divider between the columns.
///
/// A hairline, and nothing else. The pointer still gets the handle's own hit
/// area and cursor, so the divider is as easy to grab as before; it just
/// does not grow a pill to say so.
pub(crate) fn divider_appearance() -> ResizeHandleRenderer {
    Rc::new(
        |handle: &ResizeHandleContext, _window: &mut Window, _cx: &mut App| {
            Some(render_divider(handle))
        },
    )
}

/// The hairline itself.
fn render_divider(handle: &ResizeHandleContext) -> AnyElement {
    // The line answers the pointer by brightening rather than by growing,
    // so the divider's width never changes and the columns on either side
    // stay where they are.
    let color = match handle.state() {
        ResizeHandleState::Idle => HAIRLINE,
        ResizeHandleState::Hovered => DIVIDER_HOVER,
        ResizeHandleState::Pressed | ResizeHandleState::Dragging => DIVIDER_ACTIVE,
    };

    div()
        // The line fills the handle's content area exactly, so it has nothing
        // to give: a shrinkable child collapses with it.
        .flex_none()
        .bg(rgba(color))
        .map(|line| match handle.axis() {
            // A vertical divider between two side-by-side panels.
            Axis::Horizontal => line.w(px(1.)).h_full(),
            // A horizontal divider between two stacked panels.
            _ => line.h(px(1.)).w_full(),
        })
        .into_any_element()
}
