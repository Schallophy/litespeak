//! Channel administration and member actions from the tree's context menus.

use gpui::{Context, Entity, MouseButton, MouseDownEvent, Window, div, prelude::*, px, rgb};
use gpui_kit::component::input::{Input, InputState};
use serde_json::{Value, json};

use crate::app::Desktop;
use crate::chat::PeerKey;
use crate::shortcuts::local;
use crate::theme::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Edit,
    Delete,
    Mute,
    Volume,
    Poke,
    Move,
    Kick,
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = desktop, no_json)]
pub(crate) struct Manage {
    pub connection: u64,
    pub channel: Option<i64>,
    pub peer: Option<PeerKey>,
    pub operation: Operation,
}

#[derive(Clone, Copy)]
pub(crate) struct Volume {
    percent: u16,
    pub(crate) muted: bool,
}

impl Default for Volume {
    fn default() -> Self {
        Self {
            percent: 100,
            muted: false,
        }
    }
}

pub(crate) struct Prompt {
    action: Manage,
    target: String,
    fields: Vec<(&'static str, Entity<InputState>)>,
    remove_password: bool,
    original_name: String,
    lifetime: Lifetime,
    error: Option<&'static str>,
}

#[derive(Clone, Copy, Default)]
enum Lifetime {
    #[default]
    Unchanged,
    Permanent,
    SemiPermanent,
    Temporary,
}

impl Lifetime {
    fn next(self) -> Self {
        match self {
            Self::Unchanged => Self::Permanent,
            Self::Permanent => Self::SemiPermanent,
            Self::SemiPermanent => Self::Temporary,
            Self::Temporary => Self::Unchanged,
        }
    }

    fn flags(self) -> Option<(bool, bool)> {
        match self {
            Self::Unchanged => None,
            Self::Permanent => Some((true, false)),
            Self::SemiPermanent => Some((false, true)),
            Self::Temporary => Some((false, false)),
        }
    }
}

impl Desktop {
    pub(crate) fn manage(&mut self, action: &Manage, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.as_ref().filter(|connection| {
            connection.id == action.connection
                && connection.session.is_some()
                && connection.is_connected()
                && !connection.ended
        }) else {
            return;
        };

        let label = |zh, en| local(self.language, zh, en);
        let (target, fields) = if let Some(peer) = &action.peer {
            let Some(user) = connection.snapshot.users.iter().find(|user| {
                user.id == peer.id
                    && user.uid == peer.uid
                    && Some(user.id) != connection.snapshot.own_client_id
            }) else {
                return;
            };
            let volume = connection
                .member_volumes
                .get(peer)
                .copied()
                .unwrap_or_default();
            let fields = match action.operation {
                Operation::Mute => {
                    self.set_member_volume(
                        action,
                        Volume {
                            muted: !volume.muted,
                            ..volume
                        },
                        cx,
                    );
                    return;
                }
                Operation::Volume => vec![(
                    label("音量（0–200%）", "Volume (0–200%)"),
                    volume.percent.to_string(),
                    false,
                )],
                Operation::Poke => vec![(label("消息", "Message"), String::new(), false)],
                Operation::Move => {
                    let Some(destination) = connection.snapshot.channels.iter().find(|channel| {
                        Some(channel.id) == action.channel && channel.id != user.channel_id
                    }) else {
                        return;
                    };
                    if !destination.has_password {
                        let args = json!({"clientId": peer.id, "channelId": destination.id});
                        self.send_management_command(action, "move_client", args, cx);
                        return;
                    }
                    let target = format!("{} → {}", user.nickname, destination.name);
                    let fields = vec![(
                        label("频道密码（可留空）", "Channel password (optional)"),
                        String::new(),
                        true,
                    )];
                    self.open_management(action, target, fields, window, cx);
                    return;
                }
                Operation::Kick => vec![(
                    label("原因（可选）", "Reason (optional)"),
                    String::new(),
                    false,
                )],
                _ => return,
            };
            (user.nickname.clone(), fields)
        } else {
            let Some(channel) = connection
                .snapshot
                .channels
                .iter()
                .find(|channel| Some(channel.id) == action.channel)
            else {
                return;
            };
            let fields = match action.operation {
                Operation::Edit => vec![
                    (
                        label("频道名称", "Channel name"),
                        channel.name.clone(),
                        false,
                    ),
                    (
                        label("新密码（留空以保留）", "New password (blank to keep)"),
                        String::new(),
                        true,
                    ),
                    (
                        label(
                            "人数上限（-1 为不限，留空以保留）",
                            "Member limit (-1 for unlimited, blank to keep)",
                        ),
                        String::new(),
                        false,
                    ),
                ],
                Operation::Delete if !channel.is_default => Vec::new(),
                _ => return,
            };
            (channel.name.clone(), fields)
        };
        self.open_management(action, target, fields, window, cx);
    }

