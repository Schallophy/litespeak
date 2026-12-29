//! The left-column channel tree for a live session.
//!
//! The tree shows every channel the server has, and under each one the
//! clients sitting in it. Two gestures drive it:
//!
//! * The arrow beside a channel name folds that channel's member list away.
//!   Everything starts expanded, and folding one channel leaves the others as
//!   they were.
//! * A double click on the channel name moves this client into that channel.
//!   A channel with a password asks for it first, because the server refuses
//!   the move without one.
//!
//! The tree's width belongs to the panel group: the group lays it out at the
//! width the user gave it and draws the divider beside it.

use std::collections::HashMap;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, Context, Div, MouseButton, MouseDownEvent, Render, Window, div, img,
    prelude::*, px, radians, relative, rgb,
};
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable;
use gpui_kit::component::input::{Input, InputEvent, InputState};
#[cfg(not(target_os = "macos"))]
use gpui_kit::component::menu::ContextMenuExt as _;
#[cfg(target_os = "macos")]
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tooltip::Tooltip;

use crate::app::{ChannelNamePrompt, Desktop, SelfControl};
use crate::management::{Manage, Operation};
use crate::shortcuts::local;
use crate::theme::*;
use crate::{ChannelNameOperation, NameChannel, i18n};

/// How far the members of a channel are indented under it.
const MEMBER_INDENT: f32 = 26.;

/// How tall a member row is.
///
/// Taller than the line of text it used to be: the state mark and the avatar
/// need the room, and a row that holds a picture should not crop it.
const MEMBER_ROW_HEIGHT: f32 = 28.;

/// The state box in a member row.
const MEMBER_STATE_SLOT: f32 = 12.;

/// The avatar in a member row, smaller than the one in the status bar because
/// the row is.
const MEMBER_AVATAR: f32 = 20.;

/// How far the three parts of a member row sit from each other.
const MEMBER_GAP: f32 = 6.;

const MEMBER_BADGE_SIZE: f32 = 16.;

/// How tall the strip of own-state controls at the foot of the tree is.
///
/// Tall enough for the avatar and the controls to sit in it without touching
/// each other; the strip is a row of targets, not a footnote.
const STATUS_BAR_HEIGHT: f32 = 48.;

/// The box the state dot lives in, so the row does not shift as it changes.
const STATE_SLOT: f32 = 16.;

/// The avatar in the strip.
const SELF_AVATAR: f32 = 28.;

/// One control's box.
const SELF_CONTROL: f32 = 32.;

/// What the dot beside the avatar says about this client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelfState {
    Away,
    SpeakerMuted,
    MicMuted,
    Talking,
    Idle,
}

/// The colour of the dot, when the state is one a dot stands for.
///
/// A channel commander keeps the same two states in orange: the colour says
/// who may take the channel, not what the client is doing, so it survives
/// every state the dot still paints.
pub(crate) fn state_dot_colour(state: SelfState, commander: bool) -> Option<u32> {
    match state {
        SelfState::Away | SelfState::SpeakerMuted | SelfState::MicMuted => None,
        SelfState::Talking => Some(if commander {
            STATUS_COMMANDER_TALKING
        } else {
            STATUS_TALKING
        }),
        SelfState::Idle => Some(if commander {
            STATUS_COMMANDER_IDLE
        } else {
            STATUS_IDLE
        }),
    }
}

/// The mark that says what a client is doing: a dot, or the icon of the state
/// that outranks the dot.
///
/// One box, one state. The box keeps its size whatever is in it, so a row does
/// not shift as the state changes. The status bar and the member list draw the
/// same mark from here; only the sizes differ, because the two rows do not have
/// the same height.
fn state_mark(state: SelfState, commander: bool, slot: f32, glyph: f32, dot: f32) -> Div {
    let shown: gpui::AnyElement = match state {
        SelfState::Away => Icon::new(gpui_kit::assets::IconName::Coffee)
            .with_size(px(glyph))
            .text_color(rgb(TEXT))
            .into_any_element(),
        SelfState::SpeakerMuted => Icon::new(gpui_kit::assets::IconName::VolumeX)
            .with_size(px(glyph))
            .text_color(rgb(DANGER))
            .into_any_element(),
        SelfState::MicMuted => Icon::new(gpui_kit::assets::IconName::MicOff)
            .with_size(px(glyph))
            .text_color(rgb(DANGER))
            .into_any_element(),
        SelfState::Talking | SelfState::Idle => {
            // Both arms are dots; the colour is the only difference, and a
            // channel commander's is orange.
            let colour = state_dot_colour(state, commander).unwrap_or(STATUS_IDLE);
            div()
                .w(px(dot))
                .h(px(dot))
                .rounded_full()
                .bg(rgb(colour))
                .into_any_element()
        }
    };

    div()
        .flex_none()
        .w(px(slot))
        .h(px(slot))
        .flex()
        .items_center()
        .justify_center()
        .child(shown)
}

