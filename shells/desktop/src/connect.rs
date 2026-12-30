//! The connect form window and the live session poll.

use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, Context, Entity, KeyDownEvent, MouseButton, MouseDownEvent, Render,
    WeakEntity, Window, WindowBounds, WindowOptions, div, point, prelude::*, px, rgb, rgba, size,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use litespeak_client::SessionConfig;

use crate::Connections;
use crate::LanguagePreference;
use crate::app::Desktop;
use crate::cloud_bookmarks::{self, BookmarkRow};
use crate::i18n::{self, Language};
use crate::install_app_menus;
use crate::session::Connection;
use crate::shortcuts::local;
use crate::theme::*;
use crate::window_root::WindowRoot;

const FORM_TOP_PAD: f32 = 8.;
const FORM_ROW_GAP: f32 = 12.;
const FOOTER_HEIGHT: f32 = 36.;
// Three fields and a footer with room for inline connection errors.
// An AppKit sheet starts animating as soon as it opens, so use its final size.
const CONNECT_WINDOW_HEIGHT: f32 = HEADER_HEIGHT
    + FORM_TOP_PAD
    + SETTINGS_PAD
    + 3. * CONTROL_HEIGHT
    + FOOTER_HEIGHT
    + 3. * FORM_ROW_GAP;

pub(crate) struct BookmarksWindow {
    parent: AnyWindowHandle,
    desktop: WeakEntity<Desktop>,
    handle: Option<AnyWindowHandle>,
    opening: bool,
}

impl gpui::Global for BookmarksWindow {}

impl BookmarksWindow {
    pub(crate) fn new(parent: AnyWindowHandle, desktop: WeakEntity<Desktop>) -> Self {
        Self {
            parent,
            desktop,
            handle: None,
            opening: false,
        }
    }
}

pub(crate) fn open_bookmarks_window(cx: &mut App) {
    let Some(owner) = cx.try_global::<BookmarksWindow>() else {
        return;
    };
    if owner.opening {
        return;
    }
    let parent = owner.parent;
    let desktop = owner.desktop.clone();
    let existing = owner.handle;
    if existing.is_some_and(|handle| {
        handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    }) {
        return;
    }
    if desktop.upgrade().is_none() {
        return;
    }
    cx.global_mut::<BookmarksWindow>().opening = true;
    let language = cx.global::<LanguagePreference>().0;
    let options = WindowOptions {
        kind: gpui::WindowKind::Normal,
        window_bounds: Some(WindowBounds::centered(None, size(px(540.), px(410.)), cx)),
        window_min_size: Some(size(px(510.), px(295.))),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(i18n::bookmarks_title(language).into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(18.), px(20.))),
        }),
        ..Default::default()
    };
    let task = cx.open_window(options, move |window, cx| {
        crate::window::pin_layer_contents(window);
        let handle = window.window_handle();
        let owner = cx.global_mut::<BookmarksWindow>();
        owner.handle = Some(handle);
        owner.opening = false;
        let content = cx.new(|cx| {
            if let Some(desktop) = desktop.upgrade() {
                cx.observe_release(&desktop, move |_: &mut ConnectWindow, _, cx| {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                })
                .detach();
            }
            ConnectWindow::new(
                window,
                cx,
                parent,
                desktop,
                language,
                ConnectWindowKind::Bookmarks,
            )
        });
        cx.new(|_| WindowRoot::new(content))
    });
    cx.spawn(async move |cx| {
        if task.await.is_err() {
            let _ = cx.update(|cx| {
                if let Some(owner) = cx.try_global::<BookmarksWindow>()
                    && owner.parent == parent
                {
                    cx.global_mut::<BookmarksWindow>().opening = false;
                }
            });
        }
    })
    .detach();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnectWindowKind {
    Connection,
    Bookmarks,
}

struct CloudSelection {
    account_uuid: String,
    bookmark: BookmarkRow,
}

pub(crate) struct ConnectWindow {
    parent: gpui::AnyWindowHandle,
    desktop: WeakEntity<Desktop>,
    kind: ConnectWindowKind,
    password_address: Option<String>,
    password_edited: bool,
    storage_failed: bool,
    language: Language,
    title_baseline: f32,
    title_metrics: Option<crate::typography::Metrics>,
    close_rect: Option<crate::window::DebugRect>,
    debug_alignment: bool,
    address: Entity<InputState>,
    nickname: Entity<InputState>,
    password: Entity<InputState>,
    error: Option<String>,
    server_picker_open: bool,
    server_picker_focus: gpui::FocusHandle,
    updating_inputs: bool,
    cloud_selection: Option<CloudSelection>,
    cloud_error: Option<String>,
    creating_bookmark: bool,
    bookmark_save_pending: Option<&'static str>,
}

