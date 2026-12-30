//! Browse and transfer files in a channel without leaving the desktop window.

use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};

use gpui::{
    Context, Div, Entity, MouseButton, PathPromptOptions, Window, div, prelude::*, px, rgb,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use litespeak_client::state::{
    HINT_FILE_DELETE, HINT_FILE_DIRECTORY_CREATE, HINT_FILE_DOWNLOAD, HINT_FILE_RENAME,
    HINT_FILE_UPLOAD,
};
use litespeak_client::{FileEntry, QueuedEvent, Value};
use serde_json::json;

use crate::app::Desktop;
use crate::session::Connection;
use crate::shortcuts::local;
use crate::theme::*;

#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = desktop, no_json)]
pub(crate) struct OpenChannelFiles {
    pub channel_id: i64,
}

pub(crate) struct Browser {
    channel_id: i64,
    channel_name: String,
    path: String,
    password: Option<Entity<InputState>>,
    visible: bool,
    loading: bool,
    listing_ready: bool,
    choosing_path: bool,
    transfer: Option<Transfer>,
    edit: Option<Edit>,
    pending_edit: Option<FileAction>,
    refresh_needed: bool,
    status: Option<Status>,
}

enum Status {
    Error(String),
    Complete,
    Cancelled,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileAction {
    CreateDirectory,
    Rename,
    Delete,
}

impl FileAction {
    fn command(self) -> (&'static str, &'static str) {
        match self {
            Self::CreateDirectory => ("create_directory", "ftcreatedir"),
            Self::Rename => ("rename_file", "ftrenamefile"),
            Self::Delete => ("delete_file", "ftdeletefile"),
        }
    }

    fn permission(self) -> u64 {
        match self {
            Self::CreateDirectory => HINT_FILE_DIRECTORY_CREATE,
            Self::Rename => HINT_FILE_RENAME,
            Self::Delete => HINT_FILE_DELETE,
        }
    }
}

struct Edit {
    action: FileAction,
    name: String,
    input: Option<Entity<InputState>>,
    error: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq)]
enum Direction {
    Download,
    Upload,
}

impl Direction {
    fn name(self) -> &'static str {
        match self {
            Self::Download => "download",
            Self::Upload => "upload",
        }
    }
}

struct Transfer {
    id: i64,
    cancelling: bool,
    direction: Direction,
    name: String,
    local: String,
    destination: Option<(tempfile::NamedTempFile, PathBuf)>,
    done: i64,
    total: i64,
}

static NEXT_TRANSFER_ID: AtomicI64 = AtomicI64::new(1);

fn text<'a>(event: &'a QueuedEvent, key: &str) -> &'a str {
    event
        .data
        .iter()
        .find_map(|(name, value)| match value {
            Value::Str(value) if name == key => Some(value.as_str()),
            _ => None,
        })
        .unwrap_or_default()
}

fn number(event: &QueuedEvent, key: &str) -> i64 {
    event
        .data
        .iter()
        .find_map(|(name, value)| match value {
            Value::Long(value) if name == key => Some(*value),
            Value::Int(value) if name == key => Some(i64::from(*value)),
            _ => None,
        })
        .unwrap_or_default()
}

impl Browser {
    fn busy(&self) -> bool {
        self.loading
            || self.choosing_path
            || self.transfer.is_some()
            || self.edit.is_some()
            || self.pending_edit.is_some()
            || self.refresh_needed
    }

    fn password(&self, cx: &gpui::App) -> Option<String> {
        self.password
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
    }

