//! Moving a window by dragging its title bar.
//!
//! macOS does the moving itself, through
//! `-[NSWindow performWindowDragWithEvent:]`, which takes the event that is
//! current when the move is asked for. AppKit expects that to be a drag that
//! has already begun — a press that was followed by a movement. Asking for a
//! move on a press that never moved starts a session that ends immediately,
//! and AppKit logs `Warning: Window move completed without beginning`.
//!
//! So the move is not asked for on the press. The press only marks where the
//! drag began, and the move is asked for once the pointer has travelled far
//! enough that the user is clearly dragging rather than clicking.
//!
//! The threshold is a few points: enough that a hand resting on the trackpad
//! does not set the window off, and small enough that the window keeps up
//! with the pointer.

use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, Point, Window, px};

/// How far the pointer may travel before the press becomes a drag.
///
/// A hand on a trackpad trembles; that is not a drag.
pub const DRAG_THRESHOLD: f32 = 3.;

/// A press that may yet turn into a window move.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingWindowMove {
    /// Where the press began.
    pub(crate) origin: Point<gpui::Pixels>,
}

impl PendingWindowMove {
    /// Whether the pointer has moved far enough to count as a drag.
    pub(crate) fn is_drag(&self, position: Point<gpui::Pixels>) -> bool {
        let dx = (position.x - self.origin.x).abs();
        let dy = (position.y - self.origin.y).abs();
        dx > px(DRAG_THRESHOLD) || dy > px(DRAG_THRESHOLD)
    }
}

/// Tracks the press that may turn into a window move.
///
/// The state lives here rather than in each window's view, so the main window
/// and the connect window move the same way.
#[derive(Default)]
pub(crate) struct WindowMoveState {
    pending: Option<PendingWindowMove>,
}

impl WindowMoveState {
    /// Notes a press. The window does not move yet.
    ///
    /// A second click in the same place is a double click, and a double click
    /// in the title bar is the platform's way of asking for the window to be
    /// zoomed. It is not the start of a drag, so the press is not remembered.
    pub(crate) fn press(&mut self, event: &MouseDownEvent) -> bool {
        if event.button != MouseButton::Left {
            return false;
        }
        if event.click_count >= 2 {
            self.pending = None;
            return true;
        }
        self.pending = Some(PendingWindowMove {
            origin: event.position,
        });
        false
    }

    /// Gives up on the press, so a later press starts over.
    pub(crate) fn release(&mut self) {
        self.pending = None;
    }

    /// Whether the press has become a drag.
    pub(crate) fn is_dragging(&self, event: &MouseMoveEvent) -> bool {
        self.pending.is_some_and(|pending| {
            event.pressed_button == Some(MouseButton::Left) && pending.is_drag(event.position)
        })
    }
}

/// Moves the window, if the press has become a drag.
///
/// Returns whether the window was asked to move. The caller stops propagating
/// the event when it was, so the drag does not also reach whatever is behind
/// the title bar.
pub(crate) fn move_window_on_drag(
    state: &mut WindowMoveState,
    event: &MouseMoveEvent,
    window: &mut Window,
) -> bool {
    if !state.is_dragging(event) {
        return false;
    }
    state.release();
    window.start_window_move();
    true
}