impl ConnectWindow {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        parent: gpui::AnyWindowHandle,
        desktop: WeakEntity<Desktop>,
        language: Language,
        kind: ConnectWindowKind,
    ) -> Self {
        let debug_alignment = crate::debug::show_alignment_debug();
        let (saved, error) = match kind {
            ConnectWindowKind::Bookmarks => (Default::default(), None),
            ConnectWindowKind::Connection => match crate::persist::load() {
                Ok(saved) => (saved, None),
                Err(_) => (
                    crate::persist::load_metadata().unwrap_or_default(),
                    Some(i18n::storage_error(language).to_owned()),
                ),
            },
        };
        let address = cx.new(|cx| InputState::new(window, cx));
        let nickname = cx.new(|cx| InputState::new(window, cx));
        let password = cx.new(|cx| InputState::new(window, cx));
        password.update(cx, |state, cx| state.set_masked(true, window, cx));
        if !saved.address.is_empty() {
            address.update(cx, |state, cx| {
                state.set_value(saved.address.clone(), window, cx);
            });
        }
        if !saved.nickname.is_empty() {
            nickname.update(cx, |state, cx| {
                state.set_value(saved.nickname.clone(), window, cx);
            });
        }
        if !saved.password.is_empty() {
            password.update(cx, |state, cx| {
                state.set_value(saved.password.clone(), window, cx);
            });
        }
        address.update(cx, |state, cx| state.focus(window, cx));
        cx.subscribe_in(&address, window, Self::on_input_event)
            .detach();
        cx.subscribe_in(&nickname, window, Self::on_input_event)
            .detach();
        cx.subscribe_in(&password, window, Self::on_input_event)
            .detach();
        if let Some(desktop) = desktop.upgrade() {
            cx.observe_in(&desktop, window, |this, _, window, cx| {
                if this.cloud_selection.as_ref().is_some_and(|selected| {
                    this.cloud_account(cx)
                        .is_none_or(|account| account.report().uuid != selected.account_uuid)
                }) {
                    if let Some(selected) = this.cloud_selection.take()
                        && this.password_address.as_deref()
                            == Some(selected.bookmark.address.as_str())
                    {
                        this.updating_inputs = true;
                        this.password_address = None;
                        this.password_edited = false;
                        this.password
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        this.updating_inputs = false;
                    }
                    this.cloud_error = None;
                    cx.notify();
                }
                if let Some(command) = this.bookmark_save_pending
                    && this.cloud_account(cx).is_some_and(|account| {
                        !account.report().busy && account.report().command == command
                    })
                {
                    this.bookmark_save_pending = None;
                    this.open_server_picker(window, cx);
                }
                if this.kind == ConnectWindowKind::Bookmarks {
                    cx.notify();
                }
            })
            .detach();
        }
        if kind == ConnectWindowKind::Connection {
            cx.on_release(|this, cx| {
                let _ = this.desktop.update(cx, |desktop, cx| {
                    desktop.connect_dialog_open = false;
                    cx.notify();
                });
            })
            .detach();
        }

        let mut this = Self {
            title_baseline: 0.,
            title_metrics: None,
            close_rect: None,
            debug_alignment,
            parent,
            desktop,
            kind,
            password_address: (!saved.password.is_empty()).then(|| saved.address.trim().to_owned()),
            password_edited: false,
            storage_failed: error.is_some(),
            language,
            address,
            nickname,
            password,
            error,
            server_picker_open: false,
            server_picker_focus: cx.focus_handle(),
            updating_inputs: false,
            cloud_selection: None,
            cloud_error: None,
            creating_bookmark: false,
            bookmark_save_pending: None,
        };
        this.refresh_text_metrics(window);
        if kind == ConnectWindowKind::Bookmarks {
            this.open_server_picker(window, cx);
        }

        // The traffic-light position is applied after the window exists. Poll
        // it for a few frames, update only when the frame actually changes,
        // then keep the settled rect.
        let entity = cx.entity();
        check_close_position(window, entity, 6);
        this
    }

    fn refresh_text_metrics(&mut self, window: &Window) {
        let title = match self.kind {
            ConnectWindowKind::Connection => i18n::connections_menu(self.language),
            ConnectWindowKind::Bookmarks => i18n::bookmarks_title(self.language),
        };
        let layout = crate::typography::center_on(window, title, 14., HEADER_HEIGHT / 2.);
        self.title_baseline = layout.baseline;
        self.title_metrics = layout.metrics;
    }

    fn sync_close_rect(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let current = crate::window::close_button_rect(window);
        if self.close_rect == current {
            return false;
        }
        self.close_rect = current;
        cx.notify();
        true
    }

    fn on_input_event(
        &mut self,
        source: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.updating_inputs {
            return;
        }
        if matches!(event, InputEvent::Change) {
            if source == &self.address
                && self.password_address.as_deref() != Some(self.address.read(cx).value().trim())
            {
                self.password_address = None;
                self.password_edited = false;
                self.password
                    .update(cx, |state, cx| state.set_value("", window, cx));
            } else if source == &self.password {
                self.password_edited = true;
                self.password_address = Some(self.address.read(cx).value().trim().to_string());
            }
        }
        if matches!(event, InputEvent::PressEnter { .. }) {
            if self.creating_bookmark {
                self.save_cloud_bookmark(window, cx);
            } else {
                self.submit(window, cx);
            }
        }
    }

    fn open_server_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.server_picker_open = true;
        self.server_picker_focus.focus(window, cx);
        self.cloud_error = None;

        cx.notify();
    }

    fn cloud_account<'a>(&self, cx: &'a App) -> Option<&'a crate::account::Account> {
        self.desktop
            .upgrade()?
            .read(cx)
            .account
            .as_ref()
            .filter(|account| account.logged_in())
    }

    fn run_bookmark_command(
        &mut self,
        command: &str,
        args: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self.cloud_account(cx) else {
            return;
        };
        let error = account.session().exec(command, &args.to_string());
        self.cloud_error = (!error.is_empty()).then_some(error);
        cx.notify();
    }

    fn select_cloud_bookmark(
        &mut self,
        bookmark: &BookmarkRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self.cloud_account(cx) else {
            return;
        };
        let account_uuid = account.report().uuid.clone();
        let password = match account.session().account_bookmark(&bookmark.uuid) {
            Ok(Some(saved))
                if cloud_bookmarks::bookmark_address(&saved).as_deref()
                    == Some(bookmark.address.as_str()) =>
            {
                saved.server_password
            }
            Ok(_) => {
                self.cloud_error = Some(
                    local(
                        self.language,
                        "书签已变化，请刷新后重试。",
                        "This bookmark changed. Refresh and try again.",
                    )
                    .into(),
                );
                cx.notify();
                return;
            }
            Err(error) => {
                self.cloud_error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        self.updating_inputs = true;
        self.password_address = Some(bookmark.address.clone());
        self.password_edited = false;
        self.address.update(cx, |state, cx| {
            state.set_value(bookmark.address.clone(), window, cx)
        });
        self.nickname.update(cx, |state, cx| {
            state.set_value(bookmark.nickname.clone(), window, cx)
        });
        self.password
            .update(cx, |state, cx| state.set_value(password, window, cx));
        self.updating_inputs = false;
        self.cloud_selection = Some(CloudSelection {
            account_uuid,
            bookmark: bookmark.clone(),
        });
        self.cloud_error = None;
        self.error = None;
        self.creating_bookmark = false;
        self.close_server_picker(window, cx);
    }

    fn save_cloud_bookmark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(account) = self.cloud_account(cx) else {
            return;
        };
        let selected = self
            .cloud_selection
            .as_ref()
            .filter(|selected| {
                selected.account_uuid == account.report().uuid && selected.bookmark.writable
            })
            .map(|selected| selected.bookmark.clone());
        let address = self.address.read(cx).value().to_string();
        let Some((host, port)) = cloud_bookmarks::split_endpoint(&address) else {
            self.cloud_error = Some(
                local(
                    self.language,
                    "请输入有效的服务器地址和端口。",
                    "Enter a valid server address and port.",
                )
                .into(),
            );
            cx.notify();
            return;
        };
        let nickname = self.nickname.read(cx).value().trim().to_owned();
        let mut args = serde_json::json!({
            "address": host, "port": port, "nickname": nickname,
            "name": selected.as_ref().map(|row| row.name.as_str()).unwrap_or(host),
        });
        let Some(selected) = selected else {
            self.save_bookmark_command("sync_bookmark_create", args, cx);
            return;
        };
        if cloud_bookmarks::split_endpoint(&selected.address).is_none_or(|(old_host, old_port)| {
            !old_host.eq_ignore_ascii_case(host) || old_port != port
        }) {
            let original = account.session().account_bookmark(&selected.uuid);
            match original {
                Ok(Some(original))
                    if original.server_password.is_empty()
                        && original.default_channel_password.is_empty() => {}
                Ok(Some(_)) => {
                    self.cloud_error = Some(local(
                        self.language,
                        "该书签含有密码。请为新的服务器地址添加一个书签。",
                        "This bookmark has a password. Add a bookmark for the new server address.",
                    ).into());
                    cx.notify();
                    return;
                }
                _ => {
                    self.cloud_error = Some(
                        local(
                            self.language,
                            "无法读取原书签，请刷新后重试。",
                            "Could not read the original bookmark. Refresh and try again.",
                        )
                        .into(),
                    );
                    cx.notify();
                    return;
                }
            }
        }
        args["uuid"] = selected.uuid.into();
        let account_uuid = account.report().uuid.clone();
        let language = self.language;
        let response = window.prompt(
            gpui::PromptLevel::Info,
            local(language, "更新云端书签？", "Update cloud bookmark?"),
            Some(&selected.name),
            &[local(language, "更新", "Update"), i18n::cancel(language)],
            cx,
        );
        cx.spawn(async move |dialog, cx| {
            if response.await == Ok(0) {
                let _ = dialog.update(cx, |dialog, cx| {
                    if dialog
                        .cloud_account(cx)
                        .is_some_and(|account| account.report().uuid == account_uuid)
                    {
                        dialog.save_bookmark_command("sync_bookmark_edit", args, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn delete_cloud_bookmark(
        &mut self,
        bookmark: &BookmarkRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self.cloud_account(cx) else {
            return;
        };
        let account_uuid = account.report().uuid.clone();
        let uuid = bookmark.uuid.clone();
        let language = self.language;
        let response = window.prompt(
            gpui::PromptLevel::Warning,
            local(language, "移除云端书签？", "Remove cloud bookmark?"),
            Some(&bookmark.name),
            &[
                i18n::cancel(language),
                local(language, "移除书签", "Remove bookmark"),
            ],
            cx,
        );
        cx.spawn(async move |dialog, cx| {
            if response.await == Ok(1) {
                let _ = dialog.update(cx, |dialog, cx| {
                    if dialog
                        .cloud_account(cx)
                        .is_some_and(|account| account.report().uuid == account_uuid)
                    {
                        dialog.run_bookmark_command(
                            "sync_delete",
                            serde_json::json!({"uuid":uuid,"class":"BOOKMARK"}),
                            cx,
                        );
                    }
                });
            }
        })
        .detach();
    }

    fn render_bookmarks(
        &self,
        cloud_rows: Vec<cloud_bookmarks::Row>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let label = |zh, en| local(self.language, zh, en);
        let account = self.cloud_account(cx);
        let busy = account.is_some_and(|account| account.report().busy);
        let mut pane = div().flex().flex_col().gap_1();
        if account.is_none() {
            return pane
                .child(div().text_sm().text_color(rgb(MUTED)).child(label(
                    "登录 myTeamSpeak 后即可查看和管理书签。",
                    "Sign in to myTeamSpeak to view and manage bookmarks.",
                )))
                .child(
                    div()
                        .id("open-bookmark-account-settings")
                        .text_sm()
                        .text_color(rgb(TEXT))
                        .cursor_pointer()
                        .child(label("打开账号设置", "Open account settings"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let _ = this.parent.update(cx, |_, window, cx| {
                                let _ = this.desktop.update(cx, |desktop, cx| {
                                    desktop.show_settings = true;
                                    cx.notify();
                                });
                                window.activate_window();
                            });
                        })),
                );
        }
        if busy {
            pane = pane.child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(label("正在同步…", "Syncing…")),
            );
        } else if cloud_rows.is_empty() {
            pane = pane.child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(label("暂无书签", "No bookmarks yet")),
            );
        }
        let reported_error = account
            .map(|account| account.report())
            .filter(|report| {
                matches!(
                    report.command.as_str(),
                    "sync_list" | "sync_bookmark_create" | "sync_bookmark_edit" | "sync_delete"
                )
            })
            .map(|report| report.last_error.as_str())
            .filter(|error| !error.is_empty());
        let error = self.cloud_error.as_deref().or(reported_error);
        pane = pane.children(error.map(|error| {
            div()
                .text_xs()
                .text_color(rgb(DANGER))
                .child(error.to_owned())
        }));
        for row in cloud_rows {
            match row {
                cloud_bookmarks::Row::Folder { name, depth } => {
                    pane = pane.child(
                        div()
                            .pl(px((depth * 12) as f32))
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(name),
                    );
                }
                cloud_bookmarks::Row::Bookmark { bookmark, depth } => {
                    let chosen = bookmark.clone();
                    pane = pane.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .pl(px((depth * 12) as f32))
                            .child(
                                div()
                                    .id(gpui::SharedString::from(format!(
                                        "cloud-bookmark-{}",
                                        bookmark.uuid
                                    )))
                                    .flex_1()
                                    .min_w_0()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .truncate()
                                    .cursor_pointer()
                                    .hover(|row| row.bg(rgb(HOVER)))
                                    .child(format!("{} · {}", bookmark.name, bookmark.address))
                                    .when(!busy, |row| {
                                        row.on_click(cx.listener(move |this, _, window, cx| {
                                            this.select_cloud_bookmark(&chosen, window, cx)
                                        }))
                                    }),
                            )
                            .when(!busy && bookmark.writable, |row| {
                                row.child(
                                    div()
                                        .id(gpui::SharedString::from(format!(
                                            "remove-cloud-bookmark-{}",
                                            bookmark.uuid
                                        )))
                                        .px_2()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .cursor_pointer()
                                        .child(label("移除书签", "Remove bookmark"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.delete_cloud_bookmark(&bookmark, window, cx)
                                        })),
                                )
                            }),
                    );
                }
            }
        }
        pane
    }

    fn new_bookmark_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.updating_inputs = true;
        self.address
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.nickname
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.password
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.updating_inputs = false;
        self.password_address = None;
        self.password_edited = false;
        self.cloud_selection = None;
        self.cloud_error = None;
        self.error = None;
        self.creating_bookmark = true;
        self.close_server_picker(window, cx);
    }

    fn save_bookmark_command(
        &mut self,
        command: &'static str,
        args: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        if self.bookmark_save_pending.is_some()
            || self
                .cloud_account(cx)
                .is_none_or(|account| account.report().busy)
        {
            return;
        }
        self.run_bookmark_command(command, args, cx);
        if self.cloud_error.is_none() {
            self.bookmark_save_pending = Some(command);
        }
    }

    fn close_server_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.server_picker_open = false;
        let address = self.address.clone();
        window.on_next_frame(move |window, cx| {
            address.update(cx, |state, cx| state.focus(window, cx));
        });
        cx.notify();
    }

    fn render_server_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let label = |zh, en| local(self.language, zh, en);
        let account = self.cloud_account(cx);
        let rows = account
            .map(|account| cloud_bookmarks::rows(account.report()))
            .unwrap_or_default();
        let can_add = account.is_some_and(|account| !account.report().busy);
        let bookmarks = self.render_bookmarks(rows, cx);
        div()
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .gap_2()
            .p(px(SETTINGS_PAD))
            .pt(px(HEADER_HEIGHT))
            .track_focus(&self.server_picker_focus)
            .on_action(|_: &crate::OpenBookmarks, window, cx| {
                window.activate_window();
                cx.stop_propagation();
            })
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .child(i18n::bookmarks_title(self.language))
                    .when(can_add, |header| {
                        header.child(
                            div()
                                .id("add-bookmark")
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(SELECTED))
                                .cursor_pointer()
                                .child(label("添加书签", "Add bookmark"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.new_bookmark_form(window, cx)
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .id("cloud-bookmarks-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(bookmarks),
            )
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.address.read(cx).value().trim().to_string();
        if address.is_empty() {
            self.error = Some(i18n::address_required(self.language).to_string());
            cx.notify();
            return;
        }

        let nickname = self.nickname.read(cx).value().to_string();
        let nickname = if nickname.trim().is_empty() {
            "LiteSpeak".to_string()
        } else {
            nickname
        };
        let password = match self.password_address.as_deref() {
            Some(owner) if owner == address => self.password.read(cx).value().to_string(),
            _ => String::new(),
        };
        let cloud = if let Some(selection) = self
            .cloud_selection
            .as_ref()
            .filter(|selection| selection.bookmark.address == address)
        {
            let Some(account) = self
                .cloud_account(cx)
                .filter(|account| account.report().uuid == selection.account_uuid)
            else {
                self.error = Some(
                    local(
                        self.language,
                        "请重新登录并选择云端书签。",
                        "Sign in again and select the cloud bookmark.",
                    )
                    .into(),
                );
                cx.notify();
                return;
            };
            match account.session().account_bookmark(&selection.bookmark.uuid) {
                Ok(Some(bookmark))
                    if cloud_bookmarks::bookmark_address(&bookmark).as_deref()
                        == Some(address.as_str()) =>
                {
                    let identity = bookmark_identity(account.report(), &bookmark.identity_name);
                    Some((bookmark, identity))
                }
                Ok(_) => {
                    self.error = Some(
                        local(
                            self.language,
                            "书签已变化，请刷新后重新选择。",
                            "This bookmark changed. Refresh and select it again.",
                        )
                        .into(),
                    );
                    cx.notify();
                    return;
                }
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let account = self
            .desktop
            .upgrade()
            .and_then(|desktop| desktop.read(cx).account.as_ref());
        let preferred = cloud.as_ref().and_then(|(_, identity)| identity.clone());
        let identity = match connection_identity(account, preferred, &address, self.language) {
            Ok(identity) => identity,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        let save_failed = if cloud.is_none() {
            let saved = crate::persist::SavedConnection {
                address: address.clone(),
                nickname: nickname.clone(),
                password: password.clone(),
            };
            crate::persist::save_connection(
                &saved,
                self.storage_failed,
                self.password_edited && self.password_address.as_deref() == Some(address.as_str()),
            )
            .is_err()
        } else {
            false
        };
        let (channel, channel_password, announce_myts) = match cloud {
            Some((bookmark, _)) => (
                (!bookmark.default_channel.is_empty()).then_some(bookmark.default_channel),
                (!bookmark.default_channel_password.is_empty())
                    .then_some(bookmark.default_channel_password),
                bookmark.send_mytsid,
            ),
            None => (None, None, true),
        };
        let config = SessionConfig {
            identity,
            address,
            nickname,
            server_password: (!password.is_empty()).then_some(password),
            channel,
            channel_password,
            ..SessionConfig::default()
        };

        let result = self.parent.update(cx, |_, parent, cx| {
            self.desktop.update(cx, |desktop, cx| {
                desktop.start_connection(config, announce_myts, false, parent, cx)?;
                if save_failed {
                    if let Some(connection) = &mut desktop.connection {
                        connection.push_error(i18n::connection_save_failed(desktop.language));
                    }
                    cx.notify();
                }
                Ok(())
            })
        });
        match result {
            Ok(Ok(Ok(()))) if self.kind == ConnectWindowKind::Bookmarks => {
                self.open_server_picker(window, cx);
                let _ = self
                    .parent
                    .update(cx, |_, window, _| window.activate_window());
            }
            Ok(Ok(Ok(()))) => window.remove_window(),
            Ok(Ok(Err(error))) => {
                self.error = Some(error);
                cx.notify();
            }
            Ok(Err(error)) | Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }
}

impl Render for ConnectWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = self.language;
        let close_center = self
            .close_rect
            .map(|rect| rect.top + rect.height / 2.)
            .unwrap_or(HEADER_HEIGHT / 2.);
        let title_top = self
            .title_metrics
            .map(|metrics| metrics.top_for_center(close_center, self.title_baseline))
            .unwrap_or(close_center - 10.);
        let close = self.close_rect.filter(|_| self.debug_alignment);
        let title_ink = if self.debug_alignment {
            let width: f32 = window.viewport_size().width.into();
            self.title_metrics.map(|metrics| crate::window::DebugRect {
                left: (width - metrics.width) / 2.,
                top: title_top + metrics.ink_top_from_line_top(self.title_baseline),
                width: metrics.width,
                height: metrics.ink_height,
            })
        } else {
            None
        };
        let centre_y = close.map(|rect| rect.top + rect.height / 2.);

        if self.server_picker_open {
            return self.render_server_picker(cx).into_any_element();
        }
        let can_save_bookmark = self.kind == ConnectWindowKind::Bookmarks
            && self.bookmark_save_pending.is_none()
            && self
                .cloud_account(cx)
                .is_some_and(|account| !account.report().busy)
            && self
                .cloud_selection
                .as_ref()
                .is_none_or(|selected| selected.bookmark.writable);
        let error = self
            .cloud_error
            .as_deref()
            .or(self.error.as_deref())
            .unwrap_or("");
        let window_height: f32 = window.viewport_size().height.into();
        let window_width: f32 = window.viewport_size().width.into();
        let row_top =
            window_height - SETTINGS_PAD - FOOTER_HEIGHT + (FOOTER_HEIGHT - CONTROL_HEIGHT) / 2.;
        let row_center = row_top + CONTROL_HEIGHT / 2.;
        let error_ink = if self.debug_alignment && !error.is_empty() {
            let error_center = row_center;
            let layout = crate::typography::center_on(window, error, 14., error_center);
            layout.metrics.map(|metrics| crate::window::DebugRect {
                left: SETTINGS_PAD,
                top: layout.top + metrics.ink_top_from_line_top(layout.baseline),
                width: metrics.width,
                height: metrics.ink_height,
            })
        } else {
            None
        };
        let button_rect = self.debug_alignment.then_some(crate::window::DebugRect {
            left: window_width - SETTINGS_PAD - 120.,
            top: row_top,
            width: 120.,
            height: CONTROL_HEIGHT,
        });
        let row_line = self.debug_alignment.then_some(row_center);

        div()
            .relative()
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .when(self.kind == ConnectWindowKind::Bookmarks, |root| {
                root.on_action(|_: &crate::OpenBookmarks, window, cx| {
                    window.activate_window();
                    cx.stop_propagation();
                })
            })
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if this.kind == ConnectWindowKind::Bookmarks {
                        this.open_server_picker(window, cx);
                    } else {
                        window.remove_window();
                    }
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key != "tab" {
                    return;
                }
                if event.keystroke.modifiers.shift {
                    window.focus_prev(cx);
                } else if !event.keystroke.modifiers.modified() {
                    window.focus_next(cx);
                } else {
                    return;
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    .h(px(HEADER_HEIGHT))
                    .flex_none()
                    .w_full()
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(title_top))
                            .text_center()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(if self.kind == ConnectWindowKind::Bookmarks {
                                i18n::bookmarks_title(language)
                            } else {
                                i18n::connections_menu(language)
                            }),
                    ),
            )
            .child(
                div()
                    .relative()
                    .px(px(SETTINGS_PAD))
                    .pt(px(FORM_TOP_PAD))
                    .pb(px(SETTINGS_PAD))
                    .flex()
                    .flex_1()
                    .flex_col()
                    .gap(px(FORM_ROW_GAP))
                    .child(field(i18n::address_label(language), &self.address))
                    .child(field(i18n::nickname_label(language), &self.nickname))
                    .child(field(i18n::password_label(language), &self.password))
                    .child(
                        div()
                            .h(px(FOOTER_HEIGHT))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .text_sm()
                                    .line_height(px(16.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(rgba(0xE06C6CFF))
                                            .child(error.to_owned()),
                                    ),
                            )
                            .when(can_save_bookmark, |footer| {
                                footer.child(
                                    div()
                                        .id("save-current-bookmark")
                                        .px_3()
                                        .h(px(CONTROL_HEIGHT))
                                        .flex()
                                        .items_center()
                                        .rounded_md()
                                        .bg(rgb(SELECTED))
                                        .cursor_pointer()
                                        .text_sm()
                                        .text_color(rgb(TEXT))
                                        .child(local(language, "保存书签", "Save bookmark"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.save_cloud_bookmark(window, cx)
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .id("connect-cancel")
                                    .px_3()
                                    .h(px(CONTROL_HEIGHT))
                                    .flex()
                                    .items_center()
                                    .rounded_md()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .cursor_pointer()
                                    .hover(|this| this.bg(rgb(HOVER)))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if this.kind == ConnectWindowKind::Bookmarks {
                                            this.open_server_picker(window, cx);
                                        } else {
                                            window.remove_window();
                                        }
                                    }))
                                    .child(if self.kind == ConnectWindowKind::Bookmarks {
                                        local(language, "返回书签", "Back to bookmarks")
                                    } else {
                                        i18n::cancel(language)
                                    }),
                            )
                            .when(!self.creating_bookmark, |footer| {
                                footer.child(
                                    div()
                                        .id("connect-submit")
                                        .w(px(120.))
                                        .h(px(CONTROL_HEIGHT))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_md()
                                        .bg(rgb(SELECTED))
                                        .border_1()
                                        .border_color(rgb(HAIRLINE))
                                        .cursor_pointer()
                                        .text_sm()
                                        .text_color(rgb(TEXT))
                                        .hover(|this| this.bg(rgb(HOVER)))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit(window, cx)
                                        }))
                                        .child(i18n::connect_button(language)),
                                )
                            }),
                    ),
            )
            .children(close.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0xFFC000CC))
            }))
            .children(title_ink.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0x66CCFFCC))
            }))
            .children(centre_y.map(|y| {
                div()
                    .absolute()
                    .left_0()
                    .top(px(y))
                    .w_full()
                    .h(px(1.))
                    .bg(rgba(0xFF4444CC))
            }))
            .children(error_ink.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0x66CCFFCC))
            }))
            .children(button_rect.map(|rect| {
                div()
                    .absolute()
                    .left(px(rect.left))
                    .top(px(rect.top))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border_1()
                    .border_color(rgba(0xFFC000CC))
            }))
            .children(row_line.map(|y| {
                div()
                    .absolute()
                    .left_0()
                    .top(px(y))
                    .w_full()
                    .h(px(1.))
                    .bg(rgba(0x44FF88CC))
            }))
            .into_any_element()
    }
}

