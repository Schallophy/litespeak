//! LiteSpeak desktop shell — GPUI front end.

use std::time::Duration;

use gpui::{
    App, Application, Bounds, Context, FocusHandle, KeyBinding, Menu, MenuItem, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Task, TextRun, TitlebarOptions, Window,
    WindowBounds, WindowOptions, actions, canvas, div, point, prelude::*, px, rgb, rgba,
};

mod i18n;
mod typography;
use i18n::Language;

actions!(desktop, [Quit, CloseWindow]);

const SIDEBAR_MIN: f32 = 220.0;
const SIDEBAR_MAX: f32 = 420.0;
const CONTENT_MIN: f32 = 360.0;
const DIVIDER_HIT: f32 = 8.0;
const HEADER_HEIGHT: f32 = 52.0;

#[derive(Clone, Copy, Debug)]
struct DebugRect {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

struct Desktop {
    focus_handle: FocusHandle,
    sidebar_width: f32,
    resizing: bool,
    window_drag: Option<(f64, f64)>,
    drag_task: Option<Task<()>>,
    show_drag_region: bool,
    show_alignment_debug: bool,
    language: Language,
    status_top: f32,
    status_baseline: f32,
    status_metrics: Option<typography::Metrics>,
    traffic_light_rect: Option<DebugRect>,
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
        let status = i18n::not_connected(self.language);
        let traffic_light_rect = self
            .traffic_light_rect
            .filter(|_| self.show_alignment_debug);
        let status_ink = if self.show_alignment_debug {
            self.status_metrics.map(|metrics| DebugRect {
                left: 96.,
                top: self.status_top + metrics.ink_top_from_line_top(self.status_baseline),
                width: metrics.width,
                height: metrics.ink_height,
            })
        } else {
            None
        };
        let centre_line = traffic_light_rect.map(|rect| rect.top + rect.height / 2.);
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
                    .child(
                        div()
                            .absolute()
                            .left(px(96.))
                            .top(px(self.status_top))
                            .text_sm()
                            .text_color(rgb(0x8F9B96))
                            .child(status),
                    )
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
            .children(traffic_light_rect.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0xFFC000CC))
            }))
            .children(status_ink.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0x66CCFFCC))
            }))
            .children(centre_line.map(|y| {
                div()
                    .absolute()
                    .left_0()
                    .top(px(y))
                    .w_full()
                    .h(px(1.))
                    .bg(rgba(0xFF4444CC))
            }))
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

/// `LITESPEAK_DEBUG_ALIGNMENT=1` draws the traffic-light box, the text ink
/// box, and a horizontal centre line through the header.
fn show_alignment_debug() -> bool {
    matches!(
        std::env::var("LITESPEAK_DEBUG_ALIGNMENT").ok().as_deref(),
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

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn traffic_light_rect(window: &Window) -> Option<DebugRect> {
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
fn traffic_light_rect(_window: &Window) -> Option<DebugRect> {
    None
}

fn gpui_baseline_offset(window: &Window, text: &str, font_size: f32) -> f32 {
    let run = TextRun {
        len: text.len(),
        font: gpui::font(".SystemUIFont"),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line =
        window
            .text_system()
            .shape_line(text.to_string().into(), px(font_size), &[run], None);
    let ascent: f32 = line.ascent.into();
    let descent: f32 = line.descent.into();
    let line_height = font_size * 1.618034;
    (line_height - ascent - descent) / 2. + ascent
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
            let show_alignment_debug = show_alignment_debug();
            let language = Language::from_env();
            let status_text = i18n::not_connected(language);
            let status_baseline = gpui_baseline_offset(window, status_text, 14.);
            let status_metrics = typography::measure(status_text, 14.);
            let status_top = status_metrics
                .map(|metrics| metrics.top_for_center(27., status_baseline))
                .unwrap_or(17.);
            let entity = cx.new(|cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window);
                Desktop {
                    focus_handle,
                    sidebar_width: 280.,
                    resizing: false,
                    window_drag: None,
                    drag_task: None,
                    show_drag_region,
                    show_alignment_debug,
                    language,
                    status_top,
                    status_baseline,
                    status_metrics,
                    traffic_light_rect: None,
                }
            });
            let update = entity.clone();
            window.on_next_frame(move |window, cx| {
                if let Some(rect) = traffic_light_rect(window)
                    && rect.top > 4.
                    && rect.top < 100.
                {
                    update.update(cx, |this, cx| {
                        if let Some(metrics) = this.status_metrics {
                            this.status_top = metrics
                                .top_for_center(rect.top + rect.height / 2., this.status_baseline);
                        }
                        this.traffic_light_rect = Some(rect);
                        cx.notify();
                    });
                }
            });
            entity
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