    fn open_management(
        &mut self,
        action: &Manage,
        target: String,
        fields: Vec<(&'static str, String, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fields: Vec<_> = fields
            .into_iter()
            .map(|(label, value, masked)| {
                let field = cx.new(|cx| {
                    let mut state = InputState::new(window, cx);
                    state.set_value(value, window, cx);
                    state.set_masked(masked, window, cx);
                    state
                });
                cx.subscribe_in(&field, window, |this, _, event, _, cx| {
                    if matches!(
                        event,
                        gpui_kit::component::input::InputEvent::PressEnter { .. }
                    ) {
                        this.submit_management(cx);
                    }
                })
                .detach();
                (label, field)
            })
            .collect();
        if let Some((_, field)) = fields.first() {
            field.update(cx, |field, cx| field.focus(window, cx));
        }
        self.management_prompt = Some(Prompt {
            action: action.clone(),
            original_name: target.clone(),
            target,
            fields,
            remove_password: false,
            lifetime: Lifetime::Unchanged,
            error: None,
        });
        cx.notify();
    }

    fn management_connection(
        &mut self,
        action: &Manage,
    ) -> Option<&mut crate::session::Connection> {
        self.connection.as_mut().filter(|connection| {
            connection.id == action.connection
                && connection.session.is_some()
                && connection.is_connected()
                && !connection.ended
                && action.peer.as_ref().is_none_or(|peer| {
                    connection.snapshot.users.iter().any(|user| {
                        user.id == peer.id
                            && user.uid == peer.uid
                            && Some(user.id) != connection.snapshot.own_client_id
                    })
                })
                && action.channel.is_none_or(|id| {
                    connection.snapshot.channels.iter().any(|channel| {
                        channel.id == id
                            && (action.operation != Operation::Delete || !channel.is_default)
                    })
                })
        })
    }

    fn set_member_volume(&mut self, action: &Manage, volume: Volume, cx: &mut Context<Self>) {
        let Some(peer) = &action.peer else { return };
        let Some(connection) = self.management_connection(action) else {
            return;
        };
        let args = json!({
            "clientId": peer.id,
            "volume": if volume.muted { 0.0 } else { f32::from(volume.percent) / 100.0 },
        });
        let error = connection.exec("set_user_volume", &args.to_string());
        if error.is_empty() {
            connection.member_volumes.insert(peer.clone(), volume);
        } else {
            connection.push_error(&error);
            crate::connect::reveal_server_chat(cx);
        }
        cx.notify();
    }

    fn submit_management(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = &self.management_prompt else {
            return;
        };
        if prompt
            .fields
            .iter()
            .any(|(_, input)| input.read(cx).is_composing())
        {
            return;
        }
        let action = prompt.action.clone();
        let values: Vec<_> = prompt
            .fields
            .iter()
            .map(|(_, input)| input.read(cx).value().to_string())
            .collect();
        let label = |zh, en| local(self.language, zh, en);
        if action.operation == Operation::Volume {
            let Some(percent) = values[0]
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|value| *value <= 200)
            else {
                self.management_error(
                    label(
                        "请输入 0 到 200 之间的整数。",
                        "Enter a whole number from 0 to 200.",
                    ),
                    cx,
                );
                return;
            };
            self.management_prompt = None;
            let muted = action
                .peer
                .as_ref()
                .and_then(|peer| self.connection.as_ref()?.member_volumes.get(peer))
                .is_some_and(|volume| volume.muted);
            self.set_member_volume(&action, Volume { percent, muted }, cx);
            cx.notify();
            return;
        }
        if action.operation == Operation::Delete
            && self.connection.as_ref().is_some_and(|connection| {
                connection.id == action.connection
                    && (connection
                        .snapshot
                        .channels
                        .iter()
                        .any(|channel| Some(channel.parent_id) == action.channel)
                        || connection
                            .snapshot
                            .users
                            .iter()
                            .any(|user| Some(user.channel_id) == action.channel))
            })
        {
            self.management_error(
                label(
                    "请先移走该频道的成员和子频道。",
                    "Move members and subchannels out of this channel first.",
                ),
                cx,
            );
            return;
        }
        let args = match action.operation {
            Operation::Edit => edit_channel_args(
                action.channel,
                &values,
                &prompt.original_name,
                prompt.remove_password,
                prompt.lifetime,
            ),
            Operation::Delete => Ok((
                "channel_delete",
                json!({"channelId": action.channel, "force": false}),
            )),
            Operation::Poke if !values[0].trim().is_empty() => Ok((
                "poke",
                json!({"clientId": action.peer.as_ref().map(|peer| peer.id), "message": values[0].trim()}),
            )),
            Operation::Poke => Err(EditError::Message),
            Operation::Move => Ok((
                "move_client",
                json!({"clientId": action.peer.as_ref().map(|peer| peer.id), "channelId": action.channel, "password": values.first()}),
            )),
            Operation::Kick => Ok((
                "kick_client",
                json!({"clientId": action.peer.as_ref().map(|peer| peer.id), "reason": 5, "message": values[0].trim()}),
            )),
            Operation::Mute | Operation::Volume => return,
        };
        let (command, args) = match args {
            Ok(args) => args,
            Err(error) => {
                self.management_error(
                    match error {
                        EditError::Name => label("请输入频道名称。", "Enter a channel name."),
                        EditError::Limit => label(
                            "人数上限必须是非负整数或 -1。",
                            "Enter a nonnegative member limit or -1.",
                        ),
                        EditError::Password => label(
                            "请只选择设置新密码或移除密码。",
                            "Choose either a new password or removal.",
                        ),
                        EditError::Message => label("请输入消息。", "Enter a message."),
                    },
                    cx,
                );
                return;
            }
        };
        self.management_prompt = None;
        if action.operation == Operation::Edit
            && args.get("name").is_none()
            && args["properties"]
                .as_object()
                .is_some_and(|properties| properties.is_empty())
        {
            cx.notify();
            return;
        }
        self.send_management_command(&action, command, args, cx);
    }