impl Desktop {
    /// The prompt's field was used.
    fn on_password_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::PressEnter { .. }) {
            self.submit_channel_password(cx);
        }
    }

    pub(crate) fn can_send_chat(&self) -> bool {
        self.connection.as_ref().is_some_and(|c| {
            c.is_connected()
                && c.session.is_some()
                && !c.ended
                && c.outgoing.is_none()
                && (self.chat_scope != crate::chat::ChatScope::Private
                    || (!self.chat_peer_uid.is_empty()
                        && c.snapshot.users.iter().any(|user| {
                            user.id == self.chat_peer && user.uid == self.chat_peer_uid
                        })))
                && c.recipient(self.chat_scope, self.chat_peer).is_some()
        })
    }

    pub(crate) fn on_chat_input(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::PressEnter { shift: false, .. })
            && !input.read(cx).is_composing()
        {
            self.send_chat_message(window, cx);
        }
    }

    pub(crate) fn send_chat_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send_chat() || self.chat_input.read(cx).is_composing() {
            return;
        }
        let text = self.chat_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        let Some(recipient) = connection.recipient(self.chat_scope, self.chat_peer) else {
            return;
        };
        connection.send_chat(recipient, text);
        self.chat_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    pub(crate) fn select_private_chat(
        &mut self,
        peer: crate::chat::PeerKey,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_chat_draft(cx);
        let draft = self
            .chat_drafts
            .get(&(crate::chat::ChatScope::Private, peer.clone()))
            .cloned()
            .unwrap_or_default();
        self.chat_peer = peer.id;
        self.chat_peer_uid = peer.uid.clone();
        self.chat_scope = crate::chat::ChatScope::Private;
        if let Some(conversation) = self.private_chats.iter_mut().find(|c| c.peer == peer) {
            conversation.unread = 0;
        } else {
            self.private_chats.push(crate::chat::PrivateConversation {
                peer,
                name,
                unread: 0,
                last_sequence: 0,
            });
        }
        self.chat_input
            .update(cx, |state, cx| state.set_value(draft, window, cx));
        self.set_chat_placeholder(window, cx);
        self.seen_chat_sequence = None;
        self.chat_scroll.scroll_to_bottom();
    }

    pub(crate) fn select_chat_scope(
        &mut self,
        scope: crate::chat::ChatScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_chat_draft(cx);
        self.chat_scope = scope;
        let peer = if scope == crate::chat::ChatScope::Private {
            crate::chat::PeerKey {
                id: self.chat_peer,
                uid: self.chat_peer_uid.clone(),
            }
        } else {
            crate::chat::PeerKey {
                id: 0,
                uid: String::new(),
            }
        };
        let draft = self
            .chat_drafts
            .get(&(scope, peer))
            .cloned()
            .unwrap_or_default();
        self.chat_input
            .update(cx, |state, cx| state.set_value(draft, window, cx));
        self.set_chat_placeholder(window, cx);
        self.seen_chat_sequence = None;
        self.chat_scroll.scroll_to_bottom();
    }

    fn save_chat_draft(&mut self, cx: &mut Context<Self>) {
        let peer = if self.chat_scope == crate::chat::ChatScope::Private {
            crate::chat::PeerKey {
                id: self.chat_peer,
                uid: self.chat_peer_uid.clone(),
            }
        } else {
            crate::chat::PeerKey {
                id: 0,
                uid: String::new(),
            }
        };
        let key = (self.chat_scope, peer);
        let text = self.chat_input.read(cx).value().to_string();
        if text.is_empty() {
            self.chat_drafts.remove(&key);
        } else {
            self.chat_drafts.insert(key, text);
        }
    }

    /// Folds a channel's member list away, or unfolds it.
    ///
    /// Everything starts expanded. Folding one channel says nothing about
    /// the others, so the folded set is the state: a channel that is not in
    /// it shows its members.
    pub(crate) fn toggle_channel_folded(&mut self, channel_id: i64) {
        if !self.folded_channels.remove(&channel_id) {
            self.folded_channels.insert(channel_id);
        }
        // The animation is keyed by this count: every click starts a fresh
        // one from the state the last one settled on.
        let toggles = self.fold_animations.entry(channel_id).or_insert(0);
        *toggles = toggles.wrapping_add(1);
    }

    /// A click on a channel name.
    ///
    /// A single click selects nothing and does nothing: only a double click
    /// asks to move into the channel. The count comes from the platform, which
    /// counts the clicks itself.
    pub(crate) fn on_channel_name_click(
        &mut self,
        event: &MouseDownEvent,
        channel_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !asks_for_channel(event) {
            return;
        }
        cx.stop_propagation();
        self.request_channel(channel_id, window, cx);
    }

    /// Asks the server to move this client into a channel.
    ///
    /// A channel with a password cannot be entered without one, so the move
    /// waits for the password: the prompt is a layer over the window, and the
    /// move goes out once the password is given.
    pub(crate) fn request_channel(
        &mut self,
        channel_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = &self.connection else {
            return;
        };
        let Some(channel) = connection
            .snapshot
            .channels
            .iter()
            .find(|channel| channel.id == channel_id)
        else {
            return;
        };

        if !channel.has_password {
            self.join_channel(channel_id, None);
            return;
        }

        let password = cx.new(|cx| InputState::new(window, cx));
        password.update(cx, |state, cx| state.set_masked(true, window, cx));
        // Enter in the field is the same gesture as the button.
        cx.subscribe_in(&password, window, Self::on_password_event)
            .detach();
        self.password_prompt = Some(crate::app::ChannelPrompt {
            channel_id: Some(channel_id),
            channel_name: channel.name.clone(),
            password: password.clone(),
        });
        // The prompt is a question, so the field that answers it has the
        // keyboard: the user should be able to type straight away.
        password.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn open_privilege_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .connection
            .as_ref()
            .is_some_and(|c| c.is_connected() && !c.ended)
        {
            return;
        }
        let password = cx.new(|cx| InputState::new(window, cx));
        password.update(cx, |state, cx| state.set_masked(true, window, cx));
        cx.subscribe_in(&password, window, Self::on_password_event)
            .detach();
        self.password_prompt = Some(crate::app::ChannelPrompt {
            channel_id: None,
            channel_name: String::new(),
            password: password.clone(),
        });
        password.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Sends the move into a channel.
    pub(crate) fn join_channel(&mut self, channel_id: i64, password: Option<String>) {
        let Some(connection) = &self.connection else {
            return;
        };
        let error = connection.exec(
            "join_channel",
            &join_channel_args(channel_id, password.as_deref()),
        );
        if !error.is_empty() {
            self.connection
                .as_mut()
                .expect("the connection is there")
                .push_error(&error);
        }
    }

    pub(crate) fn open_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connect_dialog_open {
            return;
        }
        self.connect_dialog_open = true;
        self.push_to_talk_active = false;
        self.apply_audio_state();
        cx.notify();
        let parent = window.window_handle();
        let desktop = cx.entity().downgrade();
        let language = self.language;
        let options = WindowOptions {
            kind: gpui::WindowKind::Dialog,
            window_bounds: Some(WindowBounds::centered(
                None,
                size(px(520.), px(CONNECT_WINDOW_HEIGHT)),
                cx,
            )),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(i18n::connections_menu(language).into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px(20.))),
            }),
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        let desktop_for_handle = desktop.clone();
        let window_task = cx.open_window(options, move |window, cx| {
            crate::window::pin_layer_contents(window);
            crate::window::hide_minimize_and_zoom(window);
            let content = cx.new(|cx| {
                ConnectWindow::new(
                    window,
                    cx,
                    parent,
                    desktop.clone(),
                    language,
                    ConnectWindowKind::Connection,
                )
            });
            cx.new(|_cx| WindowRoot::new(content))
        });
        cx.spawn(async move |_this, cx| {
            if window_task.await.is_err() {
                let _ = desktop_for_handle.update(cx, |this, cx| {
                    this.connect_dialog_open = false;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn start_connection(
        &mut self,
        config: SessionConfig,
        announce_myts: bool,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let address = config.address.clone();
        // A signed-in account is announced on the join, which is what tells
        // other clients this one has a myTeamSpeak identity at all.
        let account = self.account.as_ref().filter(|account| account.logged_in());
        let id = self
            .blank_server_tab
            .filter(|_| !new_tab)
            .unwrap_or_else(crate::server_tabs::next_server_tab_id);
        let connection = Connection::connect(
            id,
            config,
            address,
            account.map(|account| account.session()),
            announce_myts,
        )?;
        if new_tab {
            self.park_current_tab(cx);
        }
        self.reset_session(window, cx);
        self.connection = Some(connection);
        if new_tab {
            self.server_tab_scroll
                .scroll_to_item(self.inactive_tabs.len());
        }
        self.voice_input_fallback = false;
        self.voice_output_fallback = false;
        self.start_audio();
        self.recompute_status(window);
        self.sync_connections(cx);

        cx.notify();
        Ok(())
    }

    /// Opens the microphone and the speaker for the connection that just
    /// opened.
    ///
    /// A device that will not open is logged and the rest of the shell carries
    /// on: a client without a microphone is a listener, which is still a
    /// perfectly good way to be on a server.
    pub(crate) fn start_audio(&mut self) {
        self.microphone_test.stop_monitor();
        if let Some(audio) = self.audio.take() {
            audio.set_microphone_open(false);
        }
        let Some(session) = self
            .connection
            .as_ref()
            .filter(|c| !c.ended)
            .and_then(|c| c.session.as_ref())
        else {
            return;
        };
        let (audio, failures) = crate::audio::Audio::start(
            session.voice(),
            if self.voice_input_fallback {
                None
            } else {
                self.voice_preferences.input_device.as_deref()
            },
            if self.voice_output_fallback {
                None
            } else {
                self.voice_preferences.output_device.as_deref()
            },
        );
        if let Some(connection) = self.connection.as_mut() {
            for failure in failures {
                connection.push_device_error(failure.key());
            }
        }
        self.audio = Some(audio);
        self.apply_audio_state();
    }

    /// Follows the snapshot: the server's answer is what the devices obey.
    ///
    /// The controls already go through the server, so this is the one place
    /// that decides whether the microphone is captured and the speaker plays.
    /// A refused mute therefore leaves the device as it was, which matches the
    /// button.
    pub(crate) fn apply_audio_state(&self) {
        let (Some(connection), Some(audio)) = (&self.connection, &self.audio) else {
            return;
        };
        // A microphone that is open before this client has a channel has
        // nothing to send to: every frame would be encoded and dropped. The
        // device is open from the moment the connection starts, so the
        // permission prompt comes when the user clicks connect, but capture
        // begins when there is a channel to speak in.
        let joined = connection.is_connected() && connection.snapshot.own_channel_id.is_some();
        let preferences = &self.voice_preferences;
        audio.set_capture_processing(
            preferences.gate(),
            preferences.noise_suppression && !self.skip_current_channel_processing(),
            preferences.skip_opus_music_processing,
        );
        audio.monitor_muted_speech(
            joined && connection.snapshot.input_muted && !self.microphone_test.is_active(),
        );
        audio.set_microphone_open(
            joined
                && !connection.snapshot.input_muted
                && !self.microphone_test.is_active()
                && (!self.voice_preferences.push_to_talk || self.push_to_talk_active),
        );
        audio.set_speaker_open(!connection.snapshot.output_muted);
    }

    pub(crate) fn skip_current_channel_processing(&self) -> bool {
        self.voice_preferences.skip_opus_music_processing
            && self.connection.as_ref().is_some_and(|connection| {
                connection.is_connected()
                    && connection.snapshot.channels.iter().any(|channel| {
                        Some(channel.id) == connection.snapshot.own_channel_id
                            && channel.codec == "opus_music"
                    })
            })
    }

    /// Flips one of this client's own states on the server.
    ///
    /// The button follows the snapshot rather than guessing: the server
    /// answers with a `clientupdate` and the snapshot carries it back, so a
    /// refusal leaves the button where it was — which is the honest answer.
    pub(crate) fn toggle_control(&mut self, control: crate::app::SelfControl) {
        let Some(connection) = &mut self.connection else {
            return;
        };
        if connection.session.is_none() {
            // The demo's connection has no server behind it, so the switch is
            // local: nothing else will ever move it.
            let snapshot = &mut connection.snapshot;
            match control {
                crate::app::SelfControl::Mic => {
                    snapshot.input_muted = !snapshot.input_muted;
                }
                crate::app::SelfControl::Speaker => {
                    snapshot.output_muted = !snapshot.output_muted;
                }
                crate::app::SelfControl::Away => snapshot.away = !snapshot.away,
            }
            snapshot.rev = snapshot.rev.wrapping_add(1);
            return;
        }
        let snapshot = &connection.snapshot;
        let (name, args) = match control {
            crate::app::SelfControl::Mic => (
                "set_input_muted",
                format!(r#"{{"muted":{}}}"#, !snapshot.input_muted),
            ),
            crate::app::SelfControl::Speaker => (
                "set_output_muted",
                format!(r#"{{"muted":{}}}"#, !snapshot.output_muted),
            ),
            crate::app::SelfControl::Away => {
                ("set_away", format!(r#"{{"away":{}}}"#, !snapshot.away))
            }
        };
        let error = connection.exec(name, &args);
        if !error.is_empty() {
            self.connection
                .as_mut()
                .expect("the connection is there")
                .push_error(&error);
        }
    }

    /// Says goodbye on everything this window owns.
    ///
    /// Quitting ends the process moments later, so a session still held at
    /// that point would have its runtime torn down with the goodbye still
    /// queued. Closing here is what makes quitting a clean leave.
    pub(crate) fn close_everything(&mut self) {
        self.poll_task.take();
        self.microphone_test = Default::default();
        // The devices go first: a stream still pushing into a session that is
        // being closed is a callback on a queue nobody will read.
        self.audio = None;
        self.connection.take();
        self.blank_server_tab = None;
        self.inactive_tabs.clear();
    }

    pub(crate) fn reset_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.push_to_talk_active = false;
        self.microphone_test.stop();
        self.audio = None;
        self.connection = None;
        self.blank_server_tab = None;
        self.connection_menu_error = None;
        self.password_prompt = None;
        self.channel_name_prompt = None;
        self.management_prompt = None;
        self.disarm_background_talk();
        self.folded_channels.clear();
        self.fold_animations.clear();
        self.chat_selected = None;
        self.chat_peer = 0;
        self.chat_peer_uid.clear();
        self.private_chats.clear();
        self.chat_drafts.clear();
        self.chat_scope = crate::chat::ChatScope::Server;
        self.seen_chat_sequence = None;
        self.seen_log_revision = 0;
        self.chat_scroll = gpui::ScrollHandle::new();
        self.demo_status = None;
        self.chat_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.set_chat_placeholder(window, cx);
    }

    pub(crate) fn status_text(&self) -> String {
        if let Some(error) = &self.connection_menu_error {
            return error.clone();
        }
        let Some(connection) = &self.connection else {
            return i18n::not_connected(self.language).to_string();
        };
        if connection.is_connected() {
            if connection.snapshot.server.name.is_empty() {
                connection.address.clone()
            } else {
                connection.snapshot.server.name.clone()
            }
        } else if connection.failed {
            if connection.was_connected {
                i18n::connection_lost(self.language).to_string()
            } else {
                i18n::connection_failed(self.language).to_string()
            }
        } else if connection.ended {
            i18n::not_connected(self.language).to_string()
        } else {
            i18n::connecting(self.language).to_string()
        }
    }

    pub(crate) fn sync_connections(&self, cx: &mut App) {
        let mut entries: Vec<_> = self
            .connection
            .iter()
            .chain(
                self.inactive_tabs
                    .iter()
                    .filter_map(|tab| tab.connection.as_ref()),
            )
            .filter(|connection| !connection.ended && !connection.failed)
            .map(|connection| crate::ConnectionSummary {
                id: connection.id,
                label: connection.label(),
            })
            .collect();
        entries.sort_by_key(|entry| entry.id);
        if cx
            .try_global::<Connections>()
            .is_some_and(|current| current.0 == entries)
        {
            return;
        }
        cx.set_global(Connections(entries));
        self.refresh_native_menus(cx);
    }

    fn sync_bookmark_menu(&self, cx: &mut App) {
        let entries: Vec<_> = self
            .account
            .as_ref()
            .filter(|account| account.logged_in())
            .into_iter()
            .flat_map(|account| {
                let report = account.report();
                cloud_bookmarks::rows(report)
                    .into_iter()
                    .filter_map(|row| {
                        let cloud_bookmarks::Row::Bookmark { bookmark, .. } = row else {
                            return None;
                        };
                        Some(crate::BookmarkMenuEntry {
                            account_uuid: report.uuid.clone(),
                            uuid: bookmark.uuid,
                            name: bookmark.name,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        if cx
            .try_global::<crate::BookmarkMenu>()
            .is_some_and(|current| current.0 == entries)
        {
            return;
        }
        cx.set_global(crate::BookmarkMenu(entries));
        self.refresh_native_menus(cx);
    }

    fn refresh_native_menus(&self, cx: &mut App) {
        let connections = cx
            .try_global::<Connections>()
            .map(|current| current.0.as_slice())
            .unwrap_or(&[]);
        let bookmarks = cx
            .try_global::<crate::BookmarkMenu>()
            .map(|current| current.0.as_slice())
            .unwrap_or(&[]);
        install_app_menus(cx, self.language, connections, bookmarks);
    }

    pub(crate) fn start_poll(&mut self, window: gpui::AnyWindowHandle, cx: &mut Context<Self>) {
        self.poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let poll = this.update(cx, |this, cx| {
                    let notification_language = this.notification_language(cx);
                    // The account first: a login decides whether account avatars
                    // can be fetched at all, and the connection's fetcher is
                    // told before it polls.
                    let mut changed = false;
                    if this.microphone_test.is_active() {
                        if let Some(result) = this.microphone_test.poll() {
                            this.voice_error = match result {
                                crate::audio::MicTestEnd::Finished => None,
                                crate::audio::MicTestEnd::CaptureFailed => {
                                    Some(i18n::microphone_test_lost(this.language).into())
                                }
                                crate::audio::MicTestEnd::PlaybackFailed(error) => Some(error),
                            };
                            this.apply_audio_state();
                        }
                        cx.notify();
                    }
                    let monitor = this.show_settings
                        && cx.active_window() == Some(window)
                        && !this.microphone_test.is_active();
                    let using_call_input = this
                        .audio
                        .as_ref()
                        .is_some_and(|audio| audio.set_input_monitoring(monitor));
                    let input_device = this
                        .voice_preferences
                        .input_device
                        .as_deref()
                        .filter(|_| !this.voice_input_fallback);
                    let local_monitor = this
                        .microphone_test
                        .poll_monitor(monitor && !using_call_input, input_device);
                    if using_call_input || local_monitor {
                        cx.notify();
                    }
                    let account_changed =
                        this.account.as_mut().is_some_and(|account| account.poll());
                    if account_changed {
                        this.sync_bookmark_menu(cx);
                        changed = true;
                    }
                    if let Some(account) = &mut this.account {
                        changed |= account.poll_avatar(cx);
                    }
                    let signed_in = this
                        .account
                        .as_ref()
                        .is_some_and(|account| account.logged_in());
                    if signed_in
                        && !this.account_seen_signed_in
                        && let Some(connection) = &mut this.connection
                    {
                        connection.avatars.on_signed_in();
                    }
                    this.account_seen_signed_in = signed_in;
                    if let Some(account) = &this.account {
                        // Only a signed-in account can resolve an account
                        // avatar; asking without one would record every
                        // member's picture as refused.
                        let source = account
                            .logged_in()
                            .then(|| account.avatar_source())
                            .flatten();
                        if let Some(connection) = &mut this.connection {
                            connection.avatar_source = source.clone();
                        }
                        for connection in this
                            .inactive_tabs
                            .iter_mut()
                            .filter_map(|tab| tab.connection.as_mut())
                        {
                            connection.avatar_source = source.clone();
                        }
                    }
                    for connection in this
                        .inactive_tabs
                        .iter_mut()
                        .filter_map(|tab| tab.connection.as_mut())
                    {
                        changed |= connection.poll();
                        for cue in connection.notification_cues.drain(..) {
                            cue.play(
                                notification_language,
                                false,
                                this.voice_preferences.output_device.as_deref(),
                            );
                        }
                        connection.avatars.invalidate_refreshed_pictures(cx);
                    }
                    let Some(connection) = &mut this.connection else {
                        if changed {
                            this.sync_connections(cx);
                            cx.notify();
                        }
                        return;
                    };
                    changed |= connection.poll();
                    for cue in connection.notification_cues.drain(..) {
                        cue.play(
                            notification_language,
                            true,
                            this.voice_preferences.output_device.as_deref(),
                        );
                    }
                    connection.avatars.invalidate_refreshed_pictures(cx);
                    if std::mem::take(&mut connection.open_error_log) {
                        reveal_server_chat(cx);
                    }
                    let audio_failures = this
                        .audio
                        .as_ref()
                        .map(crate::audio::Audio::take_failures)
                        .unwrap_or_default();
                    if this
                        .audio
                        .as_ref()
                        .is_some_and(crate::audio::Audio::take_muted_speech)
                    {
                        crate::notifications::play(
                            "stop_talking",
                            notification_language,
                            this.voice_preferences.output_device.as_deref(),
                        );
                    }
                    let mut restart_audio = false;
                    for failure in audio_failures {
                        connection.push_device_error(failure.key());
                        #[cfg(target_os = "macos")]
                        {
                            this.shortcut_editor.background_armed = false;
                        }
                        this.push_to_talk_active = false;
                        let fallback = match failure {
                            crate::audio::AudioFailure::Microphone => {
                                &mut this.voice_input_fallback
                            }
                            crate::audio::AudioFailure::Speaker => &mut this.voice_output_fallback,
                        };
                        restart_audio |= !*fallback;
                        *fallback = true;
                        changed = true;
                    }
                    if !connection.is_connected() {
                        this.management_prompt = None;
                        #[cfg(target_os = "macos")]
                        {
                            this.shortcut_editor.background_armed = false;
                        }
                        this.push_to_talk_active = false;
                        if let Some(audio) = this.audio.as_ref() {
                            audio.set_microphone_open(false);
                        }
                    }
                    if connection.ended {
                        this.audio = None;
                        restart_audio = false;
                    }
                    if changed {
                        this.refresh_private_chats();
                        this.sync_connections(cx);
                        cx.notify();
                    }
                    this.refresh_changed_files(cx);
                    this.apply_audio_state();
                    if restart_audio {
                        this.start_audio();
                    }
                });
                if poll.is_err() {
                    break;
                }
            }
        }));
    }
}

pub(crate) fn reveal_server_chat(cx: &mut App) {
    let Some(owner) = cx.try_global::<BookmarksWindow>() else {
        return;
    };
    let parent = owner.parent;
    let desktop = owner.desktop.clone();
    cx.defer(move |cx| {
        let _ = parent.update(cx, |_, window, cx| {
            let _ = desktop.update(cx, |desktop, cx| {
                if desktop.chat_scope != crate::chat::ChatScope::Server {
                    desktop.select_chat_scope(crate::chat::ChatScope::Server, window, cx);
                    cx.notify();
                } else {
                    desktop.chat_scroll.scroll_to_bottom();
                    cx.notify();
                }
            });
        });
    });
}

pub(crate) fn connect_from_bookmark_menu(action: &crate::ConnectBookmark, cx: &mut App) {
    let Some(owner) = cx.try_global::<BookmarksWindow>() else {
        return;
    };
    let parent = owner.parent;
    let desktop = owner.desktop.clone();
    let action = action.clone();
    // GPUI can dispatch the menu action from inside the parent window's update.
    // Wait until that window is back in the app before updating it again.
    cx.defer(move |cx| {
        let _ = parent.update(cx, |_, window, cx| {
            let _ = desktop.update(cx, |desktop, cx| {
                let result = desktop.connect_menu_bookmark(&action, window, cx);
                if let Err(error) = result {
                    if let Some(connection) = &mut desktop.connection {
                        connection.push_error(&error);
                        desktop.select_chat_scope(crate::chat::ChatScope::Server, window, cx);
                    }
                    desktop.connection_menu_error = Some(error);
                    desktop.recompute_status(window);
                    cx.notify();
                }
            });
            window.activate_window();
        });
    });
}

impl Desktop {
    fn connect_menu_bookmark(
        &mut self,
        action: &crate::ConnectBookmark,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let language = self.language;
        let status = || {
            local(
                language,
                "书签已失效，请重新打开书签菜单。",
                "This bookmark is unavailable. Reopen the Bookmarks menu.",
            )
            .to_owned()
        };
        let account = self
            .account
            .as_ref()
            .filter(|account| account.logged_in() && account.report().uuid == action.account_uuid)
            .ok_or_else(status)?;
        let bookmark = account
            .session()
            .account_bookmark(&action.uuid)
            .map_err(|error| error.to_string())?
            .ok_or_else(status)?;
        let address = cloud_bookmarks::bookmark_address(&bookmark)
            .filter(|address| !address.trim().is_empty())
            .ok_or_else(status)?;
        let nickname = if bookmark.nickname.trim().is_empty() {
            "LiteSpeak".into()
        } else {
            bookmark.nickname
        };
        let preferred = bookmark_identity(account.report(), &bookmark.identity_name);
        let identity = connection_identity(Some(account), preferred, &address, language)?;
        let config = SessionConfig {
            identity,
            address,
            nickname,
            server_password: (!bookmark.server_password.is_empty())
                .then_some(bookmark.server_password),
            channel: (!bookmark.default_channel.is_empty()).then_some(bookmark.default_channel),
            channel_password: (!bookmark.default_channel_password.is_empty())
                .then_some(bookmark.default_channel_password),
            ..SessionConfig::default()
        };
        self.start_connection(config, bookmark.send_mytsid, action.new_tab, window, cx)?;
        Ok(())
    }
}

fn connection_identity(
    account: Option<&crate::account::Account>,
    preferred: Option<String>,
    address: &str,
    language: Language,
) -> Result<String, String> {
    if let Some(identity) = preferred.or_else(|| {
        account
            .filter(|account| account.logged_in())
            .and_then(|account| account.session().account_identity_for_server(address))
    }) {
        return Ok(identity);
    }
    if account.is_some_and(|account| {
        account.report().busy
            && (account.logged_in()
                || matches!(
                    account.report().command.as_str(),
                    "account_login" | "account_resume"
                ))
    }) {
        return Err(local(
            language,
            "正在同步账号身份，请稍后连接。",
            "Account identities are syncing. Try connecting again shortly.",
        )
        .into());
    }
    let message = if account.is_some_and(crate::account::Account::logged_in) {
        i18n::identity_unavailable(language)
    } else {
        local(
            language,
            "请先登录 myTeamSpeak，以使用同步的 TeamSpeak 身份连接。",
            "Sign in to myTeamSpeak to connect with a synced TeamSpeak identity.",
        )
    };
    Err(message.into())
}

fn bookmark_identity(
    report: &litespeak_client::account::AccountReport,
    name: &str,
) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let mut candidates = report
        .identities
        .iter()
        .filter(|identity| identity["name"].as_str() == Some(name))
        .filter_map(|identity| identity["value"].as_str().filter(|value| !value.is_empty()));
    let first = candidates.next()?;
    candidates.next().is_none().then(|| first.to_owned())
}

fn field(label: &'static str, state: &Entity<InputState>) -> impl IntoElement {
    div()
        .h(px(CONTROL_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .w(px(96.))
                .text_sm()
                .text_color(rgb(MUTED))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .on_mouse_down(MouseButton::Left, {
                    let state = state.clone();
                    move |_, window, cx| {
                        state.update(cx, |state, cx| state.focus(window, cx));
                    }
                })
                .child(Input::new(state).focus_bordered(false)),
        )
}

fn check_close_position(window: &mut Window, entity: Entity<ConnectWindow>, remaining: usize) {
    if remaining == 0 {
        return;
    }
    window.on_next_frame(move |window, cx| {
        let changed = entity.update(cx, |this, cx| this.sync_close_rect(window, cx));
        if changed {
            check_close_position(window, entity.clone(), remaining - 1);
        }
    });
}

/// Whether a click on a channel name asks to move into that channel.
///
/// Only a double click does. A single click asks for nothing, so the tree
/// cannot be entered by accident — and the fold arrow, which is a target of
/// its own, does not have to be careful about the click reaching the name.
pub(crate) fn asks_for_channel(event: &MouseDownEvent) -> bool {
    event.button == MouseButton::Left && event.click_count >= 2
}

/// The arguments of the command that moves this client into a channel.
///
/// A password is quoted as JSON, so a password with a quote or a backslash in
/// it says what it is instead of breaking the command.
pub(crate) fn join_channel_args(channel_id: i64, password: Option<&str>) -> String {
    match password {
        Some(password) => format!(
            r#"{{"channelId":{channel_id},"password":{}}}"#,
            serde_json::to_string(password).unwrap_or_default()
        ),
        None => format!(r#"{{"channelId":{channel_id}}}"#),
    }
}

/// A string as a JSON value.
///
/// A message is a message: it may hold a quote, a backslash or a newline,
/// and the command it travels in is JSON.
fn json(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// The arguments of the command that sends a message.
///
/// The scope decides the target: the channel this client is in, the whole
/// server, or one other client by id.
pub(crate) fn send_text_args(
    scope: crate::chat::ChatScope,
    peer_id: i32,
    text: &str,
) -> Option<String> {
    let quoted = json(text);
    match scope {
        crate::chat::ChatScope::Channel => {
            Some(format!(r#"{{"target":"channel","message":{quoted}}}"#))
        }
        crate::chat::ChatScope::Server => {
            Some(format!(r#"{{"target":"server","message":{quoted}}}"#))
        }
        crate::chat::ChatScope::Private => {
            if peer_id == 0 {
                return None;
            }
            Some(format!(
                r#"{{"target":"client","clientId":{peer_id},"message":{quoted}}}"#
            ))
        }
    }
}