/// Which state the dot shows.
///
/// One thing at a time, in the order that matters most: away hides everything,
/// then not being able to hear, then not being heard, and only then whether the
/// client is talking.
pub(crate) fn self_state(
    away: bool,
    speaker_muted: bool,
    mic_muted: bool,
    talking: bool,
) -> SelfState {
    if away {
        SelfState::Away
    } else if speaker_muted {
        SelfState::SpeakerMuted
    } else if mic_muted {
        SelfState::MicMuted
    } else if talking {
        SelfState::Talking
    } else {
        SelfState::Idle
    }
}

impl Desktop {
    pub(crate) fn open_channel_name(
        &mut self,
        action: NameChannel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self
            .connection
            .as_ref()
            .filter(|c| c.session.is_some() && c.is_connected() && !c.ended)
        else {
            return;
        };
        let current_name = match action.operation {
            ChannelNameOperation::Create { parent_id: None } => None,
            ChannelNameOperation::Create {
                parent_id: Some(parent_id),
            } => {
                if !connection
                    .snapshot
                    .channels
                    .iter()
                    .any(|channel| channel.id == parent_id)
                {
                    return;
                }
                None
            }
            ChannelNameOperation::Rename { channel_id } => {
                let Some(channel) = connection
                    .snapshot
                    .channels
                    .iter()
                    .find(|channel| channel.id == channel_id)
                else {
                    return;
                };
                Some(channel.name.clone())
            }
        };

        let name = cx.new(|cx| InputState::new(window, cx));
        name.update(cx, |input, cx| {
            input.set_placeholder(i18n::channel_name(self.language), window, cx);
            if let Some(current_name) = current_name {
                input.set_value(current_name, window, cx);
            }
            input.focus(window, cx);
        });
        cx.subscribe_in(&name, window, Self::on_channel_name_input)
            .detach();
        self.channel_name_prompt = Some(ChannelNamePrompt { action, name });
        cx.notify();
    }