    fn send_management_command(
        &mut self,
        action: &Manage,
        command: &str,
        args: Value,
        cx: &mut Context<Self>,
    ) {
        if let Some(connection) = self.management_connection(action) {
            let error = connection.exec(command, &args.to_string());
            if !error.is_empty() {
                connection.push_error(&error);
                crate::connect::reveal_server_chat(cx);
            }
        }
        cx.notify();
    }

    fn cancel_management(&mut self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.management_prompt = None;
        cx.notify();
    }

    fn management_error(&mut self, error: &'static str, cx: &mut Context<Self>) {
        if let Some(prompt) = &mut self.management_prompt {
            prompt.error = Some(error);
            cx.notify();
        }
    }

    pub(crate) fn render_management(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let prompt = self.management_prompt.as_ref()?;
        let language = self.language;
        let label = |zh, en| local(language, zh, en);
        let title = match prompt.action.operation {
            Operation::Edit => label("编辑频道", "Edit channel"),
            Operation::Delete => label("确认删除频道", "Delete channel?"),
            Operation::Mute | Operation::Volume => label("成员音量", "Member volume"),
            Operation::Poke => label("戳一戳", "Poke"),
            Operation::Move => label("移动成员", "Move member"),
            Operation::Kick => label("确认踢出服务器", "Kick from server?"),
        };
        let editing = prompt.action.operation == Operation::Edit;
        let lifetime = match prompt.lifetime {
            Lifetime::Unchanged => label("保持现状", "Keep current"),
            Lifetime::Permanent => label("永久", "Permanent"),
            Lifetime::SemiPermanent => label("半永久", "Semi-permanent"),
            Lifetime::Temporary => label("临时", "Temporary"),
        };
        Some(div().absolute().size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::cancel_management))
            .child(div().absolute().inset_0().bg(rgb(0x000000)).opacity(0.5))
            .child(div().absolute().top(px(64.)).left_1_2().w(px(380.)).mx(px(-190.))
                .rounded_lg().bg(rgb(BG)).border_1().border_color(rgb(HAIRLINE)).shadow_lg()
                .p(px(SETTINGS_PAD)).flex().flex_col().gap_3().text_sm().text_color(rgb(TEXT))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(title)
                .child(div().text_color(rgb(MUTED)).child(prompt.target.clone()))
                .children(prompt.fields.iter().map(|(label, input)| div().flex().flex_col().gap_1()
                    .child(*label)
                    .child(Input::new(input))))
                .when(prompt.action.operation == Operation::Delete, |dialog| dialog.child(
                    label("只删除空频道。请先移走成员和子频道。", "Only empty channels can be deleted. Move members and subchannels first.")))
                .when(editing, |dialog| dialog
                    .child(div().id("management-password").cursor_pointer()
                        .child(if prompt.remove_password { label("✓ 移除密码", "✓ Remove password") } else { label("移除密码", "Remove password") })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(prompt) = &mut this.management_prompt {
                                prompt.remove_password = !prompt.remove_password;
                                cx.notify();
                            }
                        })))
                    .child(div().id("management-lifetime").cursor_pointer()
                        .child(format!("{} · {lifetime}", label("频道类型，点击切换", "Channel type, click to change")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(prompt) = &mut this.management_prompt {
                                prompt.lifetime = prompt.lifetime.next();
                                cx.notify();
                            }
                        }))))
                .children(prompt.error.map(|error| div().text_color(rgb(DANGER)).child(error)))
                .child(div().flex().justify_end().gap_3()
                    .child(div().id("management-cancel").cursor_pointer().px_3().py_1()
                        .child(crate::i18n::cancel(language)).on_mouse_down(MouseButton::Left, cx.listener(Self::cancel_management)))
                    .child(div().id("management-submit").cursor_pointer().px_3().py_1().rounded_md()
                        .bg(rgb(SELECTED)).child(label("确认", "Confirm"))
                        .on_click(cx.listener(|this, _, _, cx| this.submit_management(cx))))))
            .into_any_element())
    }
}

