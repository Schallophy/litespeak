//! Main view state and root layout.

use gpui::{
    AnyElement, AnyWindowHandle, App, Bounds, Context, FocusHandle, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ScrollHandle, TitlebarOptions, Window, WindowBounds,
    WindowOptions, anchored, canvas, deferred, div, point, prelude::*, px, rgb, rgba, size,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable;

use crate::Connections;
use crate::LanguagePreference;
use crate::app_menus;
use crate::debug::{show_alignment_debug, show_drag_region};
use crate::i18n::{self, Language};
use crate::theme::*;
use crate::typography;
use crate::window::{self, DebugRect};
use crate::window_move::{self, WindowMoveState};
use crate::window_root::WindowRoot;

pub struct Desktop {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) sidebar_width: f32,
    /// Whether the user folded the right-hand column away.
    ///
    /// The channel tree is navigation and is always on screen; this column
    /// holds the log and the settings, and it is the one that can be set
    /// aside. A window too narrow for both also folds it, which is a separate
    /// thing: this is the user's own choice, and it survives a resize.
    pub(crate) content_collapsed: bool,
    /// Whether the user has asked for the column to stay by dragging the
    /// splitter.
    ///
    /// A window too narrow for both folds the column by itself. Dragging the
    /// splitter is the user saying they want it anyway, and it stays that way
    /// until they fold it again.
    pub(crate) content_pinned: bool,
    pub(crate) resizing: bool,
    /// A press on the title bar that may yet become a window move.
    ///
    /// The move is not asked for on the press itself: macOS starts a drag
    /// session for a press that never moved and complains about it. The press
    /// is remembered here and the move is asked for once the pointer travels.
    pub(crate) window_move: WindowMoveState,
    pub(crate) show_drag_region: bool,
    pub(crate) show_alignment_debug: bool,
    pub(crate) language: Language,
    pub(crate) status_top: f32,
    pub(crate) status_baseline: f32,
    pub(crate) status_metrics: Option<typography::Metrics>,
    pub(crate) traffic_light_rect: Option<DebugRect>,
    pub(crate) show_settings: bool,
    pub(crate) language_dropdown_open: bool,
    pub(crate) status_cache: String,
    pub(crate) connection: Option<crate::session::Connection>,
    pub(crate) poll_task: Option<gpui::Task<()>>,
    pub(crate) connect_window: Option<AnyWindowHandle>,
    pub(crate) log_scroll: ScrollHandle,
    pub(crate) seen_log_revision: u64,
}

impl Desktop {
    /// Whether the right-hand column is out of the way.
    ///
    /// Two reasons, and they are not the same: the user folded it, or the
    /// window is too narrow to give it what it needs. The first is a choice
    /// that survives a resize; the second follows the width.
    ///
    /// A drag of the splitter counts as the user asking for the column: they
    /// moved it, so it stays even in a window that would otherwise fold it.
    /// Folding it again with the button overrides that in either direction.
    pub(crate) fn content_hidden(&self, viewport_width: f32) -> bool {
        self.content_collapsed || (viewport_width < CONTENT_COLLAPSE_WIDTH && !self.content_pinned)
    }

    /// The width the channel tree may take, given the window's width.
    ///
    /// The tree is always on screen — it is the app's navigation — so it never
    /// gives way to the column beside it. It keeps the width the user chose,
    /// and the column takes whatever is left over, however little that is.
    ///
    /// It does, however, grow into the room the column frees when that column
    /// is folded away, because a window that is mostly empty looks worse than a
    /// window that is mostly tree.
    ///
    /// When the column is folded, the tree takes the whole window and the
    /// splitter sits on its right edge; dragging that splitter back brings the
    /// column in, which is the way out of a window too narrow for both.
    pub(crate) fn effective_sidebar_width(&self, viewport_width: f32) -> f32 {
        if self.content_hidden(viewport_width) {
            // The tree has the window to itself. The splitter still sits on its
            // right edge, overlapping rather than taking width, because there
            // is no column for it to divide.
            return viewport_width.max(0.);
        }
        // Both columns are on screen. The tree keeps the width the user chose
        // and the column beside it gives ground instead: the column is the one
        // that may end up narrower than it would like.
        //
        // The tree may not claim the whole window, because the column still
        // has to be there.
        let ceiling = (viewport_width - 1.).max(SIDEBAR_MIN);
        self.sidebar_width
            .clamp(SIDEBAR_MIN, ceiling.min(SIDEBAR_MAX))
    }

    /// The width the tree takes while the splitter is being dragged.
    ///
    /// A drag is the user placing the boundary, so it is honoured exactly
    /// rather than clamped to the layout's own limits: that is how a column
    /// comes back into a window too narrow to hold it. The tree still keeps
    /// its own minimum, because it is navigation and is always on screen.
    fn dragged_sidebar_width(&self, viewport_width: f32) -> f32 {
        self.sidebar_width
            .clamp(SIDEBAR_MIN, viewport_width.max(SIDEBAR_MIN))
    }