    fn on_channel_name_input(
        &mut self,
        _: &gpui::Entity<InputState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::PressEnter { .. }) {
            self.submit_channel_name(cx);
        }
    }

    fn submit_channel_name(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.channel_name_prompt.as_ref() else {
            return;
        };
        let input = prompt.name.read(cx);
        let name = input.value().trim().to_string();
        if input.is_composing() || name.is_empty() {
            return;
        }

        let operation = prompt.action.operation;
        self.channel_name_prompt = None;
        cx.notify();

        let Some(connection) = self
            .connection
            .as_mut()
            .filter(|c| c.session.is_some() && c.is_connected() && !c.ended)
        else {
            return;
        };
        let (command, args) = match operation {
            ChannelNameOperation::Create { parent_id } => {
                let mut args = serde_json::json!({"name": name});
                if let Some(parent_id) = parent_id {
                    args["parentId"] = parent_id.into();
                }
                ("channel_create", args)
            }
            ChannelNameOperation::Rename { channel_id } => (
                "channel_edit",
                serde_json::json!({"channelId": channel_id, "name": name}),
            ),
        };
        let error = connection.exec(command, &args.to_string());
        if !error.is_empty() {
            connection.push_error(&error);
        }
    }

    pub(crate) fn render_channel_name_prompt(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let prompt = self.channel_name_prompt.as_ref()?;
        let language = self.language;
        let (title, submit) = match prompt.action.operation {
            ChannelNameOperation::Create { parent_id: None } => (
                i18n::create_top_level_channel(language),
                i18n::create_channel(language),
            ),
            ChannelNameOperation::Create { parent_id: Some(_) } => (
                i18n::create_subchannel(language),
                i18n::create_channel(language),
            ),
            ChannelNameOperation::Rename { .. } => {
                let label = i18n::rename_channel(language);
                (label, label)
            }
        };
        Some(
            div()
                .absolute()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.channel_name_prompt = None;
                        cx.notify();
                    }),
                )
                .child(div().absolute().inset_0().bg(rgb(0x000000)).opacity(0.5))
                .child(
                    div()
                        .absolute()
                        .top_1_3()
                        .left_1_2()
                        .w(px(320.))
                        .mx(px(-160.))
                        .rounded_lg()
                        .bg(rgb(BG))
                        .border_1()
                        .border_color(rgb(HAIRLINE))
                        .shadow_lg()
                        .p(px(SETTINGS_PAD))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .on_mouse_down(MouseButton::Left, |_, _, cx: &mut gpui::App| {
                            cx.stop_propagation()
                        })
                        .child(div().text_sm().text_color(rgb(TEXT)).child(title))
                        .child(
                            div()
                                .h(px(CONTROL_HEIGHT))
                                .rounded_md()
                                .bg(rgb(INPUT))
                                .border_1()
                                .border_color(rgb(HAIRLINE))
                                .flex()
                                .items_center()
                                .child(
                                    Input::new(&prompt.name)
                                        .appearance(false)
                                        .focus_bordered(false),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_3()
                                .child(
                                    div()
                                        .id("channel-name-cancel")
                                        .h(px(CONTROL_HEIGHT))
                                        .px(px(12.))
                                        .rounded_md()
                                        .border_1()
                                        .border_color(rgb(HAIRLINE))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_sm()
                                        .text_color(rgb(MUTED))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.channel_name_prompt = None;
                                                cx.notify();
                                            }),
                                        )
                                        .child(crate::i18n::cancel(language)),
                                )
                                .child(
                                    div()
                                        .id("channel-name-submit")
                                        .h(px(CONTROL_HEIGHT))
                                        .px(px(12.))
                                        .rounded_md()
                                        .bg(rgb(SELECTED))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_sm()
                                        .text_color(rgb(TEXT))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.submit_channel_name(cx)
                                            }),
                                        )
                                        .child(submit),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The channel tree.
    pub(crate) fn render_channels(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(connection) = self
            .connection
            .as_ref()
            .filter(|connection| !connection.ended)
        else {
            return div()
                .size_full()
                .bg(rgb(SIDEBAR))
                .debug_selector(|| "channel-tree".to_string());
        };

        let can_create =
            connection.session.is_some() && connection.is_connected() && !connection.ended;
        let connection_id = connection.id;
        let snapshot = &connection.snapshot;
        // The demo's carousel moves the ball without touching the snapshot, and
        // this client's member row is the same ball: the tree and the status bar
        // have to agree about the client they both describe.
        let own_talking = match &self.demo_status {
            Some(status) => status.talking,
            None => snapshot.own_talking,
        };
        let mut channels = HashMap::new();
        for channel in &snapshot.channels {
            channels.insert(channel.id, channel);
        }
        let mut counts = HashMap::new();
        for user in &snapshot.users {
            *counts.entry(user.channel_id).or_insert(0usize) += 1;
        }

        // The tree is built from owned copies: the listeners below outlive
        // this call, so they cannot borrow the snapshot.
        let channel_groups = visible_groups(&snapshot.channel_groups);
        let server_groups = visible_groups(&snapshot.server_groups);
        let own_channel_id = snapshot.own_channel_id;
        let language = self.language;
        let tree: Vec<ChannelRow> = snapshot
            .channel_tree
            .iter()
            .filter_map(|node| {
                let channel = channels.get(&node.id)?;
                Some(ChannelRow {
                    id: channel.id,
                    name: channel.name.clone(),
                    depth: node.depth,
                    is_current: own_channel_id == Some(channel.id),
                    is_default: channel.is_default,
                    user_count: counts.get(&channel.id).copied().unwrap_or(0),
                    folded: self.folded_channels.contains(&channel.id),
                    members: snapshot
                        .users
                        .iter()
                        .filter(|user| user.channel_id == channel.id)
                        .map(|user| Member {
                            id: user.id,
                            nickname: user.nickname.clone(),
                            avatar_hash: user.avatar_hash.clone(),
                            my_teamspeak_avatar: user.my_teamspeak_avatar.clone(),
                            my_teamspeak_id: user.my_teamspeak_id.clone(),
                            is_own: Some(user.id) == snapshot.own_client_id,
                            // The library already keeps this client's own row
                            // in step with its voice; the demo carousel is the
                            // one source the snapshot does not carry.
                            talking: user.talking
                                || (Some(user.id) == snapshot.own_client_id && own_talking),
                            away: user.away,
                            mic_muted: user.input_muted,
                            speaker_muted: user.output_muted,
                            commander: user.is_channel_commander,
                            badges: user
                                .signed_badges
                                .iter()
                                .filter_map(|uuid| crate::badges::path_for(uuid))
                                .collect(),
                            groups: channel_groups
                                .get(&user.channel_group)
                                .into_iter()
                                .chain(
                                    user.server_groups
                                        .iter()
                                        .filter_map(|id| server_groups.get(id)),
                                )
                                .map(|group| GroupMark {
                                    name: group.name.trim().to_owned().into(),
                                    icon_id: group.icon_id,
                                })
                                .collect(),
                        })
                        .collect(),
                })
            })
            .collect();

        let mut rows = div().flex_none().flex().flex_col().py(px(4.));
        for row in tree {
            let channel_id = row.id;
            let mut members = div()
                .flex()
                .flex_col()
                .debug_selector(|| "channel-members".to_string());
            for member in &row.members {
                members = members.child(self.render_member(cx, member));
            }
            // The fold's height is computable because every member row is a
            // fixed height; GPUI cannot animate to "auto". The animation key
            // includes the toggle count, so a click replays it and a first
            // render does not.
            let toggles = self.fold_animations.get(&channel_id).copied().unwrap_or(0);
            let full_height = row.members.len() as f32 * MEMBER_ROW_HEIGHT;
            let members = if toggles == 0 {
                Some(members.into_any_element())
            } else {
                let folded = row.folded;
                Some(
                    members
                        .with_animation(
                            format!("members-{channel_id}-{toggles}"),
                            Animation::new(Duration::from_millis(240))
                                .with_easing(gpui::ease_out_quint()),
                            move |el, delta| {
                                let t = if folded { 1.0 - delta } else { delta };
                                if t >= 1.0 {
                                    el
                                } else {
                                    // Opacity reaches 1 at three quarters of
                                    // the height's time: on the way in the
                                    // content is solid before it is cut off.
                                    el.h(px(full_height * t))
                                        .overflow_hidden()
                                        .opacity((t * 1.3333).min(1.0))
                                }
                            },
                        )
                        .into_any_element(),
                )
            };

            let channel_header = div()
                .id(("channel-row", row.id as usize))
                .flex()
                .items_center()
                .when(row.is_current, |this| this.bg(rgb(SELECTED)))
                .gap_2()
                .h(px(28.))
                .pl(px(12. + row.depth as f32 * 14.))
                .pr(px(12.))
                .hover(|this| this.bg(rgb(HOVER)))
                .child(self.render_fold_arrow(cx, row.id, row.folded))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .debug_selector(|| "channel-name".to_string())
                        .text_sm()
                        .text_color(if row.is_current {
                            rgb(TEXT)
                        } else {
                            rgb(MUTED)
                        })
                        .truncate()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                this.on_channel_name_click(event, channel_id, window, cx);
                            }),
                        )
                        .child(row.name.clone()),
                )
                .when(row.user_count > 0, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{}", row.user_count)),
                    )
                })
                .can_drop(move |value, _, _| {
                    value
                        .downcast_ref::<MemberDrag>()
                        .is_some_and(|drag| drag.accepts(connection_id, channel_id))
                })
                .drag_over::<MemberDrag>(move |style, drag, _, _| {
                    if drag.accepts(connection_id, channel_id) {
                        style.bg(rgb(SELECTED))
                    } else {
                        style
                    }
                })
                .on_drop(cx.listener(move |this, drag: &MemberDrag, window, cx| {
                    this.drop_member(drag, connection_id, channel_id, window, cx);
                }));
            let create = NameChannel {
                operation: ChannelNameOperation::Create {
                    parent_id: Some(channel_id),
                },
            };
            let rename = NameChannel {
                operation: ChannelNameOperation::Rename { channel_id },
            };
            let management = [
                (
                    local(language, "编辑频道…", "Edit channel…"),
                    Operation::Edit,
                ),
                (
                    local(language, "删除频道…", "Delete channel…"),
                    Operation::Delete,
                ),
            ]
            .into_iter()
            .filter(|(_, operation)| *operation != Operation::Delete || !row.is_default)
            .map(|(label, operation)| {
                (
                    label,
                    Manage {
                        connection: connection_id,
                        channel: Some(channel_id),
                        peer: None,
                        operation,
                    },
                )
            })
            .collect::<Vec<_>>();
            let files = crate::channel_files::OpenChannelFiles { channel_id };
            let files_label = local(language, "频道文件…", "Channel files…");
            #[cfg(not(target_os = "macos"))]
            let channel_header = channel_header.context_menu(move |menu, _, _| {
                let menu = menu
                    .menu(i18n::create_subchannel(language), Box::new(create.clone()))
                    .menu(
                        i18n::rename_channel_menu(language),
                        Box::new(rename.clone()),
                    )
                    .menu(files_label, Box::new(files.clone()));
                management.iter().fold(menu, |menu, (label, action)| {
                    menu.menu(*label, Box::new(action.clone()))
                })
            });
            #[cfg(target_os = "macos")]
            let channel_header = channel_header.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, event: &MouseDownEvent, window, cx| {
                    let menu = NativeMenu::new()
                        .menu(i18n::create_subchannel(language), Box::new(create.clone()))
                        .menu(
                            i18n::rename_channel_menu(language),
                            Box::new(rename.clone()),
                        )
                        .menu(files_label, Box::new(files.clone()));
                    management
                        .iter()
                        .fold(menu, |menu, (label, action)| {
                            menu.menu(*label, Box::new(action.clone()))
                        })
                        .show(event.position, window, cx);
                }),
            );

            rows = rows.child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .child(channel_header)
                    .when(!row.folded || toggles > 0, |this| this.children(members)),
            );
        }

        // Give the free space its own hitbox so a channel or user row never
        // opens the top-level menu.
        let blank = div().id("channel-tree-blank").w_full().flex_1();
        let blank = if can_create {
            let create = NameChannel {
                operation: ChannelNameOperation::Create { parent_id: None },
            };
            #[cfg(target_os = "macos")]
            let blank = blank.on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, window, cx| {
                    NativeMenu::new()
                        .menu(
                            i18n::create_top_level_channel(language),
                            Box::new(create.clone()),
                        )
                        .show(event.position, window, cx);
                },
            );
            #[cfg(not(target_os = "macos"))]
            let blank = blank.context_menu(move |menu, _, _| {
                menu.menu(
                    i18n::create_top_level_channel(language),
                    Box::new(create.clone()),
                )
            });
            blank.into_any_element()
        } else {
            blank.into_any_element()
        };

        div()
            .size_full()
            .bg(rgb(SIDEBAR))
            .flex()
            .flex_col()
            .pt(px(HEADER_HEIGHT))
            .debug_selector(|| "channel-tree".to_string())
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .overflow_y_scrollbar()
                    .child(rows)
                    .child(blank),
            )
            .child(self.render_self_status(cx))
    }

    /// The strip at the foot of the tree: this client's own state.
    ///
    /// There is no audio backend yet, so muting here is a statement to the
    /// server — the buttons show what the server believes, not a local
    /// capture device.
    fn render_self_status(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(connection) = &self.connection else {
            return div();
        };
        // The controls read the snapshot; the dot reads what the demo carousel
        // is showing when there is one, so the two never move together.
        let (mic_muted, speaker_muted, away) = (
            connection.snapshot.input_muted,
            connection.snapshot.output_muted,
            connection.snapshot.away,
        );
        // The ball is what the carousel may move; the three states that draw
        // an icon come from the snapshot either way, so pressing a control
        // still shows on the dot.
        let (dot_talking, dot_commander) = match &self.demo_status {
            Some(status) => (status.talking, status.commander),
            None => (
                connection.snapshot.own_talking,
                // A channel commander may take the channel; the dot says so in
                // orange.
                connection
                    .snapshot
                    .users
                    .iter()
                    .find(|user| Some(user.id) == connection.snapshot.own_client_id)
                    .is_some_and(|user| user.is_channel_commander),
            ),
        };
        // The nickname the server has this client under; the client list is
        // the fallback because the join can arrive before the row does.
        let nickname = if connection.snapshot.nickname.is_empty() {
            connection
                .snapshot
                .users
                .iter()
                .find(|user| Some(user.id) == connection.snapshot.own_client_id)
                .map(|user| user.nickname.clone())
                .unwrap_or_default()
        } else {
            connection.snapshot.nickname.clone()
        };
        // The client's own picture. Owned, because the borrow of the
        // connection has to end before the controls below are built.
        let own = connection
            .snapshot
            .users
            .iter()
            .find(|user| Some(user.id) == connection.snapshot.own_client_id);
        let own_hash = own.map(|user| user.avatar_hash.clone()).unwrap_or_default();
        let own_myts = own
            .map(|user| user.my_teamspeak_avatar.clone())
            .unwrap_or_default();
        let picture = connection
            .avatars
            .picture(&own_hash, &own_myts)
            .or_else(|| connection.avatars.own_picture())
            .map(std::path::Path::to_path_buf);

        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(STATUS_BAR_HEIGHT))
            .px(px(12.))
            .border_t_1()
            .border_color(rgb(HAIRLINE))
            .debug_selector(|| "self-status".to_string())
            .child(self.render_self_state(
                away,
                speaker_muted,
                mic_muted,
                dot_talking,
                dot_commander,
            ))
            .child(crate::avatar::avatar(picture.as_deref(), SELF_AVATAR))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .child(nickname),
            )
            .child(self.render_control(
                cx,
                SelfControl::Mic,
                "mic",
                if mic_muted {
                    gpui_kit::assets::IconName::MicOff
                } else {
                    gpui_kit::assets::IconName::Mic
                },
                if mic_muted { DANGER } else { MUTED },
            ))
            .child(self.render_control(
                cx,
                SelfControl::Speaker,
                "speaker",
                if speaker_muted {
                    gpui_kit::assets::IconName::VolumeX
                } else {
                    gpui_kit::assets::IconName::Volume2
                },
                if speaker_muted { DANGER } else { MUTED },
            ))
            .child(self.render_control(
                cx,
                SelfControl::Away,
                "away",
                gpui_kit::assets::IconName::Coffee,
                if away { TEXT } else { MUTED },
            ))
    }

    /// The dot left of the avatar: what this client is doing, at a glance.
    ///
    /// One slot, one state, in the order that changes the most about the
    /// connection: away, then the speaker, then the microphone, and only then
    /// whether the client is talking. The slot keeps its size whatever is in
    /// it, so the row does not shift as the state changes.
    fn render_self_state(
        &self,
        away: bool,
        speaker_muted: bool,
        mic_muted: bool,
        talking: bool,
        commander: bool,
    ) -> impl IntoElement {
        let state = self_state(away, speaker_muted, mic_muted, talking);
        state_mark(state, commander, STATE_SLOT, 14., 9.)
            .debug_selector(|| "self-state".to_string())
    }

    /// One control in the strip.
    fn render_control(
        &mut self,
        cx: &mut Context<Self>,
        control: SelfControl,
        id: &'static str,
        icon: gpui_kit::assets::IconName,
        colour: u32,
    ) -> impl IntoElement {
        div()
            .id(format!("self-control-{id}"))
            .flex_none()
            .w(px(SELF_CONTROL))
            .h(px(SELF_CONTROL))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .debug_selector(move || format!("self-control-{id}"))
            .hover(|this| this.bg(rgb(HOVER)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.toggle_control(control);
                    cx.notify();
                }),
            )
            .child(Icon::new(icon).with_size(px(16.)).text_color(rgb(colour)))
            .into_any_element()
    }

    /// The arrow that folds a channel's member list away.
    ///
    /// The arrow is its own target: a click on it folds the channel and does
    /// not reach the name, so the two gestures never fight over one click.
    fn render_fold_arrow(
        &mut self,
        cx: &mut Context<Self>,
        channel_id: i64,
        folded: bool,
    ) -> impl IntoElement {
        // The arrow is always the right-pointing chevron, turned a quarter
        // clockwise when the list is open; the turn is animated with the
        // list's own timing and key.
        let toggles = self.fold_animations.get(&channel_id).copied().unwrap_or(0);
        let icon = Icon::new(gpui_kit::assets::IconName::ChevronRight)
            .with_size(px(12.))
            .text_color(rgb(MUTED));
        let icon = if toggles == 0 {
            let angle = if folded {
                0.
            } else {
                std::f32::consts::FRAC_PI_2
            };
            icon.rotate(radians(angle)).into_any_element()
        } else {
            icon.with_animation(
                format!("fold-arrow-{channel_id}-{toggles}"),
                Animation::new(Duration::from_millis(240)).with_easing(gpui::ease_out_quint()),
                move |icon, delta| {
                    let t = if folded { 1.0 - delta } else { delta };
                    icon.rotate(radians(t * std::f32::consts::FRAC_PI_2))
                },
            )
            .into_any_element()
        };
        div()
            .id(("channel-fold", channel_id as usize))
            .flex_none()
            .w(px(18.))
            .h(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .debug_selector(|| "channel-fold".to_string())
            .child(icon)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                    this.toggle_channel_folded(channel_id);
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// One client in a channel's member list.
    ///
    /// A double click on a member opens the private conversation with them:
    /// the name is the only handle a member has, so it is also the way to
    /// talk to them.
    fn render_member(&self, cx: &mut Context<Self>, member: &Member) -> gpui::AnyElement {
        let id = member.id;
        let nickname = member.nickname.clone();
        // The same mark as the status bar's, at the size this row can carry: a
        // member who is away, has one ear off, has the microphone off, is
        // talking, or is doing none of those.
        let state = self_state(
            member.away,
            member.speaker_muted,
            member.mic_muted,
            member.talking,
        );

        let row = div()
            // A member is a target too — a double click opens the private
            // conversation — so it answers the pointer the way the channel
            // rows above it do.
            .id(("member-row", member.id as usize))
            .flex()
            .items_center()
            .gap(px(MEMBER_GAP))
            .h(px(MEMBER_ROW_HEIGHT))
            .pl(px(MEMBER_INDENT))
            .pr(px(12.))
            .hover(|this| this.bg(rgb(HOVER)))
            .debug_selector(|| member.nickname.clone())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if event.click_count < 2 {
                        return;
                    }
                    cx.stop_propagation();
                    let uid = this
                        .connection
                        .as_ref()
                        .and_then(|c| c.snapshot.users.iter().find(|u| u.id == id))
                        .map(|u| u.uid.clone())
                        .unwrap_or_default();
                    this.select_private_chat(
                        crate::chat::PeerKey { id, uid },
                        nickname.clone(),
                        window,
                        cx,
                    );
                    cx.notify();
                }),
            )
            .child(
                state_mark(state, member.commander, MEMBER_STATE_SLOT, 11., 7.)
                    .debug_selector(move || format!("member-state-{id}")),
            )
            .child(crate::avatar::avatar(
                self.connection.as_ref().and_then(|connection| {
                    connection
                        .avatars
                        .member_picture(
                            &member.avatar_hash,
                            &member.my_teamspeak_avatar,
                            &member.my_teamspeak_id,
                        )
                        .or_else(|| {
                            if member.is_own {
                                connection.avatars.own_picture()
                            } else {
                                None
                            }
                        })
                }),
                MEMBER_AVATAR,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .truncate()
                    .child(member.nickname.clone()),
            )
            .when(
                !member.badges.is_empty() || !member.groups.is_empty(),
                |row| {
                    row.child(
                        div()
                            .id("member-decorations")
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .min_w(px(0.))
                            .max_w(relative(0.5))
                            .overflow_x_scroll()
                            .children(member.badges.iter().map(|path| {
                                img(path.clone()).flex_none().size(px(MEMBER_BADGE_SIZE))
                            }))
                            .children(
                                member
                                    .groups
                                    .iter()
                                    .enumerate()
                                    .map(|(index, group)| group.render(index)),
                            ),
                    )
                },
            );
        let Some(connection) = self.connection.as_ref().filter(|connection| {
            connection.session.is_some() && connection.is_connected() && !connection.ended
        }) else {
            return row.into_any_element();
        };
        let Some(user) = connection
            .snapshot
            .users
            .iter()
            .find(|user| user.id == id && user.client_type == 0)
        else {
            return row.into_any_element();
        };
        let peer = crate::chat::PeerKey {
            id,
            uid: user.uid.clone(),
        };
        let connection_id = connection.id;
        let row = row.on_drag(
            MemberDrag {
                connection_id,
                source_channel: user.channel_id,
                peer: peer.clone(),
                nickname: member.nickname.clone(),
            },
            |drag, _, _, cx| cx.new(|_| drag.clone()),
        );
        if member.is_own {
            return row.into_any_element();
        }
        let desktop = cx.entity().downgrade();
        #[cfg(target_os = "macos")]
        let row = row.on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                let Some(actions) = desktop
                    .upgrade()
                    .and_then(|desktop| desktop.read(cx).member_menu_actions(connection_id, &peer))
                else {
                    return;
                };
                cx.stop_propagation();
                actions
                    .into_iter()
                    .fold(NativeMenu::new(), |menu, (label, action)| {
                        menu.menu(label, Box::new(action))
                    })
                    .show(event.position, window, cx);
            },
        );
        #[cfg(not(target_os = "macos"))]
        let row = {
            row.context_menu(move |menu, _, cx| {
                let Some(actions) = desktop
                    .upgrade()
                    .and_then(|desktop| desktop.read(cx).member_menu_actions(connection_id, &peer))
                else {
                    return menu;
                };
                actions.into_iter().fold(menu, |menu, (label, action)| {
                    menu.menu(label, Box::new(action))
                })
            })
        };
        row.into_any_element()
    }

    fn member_menu_actions(
        &self,
        connection_id: u64,
        peer: &crate::chat::PeerKey,
    ) -> Option<[(&'static str, Manage); 4]> {
        let connection = self.connection.as_ref().filter(|connection| {
            connection.id == connection_id
                && connection.session.is_some()
                && connection.is_connected()
                && !connection.ended
                && connection
                    .snapshot
                    .users
                    .iter()
                    .any(|user| user.id == peer.id && user.uid == peer.uid)
        })?;
        let muted = connection
            .member_volumes
            .get(peer)
            .is_some_and(|volume| volume.muted);
        let label = |zh, en| local(self.language, zh, en);
        let mute_label = if muted {
            label("取消静音", "Unmute")
        } else {
            label("本地静音", "Mute locally")
        };
        Some(
            [
                (mute_label, Operation::Mute),
                (label("调整音量…", "Set volume…"), Operation::Volume),
                (label("戳一戳…", "Poke…"), Operation::Poke),
                (label("踢出服务器…", "Kick from server…"), Operation::Kick),
            ]
            .map(|(label, operation)| {
                (
                    label,
                    Manage {
                        connection: connection_id,
                        channel: None,
                        peer: Some(peer.clone()),
                        operation,
                    },
                )
            }),
        )
    }

    fn drop_member(
        &mut self,
        drag: &MemberDrag,
        connection_id: u64,
        target: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !drag.accepts(connection_id, target) {
            return;
        }
        let Some(connection) = self.connection.as_ref().filter(|connection| {
            connection.id == connection_id
                && connection.session.is_some()
                && connection.is_connected()
                && !connection.ended
                && connection.snapshot.users.iter().any(|user| {
                    user.id == drag.peer.id
                        && user.uid == drag.peer.uid
                        && user.channel_id == drag.source_channel
                })
        }) else {
            return;
        };
        cx.stop_propagation();
        if connection.snapshot.own_client_id == Some(drag.peer.id) {
            self.request_channel(target, window, cx);
        } else {
            self.manage(
                &Manage {
                    connection: connection_id,
                    channel: Some(target),
                    peer: Some(drag.peer.clone()),
                    operation: Operation::Move,
                },
                window,
                cx,
            );
        }
    }
}

