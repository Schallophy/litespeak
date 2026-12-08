//! LiteSpeak desktop shell — GPUI front end.

use std::borrow::Cow;
use std::time::Duration;

use gpui::{
    App, Application, AssetSource, Bounds, Context, Div, FocusHandle, KeyBinding, Menu, MenuItem,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString, Task, TextRun,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, anchored, canvas, deferred, div,
    point, prelude::*, px, rgb, rgba, svg,
};

mod i18n;
mod typography;
use i18n::Language;

actions!(
    desktop,
    [
        Quit,
        CloseWindow,
        OpenSettings,
        SetLanguageZh,
        SetLanguageEn
    ]
);

struct LanguagePreference(Language);
impl gpui::Global for LanguagePreference {}

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(match path {
            "chevron-down.svg" => Some(Cow::Borrowed(include_bytes!("../assets/chevron-down.svg"))),
            "chevron-up.svg" => Some(Cow::Borrowed(include_bytes!("../assets/chevron-up.svg"))),
            _ => None,
        })
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

const SIDEBAR_MIN: f32 = 220.0;
const SIDEBAR_MAX: f32 = 420.0;
const CONTENT_MIN: f32 = 360.0;
const DIVIDER_HIT: f32 = 8.0;
const HEADER_HEIGHT: f32 = 52.0;
const SETTINGS_PAD: f32 = 24.0;
const SETTINGS_TITLE_H: f32 = 32.0;
const SETTINGS_GAP: f32 = 28.0;
const SETTINGS_LABEL_H: f32 = 23.0;
const COMBO_WIDTH: f32 = 200.0;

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
    show_settings: bool,
    language_dropdown_open: bool,
}

impl Desktop {
    fn set_sidebar_width(&mut self, width: f32, viewport_width: f32, cx: &mut Context<Self>) {
        let max = SIDEBAR_MAX.min(viewport_width - CONTENT_MIN);
        self.sidebar_width = width.clamp(SIDEBAR_MIN, max.max(SIDEBAR_MIN));
        cx.notify();
    }

