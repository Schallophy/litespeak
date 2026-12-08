//! LiteSpeak desktop shell — GPUI front end.

use std::time::Duration;

use gpui::{
    App, Application, Bounds, Context, FocusHandle, KeyBinding, Menu, MenuItem, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Task, TitlebarOptions, Window, WindowBounds,
    WindowOptions, actions, canvas, div, point, prelude::*, px, rgb, rgba,
};

actions!(desktop, [Quit, CloseWindow]);

const SIDEBAR_MIN: f32 = 220.0;
const SIDEBAR_MAX: f32 = 420.0;
const CONTENT_MIN: f32 = 360.0;
const DIVIDER_HIT: f32 = 8.0;
const HEADER_HEIGHT: f32 = 52.0;

struct Desktop {
    focus_handle: FocusHandle,
    sidebar_width: f32,
    resizing: bool,
    window_drag: Option<(f64, f64)>,
    drag_task: Option<Task<()>>,
    show_drag_region: bool,
}

impl Desktop {
    fn set_sidebar_width(&mut self, width: f32, viewport_width: f32, cx: &mut Context<Self>) {
        let max = SIDEBAR_MAX.min(viewport_width - CONTENT_MIN);
        self.sidebar_width = width.clamp(SIDEBAR_MIN, max.max(SIDEBAR_MIN));
        cx.notify();
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar_width = self.sidebar_width;
        let viewport_width: f32 = window.viewport_size().width.into();
        let header_bg = if self.show_drag_region {
            rgba(0xE0634B40)
        } else {
            rgba(0x00000000)
        };
        let splitter_bg = if self.show_drag_region {
            rgba(0x83A39A55)
        } else {
            rgba(0x00000000)
        };
        let entity = cx.entity();

        div()
            .flex()
            .size_full()
            .bg(rgb(0x222222))
            .track_focus(&self.focus_handle)
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .child(div().w(px(sidebar_width)).h_full().bg(rgb(0x1B1B1B)))
            .child(div().id("splitter").w(px(1.)).h_full().bg(rgb(0x333333)))
            .child(div().flex_1().min_w(px(0.)).h_full().bg(rgb(0x222222)))
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        window.on_mouse_event({
                            let entity = entity.clone();
                            move |event: &MouseMoveEvent, _, window, cx| {
                                if entity.read(cx).resizing {
                                    if !event.dragging() {
                                        entity.update(cx, |this, _| this.resizing = false);
                                        return;
                                    }
                                    let x: f32 = event.position.x.into();
                                    let viewport_width: f32 = window.viewport_size().width.into();
                                    entity.update(cx, |this, cx| {
                                        this.set_sidebar_width(x, viewport_width, cx);
                                    });
                                    return;
                                }
                                if let Some(anchor) = entity.read(cx).window_drag {
                                    if !event.dragging() {
                                        entity.update(cx, |this, _| this.window_drag = None);
                                        return;
                                    }
                                    follow_window_drag(window, anchor);
                                }
                            }
                        });
                        window.on_mouse_event({
                            let entity = entity.clone();
                            move |_: &MouseUpEvent, _, _, cx| {
                                entity.update(cx, |this, _| {
                                    this.resizing = false;
                                    this.window_drag = None;
                                    this.drag_task = None;
                                });
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(
                // Drag regions at the top; only the env-gated tint gives them
                // a color. They stop at the splitter so nothing overlaps it.
                div()
                    .id("header-left")
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px((sidebar_width - DIVIDER_HIT).max(0.)))
                    .h(px(HEADER_HEIGHT))
                    .bg(header_bg)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            let x: f32 = event.position.x.into();
                            if (x - this.sidebar_width).abs() <= DIVIDER_HIT {
                                let viewport_width: f32 = window.viewport_size().width.into();
                                this.window_drag = None;
                                this.drag_task = None;
                                this.resizing = true;
                                this.set_sidebar_width(x, viewport_width, cx);
                                return;
                            }
                            this.resizing = false;
                            this.window_drag = begin_window_drag(window);
                            if this.window_drag.is_some() {
                                this.drag_task =
                                    Some(cx.spawn_in(window, async move |this, cx| {
                                        loop {
                                            cx.background_executor()
                                                .timer(Duration::from_millis(8))
                                                .await;
                                            match this.update(cx, |this, _| this.window_drag) {
                                                Ok(Some(anchor)) => {
                                                    let _ = cx.update(|window, _| {
                                                        follow_window_drag(window, anchor)
                                                    });
                                                }
                                                _ => break,
                                            }
                                        }
                                    }));
                            } else {
                                this.drag_task = None;
                            }
                        }),
                    ),
            )
            .child(
                div()
                    .id("header-right")
                    .absolute()
                    .top_0()
                    .left(px(sidebar_width + DIVIDER_HIT))
                    .w(px((viewport_width - sidebar_width - DIVIDER_HIT).max(0.)))
                    .h(px(HEADER_HEIGHT))
                    .bg(header_bg)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            let x: f32 = event.position.x.into();
                            if (x - this.sidebar_width).abs() <= DIVIDER_HIT {
                                let viewport_width: f32 = window.viewport_size().width.into();
                                this.window_drag = None;
                                this.drag_task = None;
                                this.resizing = true;
                                this.set_sidebar_width(x, viewport_width, cx);
                                return;
                            }
                            this.resizing = false;
                            this.window_drag = begin_window_drag(window);
                            if this.window_drag.is_some() {
                                this.drag_task =
                                    Some(cx.spawn_in(window, async move |this, cx| {
                                        loop {
                                            cx.background_executor()
                                                .timer(Duration::from_millis(8))
                                                .await;
                                            match this.update(cx, |this, _| this.window_drag) {
                                                Ok(Some(anchor)) => {
                                                    let _ = cx.update(|window, _| {
                                                        follow_window_drag(window, anchor)
                                                    });
                                                }
                                                _ => break,
                                            }
                                        }
                                    }));
                            } else {
                                this.drag_task = None;
                            }
                        }),
                    ),
            )
            .child(
                // Sole owner of the splitter hit area: no header overlaps it.
                div()
                    .id("splitter-handle")
                    .absolute()
                    .top_0()
                    .left(px((sidebar_width - DIVIDER_HIT).max(0.)))
                    .w(px(DIVIDER_HIT * 2.))
                    .h_full()
                    .bg(splitter_bg)
                    .occlude()
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            let x: f32 = event.position.x.into();
                            let viewport_width: f32 = window.viewport_size().width.into();
                            this.window_drag = None;
                            this.resizing = true;
                            this.set_sidebar_width(x, viewport_width, cx);
                        }),
                    ),
            )
    }
}