    pub(crate) fn record(&mut self, event: &QueuedEvent) -> Option<bool> {
        let mut transfer_finished = false;
        match event.kind.as_str() {
            "file_list_finished"
                if self.loading
                    && number(event, "channel_id") == self.channel_id
                    && text(event, "path").trim_end_matches('/')
                        == self.path.trim_end_matches('/') =>
            {
                self.loading = false;
                self.listing_ready = true;
            }
            "command_error" if self.loading && text(event, "command") == "ftgetfilelist" => {
                self.loading = false;
                self.status = Some(Status::Error(text(event, "message").into()));
            }
            "command_ok" | "command_error"
                if self.pending_edit.is_some_and(|action| {
                    let (name, wire) = action.command();
                    let command = text(event, "command");
                    command == name || command == wire
                }) =>
            {
                self.pending_edit = None;
                if event.kind == "command_ok" {
                    self.refresh_needed = true;
                } else {
                    self.status = Some(Status::Error(text(event, "message").into()));
                }
            }
            "transfer_started" | "transfer_progress" | "transfer_done" | "transfer_error"
            | "transfer_cancelled" => {
                let Some(transfer) = self
                    .transfer
                    .as_mut()
                    .filter(|transfer| transfer.id == number(event, "request_id"))
                else {
                    return None;
                };
                if event.kind == "transfer_cancelled" {
                    self.refresh_needed = transfer.direction == Direction::Upload;
                    self.transfer = None;
                    self.status = Some(Status::Cancelled);
                    return None;
                } else if event.kind == "transfer_error" {
                    self.status = Some(Status::Error(text(event, "message").into()));
                    transfer_finished = true;
                } else if transfer.direction.name() == text(event, "direction") {
                    if matches!(
                        event.kind.as_str(),
                        "transfer_started" | "transfer_progress"
                    ) {
                        transfer.done = number(event, "done");
                        transfer.total = number(event, "total");
                    } else if transfer.direction == Direction::Upload
                        || transfer.local == text(event, "local")
                    {
                        self.status = Some(match transfer.destination.take() {
                            Some((file, path)) => match file.persist(path) {
                                Ok(_) => Status::Complete,
                                Err(error) => Status::Error(error.error.to_string()),
                            },
                            None => Status::Complete,
                        });
                        self.refresh_needed = transfer.direction == Direction::Upload;
                        transfer_finished = true;
                    }
                }
            }
            _ => {}
        }
        if transfer_finished {
            self.transfer = None;
        }
        transfer_finished.then(|| matches!(self.status, Some(Status::Complete)))
    }
}