#[derive(Clone)]
struct MemberDrag {
    connection_id: u64,
    source_channel: i64,
    peer: crate::chat::PeerKey,
    nickname: String,
}

impl MemberDrag {
    fn accepts(&self, connection_id: u64, target: i64) -> bool {
        self.connection_id == connection_id && self.source_channel != target
    }
}

impl Render for MemberDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(220.))
            .truncate()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(rgb(SELECTED))
            .text_color(rgb(TEXT))
            .text_sm()
            .child(self.nickname.clone())
    }
}

/// Index visible group marks, leaving membership order to the row.
fn visible_groups(
    groups: &[litespeak_client::state::GroupEntry],
) -> HashMap<i64, &litespeak_client::state::GroupEntry> {
    groups
        .iter()
        .filter_map(|group| {
            let name = group.name.trim();
            (group.id != 0
                && group.group_type != "template"
                && !name.is_empty()
                && !["Normal", "Bot", "Guest"]
                    .iter()
                    .any(|hidden| name.eq_ignore_ascii_case(hidden)))
            .then_some((group.id, group))
        })
        .collect()
}

/// One channel as the tree draws it.
struct ChannelRow {
    id: i64,
    name: String,
    depth: i32,
    is_current: bool,
    is_default: bool,
    user_count: usize,
    folded: bool,
    members: Vec<Member>,
}

