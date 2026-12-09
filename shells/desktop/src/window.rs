//! macOS window details: traffic light bounds.

use gpui::Window;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DebugRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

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

    (left <= right && top <= bottom).then_some(DebugRect {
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

/// Hide the minimize and zoom buttons, leaving only the red close button.
///
/// GPUI exposes the traffic-light position but not the individual buttons, so
/// the connect window adjusts AppKit directly. The close button stays native,
/// which keeps the standard red hover behaviour.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn hide_minimize_and_zoom(window: &Window) {
    use cocoa::appkit::{NSWindow, NSWindowButton};
    use cocoa::base::nil;
    use objc::{msg_send, sel, sel_impl};

    let Some(native_window) = native_window(window) else {
        return;
    };
    unsafe {
        for kind in [
            NSWindowButton::NSWindowMiniaturizeButton,
            NSWindowButton::NSWindowZoomButton,
        ] {
            let button = NSWindow::standardWindowButton_(native_window, kind);
            if button != nil {
                let _: () = msg_send![button, setHidden: true];
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn hide_minimize_and_zoom(_window: &Window) {}

/// Bounds of the red close button only.
///
/// `traffic_light_rect` covers all three buttons; the connect window hides the
/// other two, so the alignment overlay needs just this one.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn close_button_rect(window: &Window) -> Option<DebugRect> {
    use cocoa::appkit::{NSWindow, NSWindowButton};
    use cocoa::base::nil;
    use cocoa::foundation::NSRect;
    use objc::{msg_send, sel, sel_impl};

    let native_window = native_window(window)?;
    unsafe {
        let button =
            NSWindow::standardWindowButton_(native_window, NSWindowButton::NSWindowCloseButton);
        if button == nil {
            return None;
        }
        let frame: NSRect = msg_send![button, frame];
        let superview: cocoa::base::id = msg_send![button, superview];
        let superview_frame: NSRect = msg_send![superview, frame];
        const PAD: f64 = 1.0;
        let from_top = superview_frame.size.height - (frame.origin.y + frame.size.height);
        Some(DebugRect {
            left: (frame.origin.x - PAD) as f32,
            top: (from_top - PAD) as f32,
            width: (frame.size.width + 2. * PAD) as f32,
            height: (frame.size.height + 2. * PAD) as f32,
        })
    }
}

#[cfg(not(target_os = "macos"))]
pub fn close_button_rect(_window: &Window) -> Option<DebugRect> {
    None
}

/// The native NSWindow pointer as an integer, so it can cross the GPUI
/// window-builder closure.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn native_window_id(window: &Window) -> Option<usize> {
    native_window(window).map(|window| window as usize)
}

#[cfg(not(target_os = "macos"))]
pub fn native_window_id(_window: &Window) -> Option<usize> {
    None
}

/// Pin the window's layer contents to the top-left instead of stretching them.
///
/// A `CAMetalLayer` defaults to `contentsGravity = resize`, so a frame the
/// compositor shows before the renderer has drawn the new size is scaled to
/// fill the new bounds: every glyph and edge stretches for a frame, which is
/// what a live resize looks like. Pinning the contents leaves a stale frame at
/// its own size and clips the part the window no longer covers, so the next
/// frame lands on top instead of a scaled copy.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn pin_layer_contents(window: &Window) {
    use cocoa::base::{id, nil};
    use cocoa::foundation::NSString;
    use objc::{msg_send, sel, sel_impl};
    use raw_window_handle::RawWindowHandle;

    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };

    unsafe {
        let view = handle.ns_view.as_ptr() as id;
        let layer: id = msg_send![view, layer];
        if layer == nil {
            return;
        }
        // `kCAGravityTopLeft` is the string `topLeft`.
        let gravity = NSString::alloc(nil).init_str("topLeft");
        let _: () = msg_send![layer, setContentsGravity: gravity];
        let _: id = msg_send![gravity, autorelease];
    }
}

#[cfg(not(target_os = "macos"))]
pub fn pin_layer_contents(_window: &Window) {}

/// Order `child` directly above `parent` without making it an AppKit child.
///
/// This keeps the child draggable as an ordinary window while still putting it
/// back over the main window whenever the main window is clicked.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn raise_window_above(child: &Window, parent: usize) {
    use cocoa::base::id;
    use objc::{msg_send, sel, sel_impl};

    let Some(child_window) = native_window(child) else {
        return;
    };
    let parent_window = parent as id;
    if parent_window.is_null() {
        return;
    }
    unsafe {
        let parent_number: i64 = msg_send![parent_window, windowNumber];
        // NSWindowAbove = 1.
        let _: () = msg_send![child_window, orderWindow: 1 relativeTo: parent_number];
    }
}

#[cfg(not(target_os = "macos"))]
pub fn raise_window_above(_child: &Window, _parent: usize) {}