impl Desktop {
    pub(crate) fn open_channel_files(
        &mut self,
        action: &OpenChannelFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.connection.as_mut().filter(live) else {
            return;
        };
        if let Some(browser) = &mut connection.file_browser {
            if browser.busy() || browser.channel_id == action.channel_id {
                browser.visible = true;
                cx.notify();
                return;
            }
        }
        let Some(channel) = connection
            .snapshot
            .channels
            .iter()
            .find(|channel| channel.id == action.channel_id)
        else {
            return;
        };
        let password = channel.has_password.then(|| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_masked(true, window, cx);
                input
            })
        });
        connection.file_browser = Some(Browser {
            channel_id: channel.id,
            channel_name: channel.name.clone(),
            path: "/".into(),
            password,
            visible: true,
            listing_ready: false,
            loading: false,
            choosing_path: false,
            transfer: None,
            edit: None,
            pending_edit: None,
            refresh_needed: false,
            status: None,
        });
        if !channel.has_password {
            self.request_file_list("/".into(), cx);
        }
        cx.notify();
    }

    pub(crate) fn refresh_changed_files(&mut self, cx: &mut Context<Self>) {
        let Some(browser) = self
            .connection
            .as_mut()
            .and_then(|connection| connection.file_browser.as_mut())
        else {
            return;
        };
        if std::mem::take(&mut browser.refresh_needed) {
            let path = browser.path.clone();
            self.request_file_list(path, cx);
        }
    }

    fn request_file_list(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.as_mut().filter(live) else {
            return;
        };
        let Some(browser) = connection
            .file_browser
            .as_mut()
            .filter(|browser| !browser.busy())
        else {
            return;
        };
        browser.path = path;
        browser.loading = true;
        browser.listing_ready = false;
        if matches!(browser.status, Some(Status::Error(_))) {
            browser.status = None;
        }
        let args = json!({"channelId": browser.channel_id, "path": browser.path, "password": browser.password(cx)});
        let error = connection.exec("list_files", &args.to_string());
        if !error.is_empty()
            && let Some(browser) = &mut connection.file_browser
        {
            browser.loading = false;
            browser.status = Some(Status::Error(error));
        }
        cx.notify();
    }

    fn choose_transfer_path(
        &mut self,
        direction: Direction,
        file: Option<&FileEntry>,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.connection.as_mut().filter(live) else {
            return;
        };
        let Some(browser) = connection
            .file_browser
            .as_mut()
            .filter(|browser| browser.listing_ready && !browser.busy())
        else {
            return;
        };
        let connection_id = connection.id;
        let channel_id = browser.channel_id;
        let path = browser.path.clone();
        let file = file.cloned();
        browser.choosing_path = true;
        let upload = (direction == Direction::Upload).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            })
        });
        let download = file.as_ref().and_then(|file| {
            valid_name(&file.name).then(|| {
                let directory = directories::UserDirs::new()
                    .and_then(|dirs| dirs.download_dir().map(std::path::Path::to_path_buf))
                    .or_else(|| std::env::current_dir().ok())
                    .unwrap_or_else(std::env::temp_dir);
                cx.prompt_for_new_path(&directory, Some(&file.name))
            })
        });
        cx.spawn(async move |desktop, cx| {
            let chosen = if let Some(picker) = upload {
                picker
                    .await
                    .map(|result| result.map(|paths| paths.and_then(|mut paths| paths.pop())))
            } else if let Some(picker) = download {
                picker.await
            } else {
                let _ = desktop.update(cx, |desktop, cx| {
                    let language = desktop.language;
                    if let Some(browser) =
                        transfer_browser(desktop, connection_id, channel_id, &path)
                    {
                        browser.choosing_path = false;
                        browser.status = Some(Status::Error(
                            local(language, "文件名无效。", "Invalid file name.").into(),
                        ));
                        cx.notify();
                    }
                });
                return;
            };
            let _ = desktop.update(cx, |desktop, cx| {
                let language = desktop.language;
                let Some(browser) = transfer_browser(desktop, connection_id, channel_id, &path)
                else {
                    return;
                };
                browser.choosing_path = false;
                match chosen {
                    Ok(Ok(Some(local_path))) => {
                        desktop.start_file_transfer(direction, file, local_path, cx)
                    }
                    Ok(Ok(None)) | Err(_) => cx.notify(),
                    Ok(Err(error)) => {
                        browser.status = Some(Status::Error(format!(
                            "{} {error}",
                            local(
                                language,
                                "无法打开文件选择器。",
                                "Could not open the file picker."
                            )
                        )));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn start_file_transfer(
        &mut self,
        direction: Direction,
        file: Option<FileEntry>,
        local_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.connection.as_mut().filter(live) else {
            return;
        };
        let Some(browser) = connection
            .file_browser
            .as_mut()
            .filter(|browser| !browser.busy())
        else {
            return;
        };
        let name = file
            .as_ref()
            .map(|file| file.name.as_str())
            .or_else(|| local_path.file_name().and_then(|name| name.to_str()));
        let Some((name, local_path)) = name
            .filter(|name| valid_name(name))
            .zip(local_path.to_str())
        else {
            browser.status = Some(Status::Error(
                local(
                    self.language,
                    "无法使用该文件名。",
                    "This file name cannot be used.",
                )
                .into(),
            ));
            cx.notify();
            return;
        };
        let remote = join(&browser.path, name);
        let destination = if direction == Direction::Download {
            let path = PathBuf::from(local_path);
            let temp = path
                .parent()
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "missing download directory",
                    )
                })
                .and_then(tempfile::NamedTempFile::new_in);
            match temp {
                Ok(temp) => Some((temp, path)),
                Err(error) => {
                    browser.status = Some(Status::Error(error.to_string()));
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let local_path = destination
            .as_ref()
            .and_then(|(temp, _)| temp.path().to_str())
            .unwrap_or(local_path)
            .to_owned();
        let id = NEXT_TRANSFER_ID.fetch_add(1, Ordering::Relaxed);
        let args = json!({"channelId": browser.channel_id, "path": remote, "local": local_path,
            "password": browser.password(cx), "overwrite": false, "requestId": id});
        browser.status = None;
        browser.transfer = Some(Transfer {
            id,
            cancelling: false,
            direction,
            name: name.into(),
            local: local_path,
            destination,
            done: 0,
            total: file
                .as_ref()
                .map_or(0, |file| i64::try_from(file.size).unwrap_or(i64::MAX)),
        });
        let error = connection.exec(direction.name(), &args.to_string());
        if !error.is_empty()
            && let Some(browser) = &mut connection.file_browser
        {
            browser.transfer = None;
            browser.status = Some(Status::Error(error));
        }
        cx.notify();
    }

    fn edit_channel_file(
        &mut self,
        action: FileAction,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.connection.as_mut().filter(live) else {
            return;
        };
        let Some(browser) = connection.file_browser.as_mut().filter(|browser| {
            browser.listing_ready
                && !browser.busy()
                && permits(
                    &connection.snapshot,
                    browser.channel_id,
                    action.permission(),
                )
        }) else {
            return;
        };
        if action != FileAction::CreateDirectory && !valid_name(&name) {
            return;
        }
        let input = (action != FileAction::Delete).then(|| {
            let field = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_value(name.clone(), window, cx);
                input
            });
            cx.subscribe_in(&field, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_file_edit(cx);
                }
            })
            .detach();
            field.update(cx, |input, cx| input.focus(window, cx));
            field
        });
        browser.edit = Some(Edit {
            action,
            name,
            input,
            error: None,
        });
        browser.status = None;
        cx.notify();
    }

    fn submit_file_edit(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.as_mut().filter(live) else {
            return;
        };
        let Some(browser) = &mut connection.file_browser else {
            return;
        };
        let password = browser.password(cx);
        let Some(edit) = &mut browser.edit else {
            return;
        };
        let action = edit.action;
        if !permits(
            &connection.snapshot,
            browser.channel_id,
            action.permission(),
        ) {
            browser.edit = None;
            cx.notify();
            return;
        }
        let mut args = json!({"channelId": browser.channel_id, "password": password});
        if let Some(input) = &edit.input {
            let value = input.read(cx).value();
            if !valid_name(&value) || value.trim().is_empty() {
                edit.error = Some(local(
                    self.language,
                    "请输入有效的名称。",
                    "Enter a valid name.",
                ));
                cx.notify();
                return;
            }
            if action == FileAction::Rename && value.as_str() == edit.name {
                browser.edit = None;
                cx.notify();
                return;
            }
            if connection
                .snapshot
                .files
                .iter()
                .any(|file| file.channel_id == browser.channel_id && file.name == value.as_str())
            {
                edit.error = Some(local(
                    self.language,
                    "当前目录已有同名项目。",
                    "An item with this name already exists in this folder.",
                ));
                cx.notify();
                return;
            }
            let path = join(&browser.path, value.as_str());
            if action == FileAction::CreateDirectory {
                args["path"] = json!(path);
            } else {
                args["newName"] = json!(path);
            }
        }
        if action != FileAction::CreateDirectory {
            args["path"] = json!(join(&browser.path, &edit.name));
        }
        browser.edit = None;
        browser.pending_edit = Some(action);
        let error = connection.exec(action.command().0, &args.to_string());
        if !error.is_empty()
            && let Some(browser) = &mut connection.file_browser
        {
            browser.pending_edit = None;
            browser.status = Some(Status::Error(error));
        }
        cx.notify();
    }

    fn cancel_channel_transfer(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.as_mut().filter(live) else {
            return;
        };
        let Some(transfer) = connection
            .file_browser
            .as_mut()
            .and_then(|browser| browser.transfer.as_mut())
            .filter(|transfer| !transfer.cancelling)
        else {
            return;
        };
        transfer.cancelling = true;
        let id = transfer.id;
        let error = connection.exec("cancel_transfer", &json!({"requestId": id}).to_string());
        if !error.is_empty()
            && let Some(browser) = &mut connection.file_browser
        {
            if let Some(transfer) = &mut browser.transfer {
                transfer.cancelling = false;
            }
            browser.status = Some(Status::Error(error));
        }
        cx.notify();
    }

    fn close_file_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(browser) = self
            .connection
            .as_mut()
            .and_then(|connection| connection.file_browser.as_mut())
        {
            browser.edit = None;
            cx.notify();
        }
    }

    pub(crate) fn render_channel_files(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let connection = self.connection.as_ref()?;
        let browser = connection
            .file_browser
            .as_ref()
            .filter(|browser| browser.visible)?;
        let label = |zh, en| local(self.language, zh, en);
        let allowed = |permission| permits(&connection.snapshot, browser.channel_id, permission);
        let mut rows = div().flex().flex_col().gap_1();
        if browser.listing_ready {
            let mut any = false;
            for (index, file) in connection
                .snapshot
                .files
                .iter()
                .filter(|file| file.channel_id == browser.channel_id)
                .enumerate()
            {
                if !valid_name(&file.name) {
                    continue;
                }
                any = true;
                let file = file.clone();
                let text = if file.is_file {
                    file.name.clone()
                } else {
                    format!("{}/", file.name)
                };
                let folder = join(&browser.path, &file.name);
                let can_open = !browser.busy() && (!file.is_file || allowed(HINT_FILE_DOWNLOAD));
                let rename = file.name.clone();
                let delete = file.name.clone();
                rows = rows.child(
                    div()
                        .id(("channel-file", index))
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .id(("open-channel-file", index))
                                .flex_1()
                                .min_w_0()
                                .px_2()
                                .py_1()
                                .truncate()
                                .rounded_md()
                                .child(text)
                                .when(can_open, |entry| {
                                    entry
                                        .hover(|entry| entry.bg(rgb(HOVER)))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if file.is_file {
                                                this.choose_transfer_path(
                                                    Direction::Download,
                                                    Some(&file),
                                                    cx,
                                                );
                                            } else {
                                                this.request_file_list(folder.clone(), cx);
                                            }
                                        }))
                                }),
                        )
                        .when(!browser.busy() && allowed(HINT_FILE_RENAME), |row| {
                            row.child(
                                button(("rename-channel-file", index), label("重命名…", "Rename…"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.edit_channel_file(
                                            FileAction::Rename,
                                            rename.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        })
                        .when(!browser.busy() && allowed(HINT_FILE_DELETE), |row| {
                            row.child(
                                button(("delete-channel-file", index), label("删除…", "Delete…"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.edit_channel_file(
                                            FileAction::Delete,
                                            delete.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        }),
                );
            }
            if !any {
                rows = rows.child(
                    div()
                        .text_color(rgb(MUTED))
                        .child(label("此目录为空。", "This directory is empty.")),
                );
            }
        }
        let parent = browser
            .path
            .rsplit_once('/')
            .map(|(parent, _)| if parent.is_empty() { "/" } else { parent })
            .unwrap_or("/")
            .to_owned();
        let path = browser.path.clone();
        let status = if browser.loading {
            Some(label("正在读取文件…", "Loading files…").into())
        } else if browser.pending_edit.is_some() {
            Some(label("正在保存更改…", "Saving changes…").into())
        } else if let Some(transfer) = &browser.transfer {
            let verb = match transfer.direction {
                Direction::Upload => label("上传", "Uploading"),
                Direction::Download => label("下载", "Downloading"),
            };
            if transfer.cancelling {
                Some(label("正在取消传输…", "Cancelling transfer…").into())
            } else if transfer.total > 0 {
                let percent = (transfer.done as f64 / transfer.total as f64 * 100.).clamp(0., 100.);
                Some(format!("{verb} {} · {percent:.0}%", transfer.name))
            } else {
                Some(format!("{verb} {}…", transfer.name))
            }
        } else {
            match &browser.status {
                Some(Status::Error(error)) => Some(error.clone()),
                Some(Status::Complete) => Some(label("传输完成", "Transfer complete").into()),
                Some(Status::Cancelled) => Some(label("传输已取消", "Transfer cancelled").into()),
                None => None,
            }
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(div().absolute().inset_0().bg(rgb(0x000000)).opacity(0.45))
                .child(
                    div()
                        .absolute()
                        .top(px(48.))
                        .bottom(px(48.))
                        .left_1_2()
                        .w(px(460.))
                        .mx(px(-230.))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p(px(SETTINGS_PAD))
                        .bg(rgb(BG))
                        .border_1()
                        .border_color(rgb(HAIRLINE))
                        .shadow_lg()
                        .rounded_lg()
                        .text_sm()
                        .text_color(rgb(TEXT))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(format!(
                                    "{} · {}",
                                    label("频道文件", "Channel files"),
                                    browser.channel_name
                                ))
                                .child(
                                    button("close-channel-files", label("关闭", "Close")).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            if let Some(browser) =
                                                this.connection.as_mut().and_then(|connection| {
                                                    connection.file_browser.as_mut()
                                                })
                                            {
                                                browser.visible = false;
                                                browser.edit = None;
                                                cx.notify();
                                            }
                                        }),
                                    ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .items_center()
                                .when(browser.path != "/", |row| {
                                    row.child(
                                        button("parent-file-directory", label("上一级", "Up"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.request_file_list(parent.clone(), cx)
                                            })),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(rgb(MUTED))
                                        .child(browser.path.clone()),
                                )
                                .when(!browser.busy(), |row| {
                                    row.when(
                                        browser.listing_ready
                                            && allowed(HINT_FILE_DIRECTORY_CREATE),
                                        |row| {
                                            row.child(
                                                button(
                                                    "create-channel-directory",
                                                    label("新建目录…", "New folder…"),
                                                )
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.edit_channel_file(
                                                        FileAction::CreateDirectory,
                                                        String::new(),
                                                        window,
                                                        cx,
                                                    );
                                                })),
                                            )
                                        },
                                    )
                                    .when(
                                        browser.listing_ready && allowed(HINT_FILE_UPLOAD),
                                        |row| {
                                            row.child(
                                                button(
                                                    "upload-channel-file",
                                                    label("上传…", "Upload…"),
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.choose_transfer_path(
                                                        Direction::Upload,
                                                        None,
                                                        cx,
                                                    )
                                                })),
                                            )
                                        },
                                    )
                                    .child(
                                        button(
                                            "refresh-channel-files",
                                            if browser.listing_ready {
                                                label("刷新", "Refresh")
                                            } else {
                                                label("打开", "Open")
                                            },
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.request_file_list(path.clone(), cx)
                                            }),
                                        ),
                                    )
                                }),
                        )
                        .children(browser.edit.as_ref().map(|edit| {
                            let confirm = if edit.action == FileAction::Delete {
                                label("确认删除", "Delete")
                            } else {
                                label("保存", "Save")
                            };
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .p_2()
                                .rounded_md()
                                .bg(rgb(SELECTED))
                                .child(match edit.action {
                                    FileAction::CreateDirectory => {
                                        label("目录名称", "Folder name").to_owned()
                                    }
                                    FileAction::Rename => label("新名称", "New name").to_owned(),
                                    FileAction::Delete => format!(
                                        "{} {}",
                                        label("确认删除此项目？", "Permanently delete this item?"),
                                        edit.name
                                    ),
                                })
                                .children(edit.input.as_ref().map(Input::new))
                                .children(
                                    edit.error
                                        .map(|error| div().text_color(rgb(DANGER)).child(error)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(
                                            button("cancel-file-edit", label("取消", "Cancel"))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.close_file_edit(cx)
                                                })),
                                        )
                                        .child(button("submit-file-edit", confirm).on_click(
                                            cx.listener(|this, _, _, cx| this.submit_file_edit(cx)),
                                        )),
                                )
                        }))
                        .children(browser.password.as_ref().map(|password| {
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(label("频道密码", "Channel password"))
                                .child(Input::new(password))
                        }))
                        .children(status.map(|status| {
                            div()
                                .text_xs()
                                .text_color(rgb(
                                    if matches!(browser.status, Some(Status::Error(_))) {
                                        DANGER
                                    } else {
                                        MUTED
                                    },
                                ))
                                .child(status)
                                .when(
                                    browser
                                        .transfer
                                        .as_ref()
                                        .is_some_and(|transfer| !transfer.cancelling),
                                    |row| {
                                        row.child(
                                            button(
                                                "cancel-channel-transfer",
                                                label("取消传输", "Cancel transfer"),
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.cancel_channel_transfer(cx)
                                                }),
                                            ),
                                        )
                                    },
                                )
                        }))
                        .child(
                            div()
                                .id("channel-file-list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(rows),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn live(connection: &&mut Connection) -> bool {
    connection.session.is_some() && connection.is_connected() && !connection.ended
}

fn transfer_browser<'a>(
    desktop: &'a mut Desktop,
    connection_id: u64,
    channel_id: i64,
    path: &str,
) -> Option<&'a mut Browser> {
    desktop
        .connection
        .as_mut()
        .filter(live)
        .filter(|connection| connection.id == connection_id)?
        .file_browser
        .as_mut()
        .filter(|browser| browser.channel_id == channel_id && browser.path == path)
}

