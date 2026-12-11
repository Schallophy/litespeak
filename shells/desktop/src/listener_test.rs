//! How a canvas's paint callback reaches the mouse.
//!
//! The shell registers its mouse listeners from a canvas's paint callback.
//! Two things about that matter:
//!
//!   - a listener registered with `window.on_mouse_event` is called once per
//!     dispatch phase, so a click reaches it twice — once while the event is
//!     captured and once while it bubbles;
//!   - the listeners are cleared at the end of every frame, so a canvas that
//!     paints again does not add to what the next frame handles.
//!
//! The second is the one that would matter if it were otherwise: a shell
//! that registered a listener per frame would handle one click once per frame
//! it had ever drawn, and the work would grow for as long as the window
//! stayed open.

use crate::window_move::{DRAG_THRESHOLD, WindowMoveState};
use crate::window_root::WindowRoot;
use gpui::{
    Context, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, Render, TestAppContext,
    VisualTestContext, Window, canvas, div, prelude::*, px, size,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct ListenerProbe {
    downs: Arc<AtomicUsize>,
    /// How many independent listener registrations to make.
    registrations: usize,
}

impl Render for ListenerProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut probe = div().size_full();
        for _ in 0..self.registrations {
            let downs = self.downs.clone();
            probe = probe.child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        window.on_mouse_event(move |_: &MouseDownEvent, _, _, _| {
                            downs.fetch_add(1, Ordering::SeqCst);
                        });
                    },
                )
                .size_full(),
            );
        }
        probe
    }
}

/// Opens a probe window, draws `frames` frames, then counts the listeners
/// that one click reached.
fn listeners_reached_by_one_click(
    cx: &mut TestAppContext,
    registrations: usize,
    frames: usize,
) -> usize {
    let downs = Arc::new(AtomicUsize::new(0));
    let probe_downs = downs.clone();
    let window = cx.open_window(size(px(400.), px(300.)), move |_, cx| {
        let probe = cx.new(|_| ListenerProbe {
            downs: probe_downs,
            registrations,
        });
        WindowRoot::new(probe)
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();

    for _ in 0..frames {
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    downs.store(0, Ordering::SeqCst);
    cx.simulate_event(MouseDownEvent {
        position: gpui::point(px(10.), px(10.)),
        button: MouseButton::Left,
        modifiers: gpui::Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    downs.load(Ordering::SeqCst)
}

/// A listener registered with `window.on_mouse_event` runs once per dispatch
/// phase, so one click reaches it twice.
#[gpui::test]
fn a_listener_is_called_once_per_dispatch_phase(cx: &mut TestAppContext) {
    assert_eq!(
        listeners_reached_by_one_click(cx, 0, 0),
        0,
        "something registered a listener of its own"
    );

    let one = listeners_reached_by_one_click(cx, 1, 0);
    assert_eq!(
        one, 2,
        "one registration was reached {one} times, not once per phase"
    );

    let two = listeners_reached_by_one_click(cx, 2, 0);
    assert_eq!(
        two,
        one * 2,
        "the count is not the number of registrations times the phases"
    );
}

/// The listeners do not pile up as frames are drawn.
///
/// This is the regression this pins: a shell that registers a listener from
/// a canvas's paint callback would, if the listeners survived the frame,
/// handle one click once per frame it had ever drawn.
#[gpui::test]
fn a_listener_is_not_registered_again_by_a_later_frame(cx: &mut TestAppContext) {
    let base = listeners_reached_by_one_click(cx, 1, 0);

    for frames in [1usize, 5, 20, 100] {
        let count = listeners_reached_by_one_click(cx, 1, frames);
        assert_eq!(
            count, base,
            "one click reached {count} listeners after {frames} frames — they piled up"
        );
    }
}

/// A press that has not moved is not a drag, and one that has is.
///
/// The window move is asked for exactly once: the state is given up when the
/// move starts, so the second dispatch phase cannot start another one.
#[gpui::test]
fn a_window_move_is_asked_for_once(_cx: &mut TestAppContext) {
    let mut state = WindowMoveState::default();

    state.press(&MouseDownEvent {
        position: gpui::point(px(10.), px(10.)),
        button: MouseButton::Left,
        modifiers: gpui::Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });

    // A tremor is not a drag.
    let tremor = MouseMoveEvent {
        position: gpui::point(px(10. + DRAG_THRESHOLD - 1.), px(10.)),
        pressed_button: Some(MouseButton::Left),
        modifiers: gpui::Modifiers::default(),
    };
    assert!(
        !state.is_dragging(&tremor),
        "a tremor of {DRAG_THRESHOLD} points was taken for a drag"
    );

    // A real movement is.
    let moved = MouseMoveEvent {
        position: gpui::point(px(10. + DRAG_THRESHOLD + 1.), px(10.)),
        pressed_button: Some(MouseButton::Left),
        modifiers: gpui::Modifiers::default(),
    };
    assert!(state.is_dragging(&moved), "a drag was not seen as one");

    // Once the move has started the state is given up, so the second dispatch
    // phase cannot start another one.
    state.release();
    assert!(
        !state.is_dragging(&moved),
        "the move was started again after it had already begun"
    );
}

/// A double click is a request to zoom the window, not the start of a drag.
///
/// The two would otherwise fight: the second press would both zoom the window
/// and be remembered as the beginning of a move, and the window would be
/// dragged out from under the pointer as it was being zoomed.
#[gpui::test]
fn a_double_click_zooms_instead_of_starting_a_drag(_cx: &mut TestAppContext) {
    let mut state = WindowMoveState::default();

    let press = |click_count: usize| MouseDownEvent {
        position: gpui::point(px(10.), px(10.)),
        button: MouseButton::Left,
        modifiers: gpui::Modifiers::default(),
        click_count,
        first_mouse: false,
    };

    // The first click of a double click is an ordinary press.
    assert!(
        !state.press(&press(1)),
        "a single click was taken for a double click"
    );
    assert!(
        state.is_dragging(&MouseMoveEvent {
            position: gpui::point(px(20.), px(10.)),
            pressed_button: Some(MouseButton::Left),
            modifiers: gpui::Modifiers::default(),
        }),
        "a single click did not start a drag"
    );

    // The second one is the double click.
    state.release();
    assert!(
        state.press(&press(2)),
        "a double click was not taken for one"
    );
    // And it is not the start of a drag.
    assert!(
        !state.is_dragging(&MouseMoveEvent {
            position: gpui::point(px(20.), px(10.)),
            pressed_button: Some(MouseButton::Left),
            modifiers: gpui::Modifiers::default(),
        }),
        "the double click also started a drag"
    );
}
