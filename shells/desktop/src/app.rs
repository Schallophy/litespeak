//! Main view state and root layout.

use std::time::Duration;

use gpui::{
    App, Bounds, Context, FocusHandle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Task, TitlebarOptions, Window, WindowBounds, WindowOptions, anchored, canvas, deferred, div,
    point, prelude::*, px, rgb, rgba,
};

use crate::LanguagePreference;
use crate::app_menus;
use crate::debug::{show_alignment_debug, show_drag_region};
use crate::i18n::{self, Language};
use crate::theme::*;
use crate::typography;
use crate::window::{self, DebugRect};

pub struct Desktop {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) sidebar_width: f32,
    pub(crate) resizing: bool,
    pub(crate) window_drag: Option<(f64, f64)>,
    pub(crate) drag_task: Option<Task<()>>,
    pub(crate) show_drag_region: bool,
    pub(crate) show_alignment_debug: bool,
    pub(crate) language: Language,
    pub(crate) status_top: f32,
    pub(crate) status_baseline: f32,
    pub(crate) status_metrics: Option<typography::Metrics>,
    pub(crate) traffic_light_rect: Option<DebugRect>,
    pub(crate) show_settings: bool,
    pub(crate) language_dropdown_open: bool,
}

impl Desktop {
    fn set_sidebar_width(&mut self, width: f32, viewport_width: f32, cx: &mut Context<Self>) {
        let max = SIDEBAR_MAX.min(viewport_width - CONTENT_MIN);
        self.sidebar_width = width.clamp(SIDEBAR_MIN, max.max(SIDEBAR_MIN));
        cx.notify();
    }

    fn recompute_status(&mut self, window: &Window) {
        let text = i18n::not_connected(self.language);
        self.status_baseline = typography::line_baseline_offset(window, text, 14.);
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
            div().flex_1().min_w(px(0.)).h_full().bg(rgb(BG))
        };
        let dropdown_open = self.show_settings && self.language_dropdown_open;
        let dropdown_top = SETTINGS_PAD + SETTINGS_TITLE_H + SETTINGS_GAP + CONTROL_HEIGHT + 2.;
        let menu_x = (viewport_width - SETTINGS_PAD - COMBO_WIDTH).max(0.);
        let entity = cx.entity();

        div()
            .flex()
            .size_full()
            .bg(rgb(BG))
            .track_focus(&self.focus_handle)
            .on_action(|_: &crate::CloseWindow, window, _| window.remove_window())
            .on_action(cx.listener(|this, _: &crate::OpenSettings, _, cx| {
                this.show_settings = true;
                cx.notify();
            }))
            .child(div().w(px(sidebar_width)).h_full().bg(rgb(SIDEBAR)))
            .child(div().id("splitter").w(px(1.)).h_full().bg(rgb(HAIRLINE)))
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
                                    window::follow_window_drag(window, anchor);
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
                // Invisible drag region at the top; only the env-gated tint
                // gives it a color. Clicks on the splitter start a column
                // resize instead of a window drag.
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
                            .text_color(rgb(MUTED))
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
                            this.window_drag = window::begin_window_drag(window);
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
                                                        window::follow_window_drag(window, anchor)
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
                            this.window_drag = window::begin_window_drag(window);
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
                                                        window::follow_window_drag(window, anchor)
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
                    .bg(rgb(INPUT))
                    .border_1()
                    .border_color(rgb(HAIRLINE))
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
                                rgb(TEXT)
                            } else {
                                rgb(MUTED)
                            })
                            .when(selected == Language::ZhHans, |this| this.bg(rgb(SELECTED)))
                            .hover(|this| this.bg(rgb(HOVER)))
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
                                rgb(TEXT)
                            } else {
                                rgb(MUTED)
                            })
                            .when(selected == Language::En, |this| this.bg(rgb(SELECTED)))
                            .hover(|this| this.bg(rgb(HOVER)))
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

pub fn open_window(cx: &mut App) {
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
            let status_baseline = typography::line_baseline_offset(window, status_text, 14.);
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
                if let Some(rect) = window::traffic_light_rect(window)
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