    fn set_sidebar_width(&mut self, width: f32, _viewport_width: f32, cx: &mut Context<Self>) {
        // The splitter is the user placing the boundary, so the width is taken
        // as given and clamped only to what a tree can be. The layout's own
        // limits are applied when the tree is not being dragged.
        self.sidebar_width = width.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        cx.notify();
    }

    /// The button that folds the right-hand column away and brings it back.
    ///
    /// The channel tree is navigation and stays; this is the column beside it
    /// that goes. A window too narrow for both folds the column by itself, and
    /// then the button has nothing to say: widening the window brings it back
    /// on its own. So the button only appears when the column is showing and
    /// the user folded it on purpose, or when the window is wide enough for it
    /// to be worth folding.
    ///
    /// It sits in the top bar, clear of the traffic lights on the left and of
    /// the window edge on the right.
    fn render_content_toggle(
        &self,
        hidden: bool,
        too_narrow: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The panel icon says which way the column goes: the panel on the
        // right while it is showing, the panel on the left while it is folded
        // away and can be brought back.
        let icon = Icon::new(if hidden {
            IconName::PanelLeft
        } else {
            IconName::PanelRight
        })
        .with_size(px(14.))
        .text_color(rgb(MUTED));

        // Nothing to fold back into a window that cannot hold it.
        if hidden && too_narrow {
            return div()
                .absolute()
                .top_0()
                .right(px(0.))
                .size_0()
                .into_any_element();
        }

        div()
            .id("content-toggle")
            .absolute()
            .top_0()
            .right(px(12.))
            .h(px(HEADER_HEIGHT))
            .flex()
            .items_center()
            .px(px(6.))
            .rounded_md()
            .cursor_pointer()
            .hover(|this| this.bg(rgb(HOVER)))
            .on_mouse_down(MouseButton::Left, {
                cx.listener(|this, _, _, cx| {
                    this.content_collapsed = !this.content_collapsed;
                    // The button is the user saying so, so it overrides a
                    // pinned column in either direction.
                    this.content_pinned = false;
                    cx.notify();
                    // The button sits on top of the header, which is a drag
                    // region for the window. The click belongs to the button:
                    // without this it would also reach the header, and the
                    // button's press would drag the window along with it.
                    cx.stop_propagation();
                })
            })
            .child(icon)
            .into_any_element()
    }