fn permits(snapshot: &litespeak_client::Snapshot, channel_id: i64, permission: u64) -> bool {
    snapshot
        .channels
        .iter()
        .find(|channel| channel.id == channel_id)
        .is_some_and(|channel| {
            channel.permission_hints == 0 || channel.permission_hints & permission != 0
        })
}

fn button(id: impl Into<gpui::ElementId>, label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgb(SELECTED))
        .cursor_pointer()
        .child(label)
}

fn join(base: &str, name: &str) -> String {
    format!("{}/{name}", base.trim_end_matches('/'))
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', '\0'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_or_failed_download_leaves_the_chosen_file_intact() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notes.txt");
        std::fs::write(&path, "original").unwrap();
        let mut browser = Browser {
            channel_id: 1,
            channel_name: "Lobby".into(),
            path: "/".into(),
            password: None,
            visible: true,
            loading: false,
            listing_ready: true,
            choosing_path: false,
            refresh_needed: false,
            status: None,
            edit: None,
            pending_edit: None,
            transfer: None,
        };
        for kind in ["transfer_error", "transfer_cancelled"] {
            let temporary = tempfile::NamedTempFile::new_in(directory.path()).unwrap();
            let staging_path = temporary.path().to_owned();
            browser.transfer = Some(Transfer {
                id: 1,
                cancelling: kind == "transfer_cancelled",
                direction: Direction::Download,
                name: "notes.txt".into(),
                local: staging_path.to_string_lossy().into_owned(),
                destination: Some((temporary, path.clone())),
                done: 4,
                total: 10,
            });
            let event = |id| {
                QueuedEvent::new(kind)
                    .str("name", "notes.txt")
                    .long("request_id", id)
                    .str("message", "connection closed")
            };
            assert_eq!(browser.record(&event(2)), None);
            assert!(browser.transfer.is_some());
            assert_eq!(
                browser.record(&event(1)),
                (kind == "transfer_error").then_some(false)
            );
            assert!(browser.transfer.is_none());
            assert!(!staging_path.exists());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
        }
    }

    #[test]
    fn paths_are_joined_only_from_a_single_file_name() {
        assert!(valid_name("notes.txt"));
        assert_eq!(join("/", "notes.txt"), "/notes.txt");
        assert_eq!(join("/docs", "notes.txt"), "/docs/notes.txt");
        for invalid in [
            "",
            ".",
            "..",
            "../notes.txt",
            "docs/notes.txt",
            "docs\\notes.txt",
        ] {
            assert!(!valid_name(invalid));
        }
    }
}