    fn recompute_status(&mut self, window: &Window) {
        let text = i18n::not_connected(self.language);
        self.status_baseline = gpui_baseline_offset(window, text, 14.);
        self.status_metrics = typography::measure(text, 14.);
        let center = self
            .traffic_light_rect
            .map(|rect| rect.top + rect.height / 2.)
            .unwrap_or(27.);
        self.status_top = self
            .status_metrics
            .map(|metrics| metrics.top_for_center(center, self.status_baseline))
            .unwrap_or(center - 10.);
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let current = match language {
            Language::ZhHans => "简体中文",
            Language::En => "English",
        };
        let chevron = svg()
            .path(if self.language_dropdown_open {
                "chevron-up.svg"
            } else {
                "chevron-down.svg"
            })
            .w(px(10.))
            .h(px(10.))
            .text_color(rgb(0x8F9B96));

        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .bg(rgb(0x222222))
            .flex()
            .flex_col()
            .pt(px(SETTINGS_PAD))
            .px(px(SETTINGS_PAD))
            .pb(px(SETTINGS_PAD))
            .child(
                div()
                    .h(px(SETTINGS_TITLE_H))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_lg()
                            .text_color(rgb(0xE7E0D2))
                            .child(i18n::settings_title(language)),
                    )
                    .child(
                        div()
                            .id("settings-close")
                            .cursor_pointer()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_md()
                            .text_lg()
                            .text_color(rgb(0x8F9B96))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_settings = false;
                                cx.notify();
                            }))
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .mt(px(SETTINGS_GAP))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .h(px(SETTINGS_LABEL_H))
                            .flex()
                            .items_center()
                            .text_sm()
                            .text_color(rgb(0x8F9B96))
                            .child(i18n::language_label(language)),
                    )
                    .child(
                        div()
                            .id("language-combo")
                            .h(px(32.))
                            .w(px(COMBO_WIDTH))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .rounded_md()
                            .bg(rgb(0x1B1B1B))
                            .border_1()
                            .border_color(rgb(0x333333))
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(0xE7E0D2))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.language_dropdown_open = !this.language_dropdown_open;
                                    cx.notify();
                                }),
                            )
                            .child(current)
                            .child(chevron),
                    ),
            )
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
        let right_pane = if self.show_settings {
            self.render_settings(cx)
        } else {
            div().flex_1().min_w(px(0.)).h_full().bg(rgb(0x222222))
        };
        let dropdown_open = self.show_settings && self.language_dropdown_open;
        let dropdown_top = SETTINGS_PAD + SETTINGS_TITLE_H + SETTINGS_GAP + 32. + 2.;
        let menu_x = (viewport_width - SETTINGS_PAD - COMBO_WIDTH).max(0.);
        let entity = cx.entity();

        div()
            .flex()
            .size_full()
            .bg(rgb(0x222222))
            .track_focus(&self.focus_handle)
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| {
                this.show_settings = true;
                cx.notify();
            }))
            .child(div().w(px(sidebar_width)).h_full().bg(rgb(0x1B1B1B)))
            .child(div().id("splitter").w(px(1.)).h_full().bg(rgb(0x333333)))
            .children(dropdown_open.then(|| {
                div().absolute().top_0().left_0().size_full().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.language_dropdown_open = false;
                        cx.notify();
                    }),
                )
            }))
            .child(right_pane)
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
            .children((!self.show_settings).then(|| {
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
                    )
            }))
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
            .children(dropdown_open.then(|| {
                let selected = self.language;
                let menu = div()
                    .w(px(COMBO_WIDTH))
                    .bg(rgb(0x1B1B1B))
                    .border_1()
                    .border_color(rgb(0x333333))
                    .rounded_md()
                    .overflow_hidden()
                    .shadow_lg()
                    .child(
                        div()
                            .id("language-option-zh")
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .cursor_pointer()
                            .text_sm()
                            .text_color(if selected == Language::ZhHans {
                                rgb(0xE7E0D2)
                            } else {
                                rgb(0x8F9B96)
                            })
                            .when(selected == Language::ZhHans, |this| this.bg(rgb(0x333333)))
                            .hover(|this| this.bg(rgb(0x2A2A2A)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.language_dropdown_open = false;
                                cx.update_global::<LanguagePreference, _>(|preference, _| {
                                    preference.0 = Language::ZhHans;
                                });
                                cx.notify();
                            }))
                            .child("简体中文"),
                    )
                    .child(
                        div()
                            .id("language-option-en")
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .cursor_pointer()
                            .text_sm()
                            .text_color(if selected == Language::En {
                                rgb(0xE7E0D2)
                            } else {
                                rgb(0x8F9B96)
                            })
                            .when(selected == Language::En, |this| this.bg(rgb(0x333333)))
                            .hover(|this| this.bg(rgb(0x2A2A2A)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.language_dropdown_open = false;
                                cx.update_global::<LanguagePreference, _>(|preference, _| {
                                    preference.0 = Language::En;
                                });
                                cx.notify();
                            }))
                            .child("English"),
                    );
                deferred(
                    anchored()
                        .snap_to_window_with_margin(px(8.))
                        .position(point(px(menu_x), px(dropdown_top)))
                        .child(div().occlude().child(menu)),
                )
                .with_priority(1)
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
            let language = cx.global::<LanguagePreference>().0;
            let status_text = i18n::not_connected(language);
            let status_baseline = gpui_baseline_offset(window, status_text, 14.);
            let status_metrics = typography::measure(status_text, 14.);
            let status_top = status_metrics
                .map(|metrics| metrics.top_for_center(27., status_baseline))
                .unwrap_or(17.);
            let entity = cx.new(|cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window);
                let desktop = Desktop {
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
                    show_settings: false,
                    language_dropdown_open: false,
                };
                cx.observe_global_in::<LanguagePreference>(
                    window,
                    |this: &mut Desktop, window, cx| {
                        this.language = cx.global::<LanguagePreference>().0;
                        this.language_dropdown_open = false;
                        cx.set_menus(app_menus(this.language));
                        this.recompute_status(window);
                        cx.notify();
                    },
                )
                .detach();
                desktop
            });
            let update = entity.clone();
            window.on_next_frame(move |window, cx| {
                if let Some(rect) = traffic_light_rect(window)
                    && rect.top > 4.
                    && rect.top < 100.
                {
                    update.update(cx, |this, cx| {
                        this.traffic_light_rect = Some(rect);
                        this.recompute_status(window);
                        cx.notify();
                    });
                }
            });
            entity
        },
    )
    .unwrap();
}

fn app_menus(language: Language) -> Vec<Menu> {
    vec![Menu {
        name: "LiteSpeak".into(),
        items: vec![
            MenuItem::action(i18n::settings_menu(language), OpenSettings),
            MenuItem::separator(),
            MenuItem::submenu(Menu {
                name: i18n::language_menu(language).into(),
                items: vec![
                    MenuItem::action("简体中文", SetLanguageZh),
                    MenuItem::action("English", SetLanguageEn),
                ],
            }),
            MenuItem::separator(),
            MenuItem::action(i18n::quit_app(language), Quit),
        ],
    }]
}

fn main() {
    let application = Application::new().with_assets(Assets);
    application.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_window(cx);
        }
    });
    application.run(|cx: &mut App| {
        cx.set_global(LanguagePreference(Language::from_env()));
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
        ]);
        cx.set_menus(app_menus(cx.global::<LanguagePreference>().0));
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &SetLanguageZh, cx| {
            cx.update_global::<LanguagePreference, _>(|preference, _| {
                preference.0 = Language::ZhHans;
            });
        });
        cx.on_action(|_: &SetLanguageEn, cx| {
            cx.update_global::<LanguagePreference, _>(|preference, _| {
                preference.0 = Language::En;
            });
        });

        open_window(cx);
        cx.activate(true);
    });
}