    pub(crate) fn recompute_status(&mut self, window: &Window) {
        let text = self.status_text();
        let center = self
            .traffic_light_rect
            .map(|rect| rect.top + rect.height / 2.)
            .unwrap_or(HEADER_HEIGHT / 2.);
        let layout = typography::center_on(window, &text, 14., center);
        self.status_top = layout.top;
        self.status_baseline = layout.baseline;
        self.status_metrics = layout.metrics;
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.status_text();
        if status != self.status_cache {
            self.status_cache = status.clone();
            self.recompute_status(window);
        }
        let viewport_width: f32 = window.viewport_size().width.into();
        // While the splitter is being dragged the user's placement wins, even
        // if the window is too narrow for both columns: that is how a column
        // is brought back into it.
        let dragging = self.resizing;
        let content_hidden = !dragging && self.content_hidden(viewport_width);
        let too_narrow = viewport_width < CONTENT_COLLAPSE_WIDTH;
        // The channel tree is always on screen, so its width is the tree's
        // own; the column beside it may be folded away, and then the tree
        // takes the room that frees.
        let sidebar_width = if dragging {
            self.dragged_sidebar_width(viewport_width)
        } else {
            self.effective_sidebar_width(viewport_width)
        };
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
            self.render_settings(cx).into_any_element()
        } else {
            self.render_connection_log(cx).into_any_element()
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
            .on_action(cx.listener(|this, _: &crate::OpenSettings, _, cx| {
                this.show_settings = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &crate::Connect, window, cx| {
                this.open_connect(window, cx);
            }))
            .on_action(
                cx.listener(|this, action: &crate::DisconnectServer, window, cx| {
                    if this
                        .connection
                        .as_ref()
                        .is_some_and(|connection| connection.id == action.id)
                    {
                        this.disconnect_active(window, cx);
                    }
                }),
            )
            .child(self.render_channels(cx, sidebar_width))
            .children(
                (!content_hidden)
                    .then(|| div().id("splitter").w(px(1.)).h_full().bg(rgb(HAIRLINE))),
            )
            .children(dropdown_open.then(|| {
                div().absolute().top_0().left_0().size_full().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.language_dropdown_open = false;
                        cx.notify();
                    }),
                )
            }))
            .children((!content_hidden).then_some(right_pane))
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _cx| {
                        window.on_mouse_event({
                            let entity = entity.clone();
                            move |_: &MouseDownEvent, _, window, cx| {
                                if let Some(child) = entity.read(cx).connect_window {
                                    let parent = window::native_window_id(window);
                                    let _ = child.update(cx, |_, child_window, _| {
                                        if let Some(parent) = parent {
                                            window::raise_window_above(child_window, parent);
                                        }
                                    });
                                }
                            }
                        });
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
                                // A press on the title bar becomes a window
                                // move once the pointer has travelled. Asking
                                // for the move on the press alone starts a drag
                                // session that never begins, which AppKit
                                // complains about.
                                let moved = entity.update(cx, |this, _| {
                                    window_move::move_window_on_drag(
                                        &mut this.window_move,
                                        event,
                                        window,
                                    )
                                });
                                if moved {
                                    cx.stop_propagation();
                                }
                            }
                        });
                        window.on_mouse_event({
                            let entity = entity.clone();
                            move |_: &MouseUpEvent, _, _, cx| {
                                entity.update(cx, |this, _| {
                                    this.resizing = false;
                                    this.window_move.release();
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
                    .w(px(
                        (sidebar_width.max(HEADER_HEIGHT * 2.) - DIVIDER_HIT).max(0.)
                    ))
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
                        cx.listener(|this, event: &MouseDownEvent, _, _| {
                            this.window_move.press(event);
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
                        cx.listener(|this, event: &MouseDownEvent, _, _| {
                            this.window_move.press(event);
                        }),
                    ),
            )
            .child(self.render_content_toggle(content_hidden, too_narrow, cx))
            .child(
                // Sole owner of the splitter hit area: no header overlaps it.
                //
                // It stays even when the column is folded, sitting on the tree's
                // right edge: that is the way back. Dragging it left brings the
                // column in, which is what a window too narrow for both needs.
                div()
                    .id("splitter-handle")
                    .absolute()
                    .top_0()
                    .left(px(
                        (sidebar_width - DIVIDER_HIT).clamp(0., viewport_width - DIVIDER_HIT)
                    ))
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
                            this.resizing = true;
                            // Dragging the splitter is how a folded column comes
                            // back: the drag gives the column a width again, so
                            // it is no longer folded, and it stays that way even
                            // in a window too narrow to fold it by itself.
                            this.content_collapsed = false;
                            this.content_pinned = true;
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
            .children(self.show_settings.then(|| {
                div()
                    .id("settings-close")
                    .absolute()
                    .top(px(SETTINGS_PAD))
                    .right(px(SETTINGS_PAD))
                    .h(px(SETTINGS_TITLE_H))
                    .w(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .text_lg()
                    .text_color(rgb(MUTED))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_settings = false;
                        cx.notify();
                    }))
                    .child("×")
            }))
    }
}

pub fn open_window(cx: &mut App) {
    let bounds = Bounds::centered(None, gpui::size(px(1000.), px(700.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // A window with no floor can be dragged to a size where nothing is
            // legible. `setContentMinSize` is the AppKit convention for this,
            // and the floor is the width at which the channel tree still shows
            // a name and the log still shows a timestamp.
            window_min_size: Some(size(px(WINDOW_MIN_WIDTH), px(WINDOW_MIN_HEIGHT))),
            // The header draws and drags the title area itself. On macOS this
            // also stops AppKit from delaying titlebar clicks while
            // disambiguating double-clicks.
            is_movable: true,
            app_owns_titlebar_drag: true,
            titlebar: Some(TitlebarOptions {
                title: Some("LiteSpeak".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px(20.))),
            }),
            ..Default::default()
        },
        |window, cx| {
            // Done before the first frame so the layer never shows a scaled
            // frame during a live resize.
            window::pin_layer_contents(window);
            let show_drag_region = show_drag_region();
            let show_alignment_debug = show_alignment_debug();
            let language = cx.global::<LanguagePreference>().0;
            let status_text = i18n::not_connected(language);
            let status_layout = typography::center_on(window, status_text, 14., HEADER_HEIGHT / 2.);
            let status_baseline = status_layout.baseline;
            let status_metrics = status_layout.metrics;
            let status_top = status_layout.top;
            let desktop = cx.new(|cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window, cx);
                let desktop = Desktop {
                    focus_handle,
                    sidebar_width: 280.,
                    content_collapsed: false,
                    content_pinned: false,
                    resizing: false,
                    window_move: WindowMoveState::default(),
                    show_drag_region,
                    show_alignment_debug,
                    language,
                    status_top,
                    status_baseline,
                    status_metrics,
                    traffic_light_rect: None,
                    show_settings: false,
                    language_dropdown_open: false,
                    status_cache: i18n::not_connected(language).to_string(),
                    connection: None,
                    poll_task: None,
                    connect_window: None,
                    log_scroll: ScrollHandle::new(),
                    seen_log_revision: 0,
                };
                cx.observe_global_in::<LanguagePreference>(
                    window,
                    |this: &mut Desktop, window, cx| {
                        this.language = cx.global::<LanguagePreference>().0;
                        this.language_dropdown_open = false;
                        let connections = cx.global::<Connections>().0.clone();
                        cx.set_menus(app_menus(this.language, &connections));
                        this.recompute_status(window);
                        cx.notify();
                    },
                )
                .detach();
                desktop
            });
            let update = desktop.clone();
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
            cx.new(|_cx| WindowRoot::new(desktop))
        },
    )
    .detach();
}