#[derive(Debug)]
enum EditError {
    Name,
    Password,
    Limit,
    Message,
}

fn edit_channel_args(
    channel: Option<i64>,
    values: &[String],
    original_name: &str,
    remove_password: bool,
    lifetime: Lifetime,
) -> Result<(&'static str, Value), EditError> {
    let name = values[0].trim();
    if name.is_empty() {
        return Err(EditError::Name);
    }
    if remove_password && !values[1].is_empty() {
        return Err(EditError::Password);
    }
    let mut args = json!({"channelId": channel, "properties": {}});
    if name != original_name {
        args["name"] = json!(name);
    }
    let limit = values[2].trim();
    if !limit.is_empty() {
        let limit = limit
            .parse::<i32>()
            .ok()
            .filter(|limit| *limit >= -1)
            .ok_or(EditError::Limit)?;
        args["maxClients"] = json!(limit);
        args["properties"]["channel_flag_maxclients_unlimited"] = json!(limit == -1);
    }
    if remove_password {
        args["properties"]["channel_flag_password"] = json!(false);
    } else if !values[1].is_empty() {
        args["properties"]["channel_password"] = json!(values[1]);
        args["properties"]["channel_flag_password"] = json!(true);
    }
    if let Some((permanent, semi)) = lifetime.flags() {
        args["properties"]["channel_flag_permanent"] = json!(permanent);
        args["properties"]["channel_flag_semi_permanent"] = json!(semi);
    }
    Ok(("channel_edit", args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_edit_sends_only_selected_changes() {
        let values = ["Lobby".into(), String::new(), String::new()];
        let (_, args) =
            edit_channel_args(Some(1), &values, "Lobby", false, Lifetime::Unchanged).unwrap();
        assert_eq!(args, json!({"channelId": 1, "properties": {}}));
    }

    #[test]
    fn channel_edit_can_remove_password_and_set_unlimited_members() {
        let values = ["Lobby".into(), String::new(), "-1".into()];
        let (_, args) =
            edit_channel_args(Some(1), &values, "Lobby", true, Lifetime::SemiPermanent).unwrap();
        assert_eq!(args["maxClients"], -1);
        assert_eq!(
            args["properties"],
            json!({
                "channel_flag_password": false,
                "channel_flag_maxclients_unlimited": true,
                "channel_flag_permanent": false,
                "channel_flag_semi_permanent": true
            })
        );
    }

    #[test]
    fn channel_edit_rejects_conflicting_password_changes() {
        let values = ["Lobby".into(), "fixture".into(), String::new()];
        assert!(matches!(
            edit_channel_args(Some(1), &values, "Lobby", true, Lifetime::Unchanged),
            Err(EditError::Password)
        ));
    }
}