/// One client as a member list draws it.
struct Member {
    id: i32,
    nickname: String,
    /// The hash the server announced, empty when the member has no picture.
    avatar_hash: String,
    /// The account picture's file name, empty when the member has none.
    my_teamspeak_avatar: String,
    my_teamspeak_id: String,
    /// Whether this row is this client.
    is_own: bool,
    talking: bool,
    away: bool,
    mic_muted: bool,
    speaker_muted: bool,
    commander: bool,
    badges: Vec<gpui::SharedString>,
    groups: Vec<GroupMark>,
}

struct GroupMark {
    name: gpui::SharedString,
    icon_id: i64,
}

impl GroupMark {
    fn render(&self, index: usize) -> impl IntoElement {
        let name = self.name.clone();
        let mark = div()
            .id(("member-group", index))
            .flex_none()
            .size(px(MEMBER_BADGE_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx));

        if let Some(path) = crate::group_icons::path_for(self.icon_id) {
            mark.child(img(path).size_full())
        } else {
            let initial = self
                .name
                .chars()
                .next()
                .expect("group names are nonempty")
                .to_ascii_uppercase()
                .to_string();
            mark.rounded(px(4.))
                .bg(rgb(INPUT))
                .border_1()
                .border_color(rgb(HAIRLINE))
                .text_color(rgb(TEXT))
                .text_size(px(10.))
                .child(initial)
        }
    }
}

#[cfg(test)]
mod drag_tests {
    use super::*;

    #[test]
    fn member_drop_rejects_the_source_channel_and_previous_connection() {
        let drag = MemberDrag {
            connection_id: 2,
            source_channel: 10,
            peer: crate::chat::PeerKey {
                id: 1,
                uid: "uid-1".into(),
            },
            nickname: "Alice".into(),
        };
        assert!(!drag.accepts(2, 10));
        assert!(!drag.accepts(3, 11));
        assert!(drag.accepts(2, 11));
    }
}
