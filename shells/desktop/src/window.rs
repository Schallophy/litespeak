//! macOS window helpers: dragging, native window lookup and traffic lights.

use gpui::Window;

#[derive(Clone, Copy, Debug)]
pub struct DebugRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// A window drag driven by GPUI mouse events, not AppKit's modal
/// `performWindowDragWithEvent:`. That modal loop leaves GPUI's hit testing
/// stuck on the header until the next click.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn begin_window_drag(window: &Window) -> Option<(f64, f64)> {
    use cocoa::foundation::NSRect;
    use objc::{msg_send, sel, sel_impl};

    let (mouse_x, mouse_y) = mouse_location();
    let native_window = native_window(window)?;
    unsafe {
        let frame: NSRect = msg_send![native_window, frame];
        Some((mouse_x - frame.origin.x, mouse_y - frame.origin.y))
    }
}

#[cfg(not(target_os = "macos"))]
pub fn begin_window_drag(window: &Window) -> Option<(f64, f64)> {
    window.start_window_move();
    None
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn follow_window_drag(window: &Window, anchor: (f64, f64)) {
    use cocoa::foundation::NSRect;
    use objc::{msg_send, sel, sel_impl};

    let (mouse_x, mouse_y) = mouse_location();
    let Some(native_window) = native_window(window) else {
        return;
    };
    unsafe {
        let mut frame: NSRect = msg_send![native_window, frame];
        let target_x = mouse_x - anchor.0;
        let target_y = mouse_y - anchor.1;
        if frame.origin.x == target_x && frame.origin.y == target_y {
            return;
        }
        frame.origin.x = target_x;
        frame.origin.y = target_y;
        let _: () = msg_send![native_window, setFrameOrigin: frame.origin];
    }
}

#[cfg(not(target_os = "macos"))]
pub fn follow_window_drag(_window: &Window, _anchor: (f64, f64)) {}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn traffic_light_rect(window: &Window) -> Option<DebugRect> {
    use cocoa::appkit::{NSWindow, NSWindowButton};
    use cocoa::base::nil;
    use cocoa::foundation::NSRect;
    use objc::{msg_send, sel, sel_impl};

    let native_window = native_window(window)?;
    let buttons = [
        NSWindowButton::NSWindowCloseButton,
        NSWindowButton::NSWindowMiniaturizeButton,
        NSWindowButton::NSWindowZoomButton,
    ];

    let mut left = f64::MAX;
    let mut right = f64::MIN;
    let mut top = f64::MAX;
    let mut bottom = f64::MIN;
    // The button frames are a bit smaller than the drawn glyph.
    const PAD: f64 = 1.0;

    unsafe {
        for kind in buttons {
            let button = NSWindow::standardWindowButton_(native_window, kind);
            if button == nil {
                continue;
            }
            let frame: NSRect = msg_send![button, frame];
            let superview: cocoa::base::id = msg_send![button, superview];
            let superview_frame: NSRect = msg_send![superview, frame];

            left = left.min(frame.origin.x - PAD);
            right = right.max(frame.origin.x + frame.size.width + PAD);
            let from_top = superview_frame.size.height - (frame.origin.y + frame.size.height);
            top = top.min(from_top - PAD);
            bottom = bottom.max(from_top + frame.size.height + PAD);
        }
    }

    (left <= right && top <= bottom).then(|| DebugRect {
        left: left as f32,
        top: top as f32,
        width: (right - left) as f32,
        height: (bottom - top) as f32,
    })
}

#[cfg(not(target_os = "macos"))]
pub fn traffic_light_rect(_window: &Window) -> Option<DebugRect> {
    None
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn mouse_location() -> (f64, f64) {
    use cocoa::foundation::NSPoint;
    use objc::{class, msg_send, sel, sel_impl};

    unsafe {
        let point: NSPoint = msg_send![class!(NSEvent), mouseLocation];
        (point.x, point.y)
    }
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn native_window(window: &Window) -> Option<cocoa::base::id> {
    use cocoa::base::{id, nil};
    use objc::{msg_send, sel, sel_impl};
    use raw_window_handle::RawWindowHandle;

    let handle = raw_window_handle::HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };

    unsafe {
        let view = handle.ns_view.as_ptr() as id;
        let native_window: id = msg_send![view, window];
        (native_window != nil).then_some(native_window)
    }
}