/// Dev-only drag-region tint. Off unless
/// `LITESPEAK_DEBUG_DRAG_REGION=1` (or `true` / `on`) is set.
fn show_drag_region() -> bool {
    matches!(
        std::env::var("LITESPEAK_DEBUG_DRAG_REGION").ok().as_deref(),
        Some("1" | "true" | "on")
    )
}

/// A window drag is driven by GPUI mouse events, not AppKit's modal
/// `performWindowDragWithEvent:`. That modal loop leaves GPUI's hit testing
/// stuck on the header until the next click, which made a splitter drag
/// immediately afterwards move the window instead of resizing.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn begin_window_drag(window: &Window) -> Option<(f64, f64)> {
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
fn begin_window_drag(window: &Window) -> Option<(f64, f64)> {
    window.start_window_move();
    None
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn follow_window_drag(window: &Window, anchor: (f64, f64)) {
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
fn follow_window_drag(_window: &Window, _anchor: (f64, f64)) {}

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

fn open_window(cx: &mut App) {
    let bounds = Bounds::centered(None, gpui::size(px(1000.), px(700.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // The native titlebar band would otherwise drag the window
            // before GPUI sees a mouse down there, stealing splitter drags
            // near the top. The header does its own dragging.
            is_movable: false,
            titlebar: Some(TitlebarOptions {
                title: Some("LiteSpeak".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px(20.))),
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| {
            let show_drag_region = show_drag_region();
            cx.new(move |cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window);
                Desktop {
                    focus_handle,
                    sidebar_width: 280.,
                    resizing: false,
                    window_drag: None,
                    drag_task: None,
                    show_drag_region,
                }
            })
        },
    )
    .unwrap();
}

fn main() {
    let application = Application::new();
    application.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_window(cx);
        }
    });
    application.run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
        ]);
        cx.set_menus(vec![
            Menu {
                name: "LiteSpeak".into(),
                items: vec![MenuItem::action("Quit LiteSpeak", Quit)],
            },
            Menu {
                name: "Window".into(),
                items: vec![MenuItem::action("Close Window", CloseWindow)],
            },
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());

        open_window(cx);
        cx.activate(true);
    });
}
