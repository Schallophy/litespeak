//! The layout of the two columns, measured on a real window.
//!
//! The channel tree is navigation and the column beside it is the one that
//! gives way. These tests pin that: the tree keeps the width the user chose
//! while the window shrinks, and the column is the one that gets narrower.

use gpui::{AppContext, TestAppContext, VisualTestContext, px, size};

use crate::app::Desktop;
use crate::i18n::Language;
use crate::theme::SIDEBAR_MIN;
use crate::window_root::WindowRoot;

/// Opens a window of the given width showing the two columns.
///
/// The tree is rendered empty — no connection — because the width it takes is
/// decided by the layout, not by what is in it. The right column is present
/// and elastic, which is the combination that used to squeeze the tree.
///
/// `pinned` is the state a splitter drag leaves behind: the user asked for
/// the column to stay, so a window too narrow for both keeps it anyway.
fn two_columns(cx: &mut TestAppContext, width: f32, pinned: bool) -> VisualTestContext {
    let window = cx.open_window(size(px(width), px(600.)), |_, cx| {
        let desktop = cx.new(|cx| Desktop {
            focus_handle: cx.focus_handle(),
            sidebar_width: 280.,
            content_collapsed: false,
            content_pinned: pinned,
            resizing: false,
            window_move: crate::window_move::WindowMoveState::default(),
            show_drag_region: false,
            show_alignment_debug: false,
            language: Language::En,
            status_top: 0.,
            status_baseline: 0.,
            status_metrics: None,
            traffic_light_rect: None,
            show_settings: false,
            language_dropdown_open: false,
            status_cache: String::new(),
            connection: None,
            poll_task: None,
            connect_window: None,
            log_scroll: gpui::ScrollHandle::new(),
            seen_log_revision: 0,
        });
        WindowRoot::new(desktop)
    });
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    cx
}

/// The width the channel tree was laid out at.
fn tree_width(cx: &mut VisualTestContext) -> f32 {
    cx.debug_bounds("channel-tree")
        .expect("the tree was not rendered")
        .size
        .width
        .into()
}

/// The width the right-hand column was laid out at.
fn column_width(cx: &mut VisualTestContext) -> Option<f32> {
    cx.debug_bounds("right-column")
        .map(|bounds| bounds.size.width.into())
}

/// Resizes the window and draws a frame.
fn resize(cx: &mut VisualTestContext, width: f32) {
    cx.simulate_resize(size(px(width), px(600.)));
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
}

#[gpui::test]
fn the_tree_keeps_its_width_while_the_window_shrinks(cx: &mut TestAppContext) {
    let mut cx = two_columns(cx, 1000., false);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
    assert_eq!(tree_width(&mut cx), 280.);

    // Narrower, but still wide enough for both. The tree keeps the width the
    // user chose and the column takes the rest.
    resize(&mut cx, 600.);
    assert_eq!(tree_width(&mut cx), 280.);

    // Narrower still: the column is what gives way now, not the tree.
    resize(&mut cx, 500.);
    assert_eq!(
        tree_width(&mut cx),
        280.,
        "the tree gave ground to the column"
    );
}

/// The column's own minimum width must not squeeze the tree.
///
/// The column used to refuse to shrink below `CONTENT_MIN`, and flexbox took
/// the difference out of the tree instead — so a window that could not hold
/// both ended up with a tree narrower than its own minimum.
#[gpui::test]
fn a_pinned_column_does_not_squeeze_the_tree(cx: &mut TestAppContext) {
    let mut cx = two_columns(cx, 1000., true);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
    assert_eq!(tree_width(&mut cx), 280.);

    // Now too narrow for both. The column stays — the user asked for it — and
    // the tree keeps the width the user chose.
    resize(&mut cx, 300.);
    assert_eq!(
        tree_width(&mut cx),
        280.,
        "the tree was squeezed below the width the user chose"
    );
}

/// A window that is too narrow for both folds the column away, and the tree
/// takes the window.
#[gpui::test]
fn a_narrow_window_folds_the_column_and_the_tree_takes_it(cx: &mut TestAppContext) {
    let mut cx = two_columns(cx, 1000., false);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    resize(&mut cx, 300.);
    assert_eq!(
        column_width(&mut cx),
        None,
        "the column was still on screen in a window too narrow for both"
    );
    assert_eq!(
        tree_width(&mut cx),
        300.,
        "the tree did not take the window the column gave up"
    );
}

/// The tree never goes below its own minimum, whatever the window does.
#[gpui::test]
fn the_tree_keeps_its_own_minimum(cx: &mut TestAppContext) {
    let mut cx = two_columns(cx, 1000., true);
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });

    resize(&mut cx, 200.);
    assert!(
        tree_width(&mut cx) >= SIDEBAR_MIN,
        "the tree went below its own minimum: {}",
        tree_width(&mut cx)
    );
}
