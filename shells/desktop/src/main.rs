//! LiteSpeak desktop shell — a GPUI front end for the shared core.
//!
//! The shell links `litespeak-client` directly: no C ABI, no dynamic library.
//! It polls the typed `Snapshot` on the UI tick and drains the core's event
//! queue, so the desktop path exercises the same session logic as Android.

use std::{rc::Rc, time::Duration};

use gpui::{
    App, Application, Bounds, Context, FocusHandle, FontWeight, KeyDownEvent, MouseButton, Timer,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb,
};
use litespeak_client::{
    ChannelEntry, QueuedEvent, Session, SessionConfig, Snapshot, UserEntry, Value,
};

// ── tokens ─────────────────────────────────────────────────────────────────

const INK: u32 = 0x0B1216;
const PANEL: u32 = 0x101B20;
const PANEL_2: u32 = 0x142228;
const BONE: u32 = 0xE7E0D2;
const MUTED: u32 = 0x8F9B96;
const HAIRLINE: u32 = 0x223238;
const BRASS: u32 = 0xC8A24A;
const CORAL: u32 = 0xE0634B;
const SAGE: u32 = 0x83A39A;

const UI_FONT: &str = "Avenir Next";
const MONO_FONT: &str = "Menlo";

// ── local state ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusField {
    Address,
    Nickname,
    Message,
}

struct ChatLine {
    from: String,
    text: String,
    mine: bool,
}

struct Desktop {
    session: Option<Rc<Session>>,
    snapshot: Snapshot,
    lines: Vec<ChatLine>,
    address: String,
    nickname: String,
    draft: String,
    error: Option<String>,
    ever_connected: bool,
    focus: Option<FocusField>,
    address_focus: FocusHandle,
    nickname_focus: FocusHandle,
    message_focus: FocusHandle,
    selected_channel: Option<i64>,
}

impl Desktop {
    fn new(cx: &mut Context<Self>) -> Self {
        let address_focus = cx.focus_handle();
        let nickname_focus = cx.focus_handle();
        let message_focus = cx.focus_handle();
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut this = Self {
            session: None,
            snapshot: Snapshot::default(),
            lines: Vec::new(),
            address: args.first().cloned().unwrap_or_default(),
            nickname: args.get(1).cloned().unwrap_or_default(),
            draft: String::new(),
            error: None,
            ever_connected: false,
            focus: None,
            address_focus,
            nickname_focus,
            message_focus,
            selected_channel: None,
        };

        // One UI clock. The core keeps its own 20 ms audio clock; 40 ms is
        // enough for the member list and chat to feel live without redrawing
        // every frame while nothing changes.
        cx.spawn(async move |this, cx| {
            loop {
                Timer::after(Duration::from_millis(40)).await;
                let alive = this.update(cx, |this, cx| this.tick(cx)).unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();

        if !this.address.is_empty() && !this.nickname.is_empty() {
            this.connect(cx);
        }
        this
    }

    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.session.clone() else {
            return true;
        };

        let snapshot = session.snapshot();
        let changed = snapshot.rev != self.snapshot.rev;
        if changed {
            if snapshot.connected {
                self.ever_connected = true;
            }
            if self.selected_channel.is_none() {
                self.selected_channel = snapshot.own_channel_id;
            }
            self.snapshot = snapshot;
        }

        let events = session.drain_events();
        let has_events = !events.is_empty();
        for event in events {
            self.apply_event(&event);
        }

        if changed || has_events {
            cx.notify();
        }
        true
    }

    fn apply_event(&mut self, event: &QueuedEvent) {
        match event.kind.as_str() {
            "text_message" => {
                let text = event_str(event, "message");
                if text.is_empty() {
                    return;
                }
                self.lines.push(ChatLine {
                    from: event_str(event, "from_name"),
                    text,
                    mine: event_bool(event, "from_self"),
                });
                if self.lines.len() > 300 {
                    self.lines.remove(0);
                }
            }
            "poked" => {
                self.lines.push(ChatLine {
                    from: event_str(event, "from_name"),
                    text: format!("poked you: {}", event_str(event, "message")),
                    mine: false,
                });
            }
            "error" => {
                self.error = Some(event_str(event, "message"));
                self.session = None;
                self.snapshot = Snapshot::default();
                self.ever_connected = false;
            }
            "disconnected" => {
                self.error = Some("The line closed before the server answered.".to_string());
                self.session = None;
                self.snapshot = Snapshot::default();
                self.ever_connected = false;
            }
            _ => {}
        }
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        let address = self.address.trim().to_string();
        let nickname = self.nickname.trim().to_string();
        if address.is_empty() {
            self.error = Some("Enter a server address first.".to_string());
            cx.notify();
            return;
        }
        if nickname.is_empty() {
            self.error = Some("Enter a nickname first.".to_string());
            cx.notify();
            return;
        }

        let config = SessionConfig {
            address,
            nickname: nickname.clone(),
            ..SessionConfig::default()
        };
        match Session::connect(config) {
            Ok(session) => {
                self.session = Some(Rc::new(session));
                self.snapshot = Snapshot::default();
                self.lines.clear();
                self.error = None;
                self.ever_connected = false;
                self.selected_channel = None;
                self.focus = None;
                cx.notify();
            }
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    fn disconnect(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.take() {
            session.disconnect();
        }
        self.snapshot = Snapshot::default();
        self.lines.clear();
        self.ever_connected = false;
        self.selected_channel = None;
        self.focus = None;
        cx.notify();
    }

    fn join_channel(&mut self, channel_id: i64, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.exec("join_channel", &format!(r#"{{"channelId":{channel_id}}}"#));
            self.selected_channel = Some(channel_id);
            cx.notify();
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.draft.trim().to_string();
        if text.is_empty() {
            return;
        }
        if let Some(session) = &self.session {
            let payload = format!(
                r#"{{"target":"channel","message":{}}}"#,
                serde_json::to_string(&text).unwrap_or_else(|_| "\"\"".to_string())
            );
            session.exec("send_text", &payload);
            self.draft.clear();
            cx.notify();
        }
    }

    fn toggle_mic(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            let muted = !self.snapshot.input_muted;
            session.exec("set_input_muted", &format!(r#"{{"muted":{muted}}}"#));
            self.snapshot.input_muted = muted;
            cx.notify();
        }
    }

    fn toggle_speaker(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            let muted = !self.snapshot.output_muted;
            session.exec("set_output_muted", &format!(r#"{{"muted":{muted}}}"#));
            self.snapshot.output_muted = muted;
            cx.notify();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, field: FocusField, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "enter" {
            match field {
                FocusField::Address | FocusField::Nickname => self.connect(cx),
                FocusField::Message => self.send(cx),
            }
            return;
        }

        let target = match field {
            FocusField::Address => &mut self.address,
            FocusField::Nickname => &mut self.nickname,
            FocusField::Message => &mut self.draft,
        };
        if key == "backspace" {
            target.pop();
        } else if let Some(text) = event.keystroke.key_char.as_deref() {
            target.push_str(text);
        }
        cx.notify();
    }

    fn online(&self) -> bool {
        self.snapshot.connected
    }

    fn status_text(&self) -> &'static str {
        if self.snapshot.connected {
            "connected"
        } else if self.ever_connected {
            "connection lost"
        } else if self.session.is_some() {
            "opening the line…"
        } else {
            "offline"
        }
    }

    fn selected_channel(&self) -> Option<&ChannelEntry> {
        let id = self.selected_channel.or(self.snapshot.own_channel_id)?;
        self.snapshot
            .channels
            .iter()
            .find(|channel| channel.id == id)
    }

    fn current_channel(&self) -> Option<&ChannelEntry> {
        self.snapshot.own_channel_id.and_then(|id| {
            self.snapshot
                .channels
                .iter()
                .find(|channel| channel.id == id)
        })
    }
}

// ── render ─────────────────────────────────────────────────────────────────

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.session.is_none() {
            self.render_connect(window, cx).into_any_element()
        } else {
            self.render_session(window, cx).into_any_element()
        }
    }
}

impl Desktop {
    fn render_connect(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let address = self.address.clone();
        let nickname = self.nickname.clone();
        let error = self.error.clone();
        let address_focus = self.address_focus.clone();
        let nickname_focus = self.nickname_focus.clone();
        let address_focused = self.focus == Some(FocusField::Address);
        let nickname_focused = self.focus == Some(FocusField::Nickname);

        div()
            .size_full()
            .bg(rgb(INK))
            .text_color(rgb(BONE))
            .font_family(UI_FONT)
            .flex()
            .flex_col()
            .child(
                div()
                    .id("connect-titlebar")
                    .h(px(72.))
                    .pl(px(96.))
                    .pr_8()
                    .flex()
                    .items_center()
                    .justify_between()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.start_window_move()
                    })
                    .on_click(|event, window, _| {
                        if event.click_count() == 2 {
                            window.titlebar_double_click()
                        }
                    })
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::BOLD)
                            .child("LiteSpeak"),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.))
                            .text_color(rgb(MUTED))
                            .child("voice desk / desktop"),
                    ),
            )
            .child(rule())
            .child(
                div()
                    .flex_1()
                    .px(px(72.))
                    .flex()
                    .items_center()
                    .gap_16()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_5()
                            .child(
                                div()
                                    .text_size(px(64.))
                                    .line_height(px(64.))
                                    .font_weight(FontWeight::BOLD)
                                    .child("LiteSpeak"),
                            )
                            .child(
                                div()
                                    .w(px(72.))
                                    .h(px(2.))
                                    .bg(rgb(BRASS)),
                            )
                            .child(
                                div()
                                    .max_w(px(390.))
                                    .text_size(px(16.))
                                    .line_height(px(24.))
                                    .text_color(rgb(MUTED))
                                    .child("A quiet place to talk. No feed, no cards, no noise between you and the room."),
                            ),
                    )
                    .child(
                        div()
                            .w(px(380.))
                            .flex()
                            .flex_col()
                            .gap_5()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(rgb(MUTED))
                                    .child("Connect to a server"),
                            )
                            .child(field(
                                "address",
                                "Server",
                                &address,
                                "ts.example.com",
                                address_focused,
                                address_focus,
                                FocusField::Address,
                                cx,
                            ))
                            .child(field(
                                "nickname",
                                "Name in the room",
                                &nickname,
                                "your name",
                                nickname_focused,
                                nickname_focus,
                                FocusField::Nickname,
                                cx,
                            ))
                            .child(
                                div()
                                    .id("connect")
                                    .mt_2()
                                    .h(px(42.))
                                    .px_5()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(rgb(BRASS))
                                    .text_color(rgb(INK))
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::BOLD)
                                    .cursor_pointer()
                                    .active(|this| this.opacity(0.85))
                                    .child("Open the line")
                                    .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
                            )
                            .when_some(error, |this, error| {
                                this.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(CORAL))
                                        .child(error),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .h(px(54.))
                    .px_8()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(rgb(HAIRLINE))
                    .text_size(px(11.))
                    .text_color(rgb(MUTED))
                    .child("TeamSpeak 3 / core-linked")
                    .child(div().font_family(MONO_FONT).child("ready when you are")),
            )
    }

    fn render_session(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.snapshot.server.name.clone();
        let address = self.address.clone();
        let online = self.online();
        let status = self.status_text();
        let own_name = if self.snapshot.nickname.is_empty() {
            self.nickname.clone()
        } else {
            self.snapshot.nickname.clone()
        };
        let channel_name = self
            .current_channel()
            .map(|channel| channel.name.clone())
            .unwrap_or_else(|| "no channel".to_string());
        let mic_on = !self.snapshot.input_muted;
        let speaker_on = !self.snapshot.output_muted;

        div()
            .size_full()
            .bg(rgb(INK))
            .text_color(rgb(BONE))
            .font_family(UI_FONT)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(64.))
                    .flex_none()
                    .pl(px(96.))
                    .pr_6()
                    .flex()
                    .items_center()
                    .gap_6()
                    .child(
                        div()
                            .id("session-titlebar")
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_6()
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.start_window_move()
                            })
                            .on_click(|event, window, _| {
                                if event.click_count() == 2 {
                                    window.titlebar_double_click()
                                }
                            })
                            .child(
                                div()
                                    .w(px(250.))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(18.))
                                            .font_weight(FontWeight::BOLD)
                                            .child("LiteSpeak"),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.))
                                            .text_color(rgb(MUTED))
                                            .child(address),
                                    ),
                            )
                            .child(signal_bars(online))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::BOLD)
                                            .child(if server.is_empty() {
                                                "opening the line…".to_string()
                                            } else {
                                                server
                                            }),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.))
                                            .text_color(if online { rgb(SAGE) } else { rgb(MUTED) })
                                            .child(status),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("disconnect")
                            .px_4()
                            .h(px(32.))
                            .flex()
                            .items_center()
                            .border_1()
                            .border_color(rgb(HAIRLINE))
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .cursor_pointer()
                            .hover(|this| this.text_color(rgb(CORAL)).border_color(rgb(CORAL)))
                            .child("Leave")
                            .on_click(cx.listener(|this, _, _, cx| this.disconnect(cx))),
                    ),
            )
            .child(rule())
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(self.render_channels(window, cx))
                    .child(self.render_center(window, cx))
                    .child(self.render_presence(window, cx)),
            )
            .child(self.render_talk_strip(mic_on, speaker_on, &own_name, &channel_name, cx))
    }

    fn render_channels(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tree = self.snapshot.channel_tree.clone();
        let channels = self.snapshot.channels.clone();
        let users = self.snapshot.users.clone();
        let own_channel = self.snapshot.own_channel_id;
        let selected = self.selected_channel;

        let mut rows = Vec::new();
        for node in tree {
            let Some(channel) = channels
                .iter()
                .find(|channel| channel.id == node.id)
                .cloned()
            else {
                continue;
            };
            let count = users
                .iter()
                .filter(|user| user.channel_id == channel.id)
                .count();
            let current = Some(channel.id) == own_channel;
            let focused = Some(channel.id) == selected;
            let name = channel.name.clone();
            let id = channel.id;
            let depth = node.depth.max(0) as f32;
            let locked = channel.has_password;

            rows.push(
                div()
                    .id(("channel", id as u64))
                    .h(px(34.))
                    .flex_none()
                    .pl(px(18. + depth * 14.))
                    .pr_4()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_l_1()
                    .border_color(if current { rgb(BRASS) } else { rgb(PANEL) })
                    .bg(if focused { rgb(PANEL_2) } else { rgb(PANEL) })
                    .text_size(px(13.))
                    .text_color(if current { rgb(BRASS) } else { rgb(BONE) })
                    .cursor_pointer()
                    .hover(|this| this.bg(rgb(PANEL_2)))
                    .when(locked, |this| {
                        this.child(
                            div()
                                .w(px(8.))
                                .text_size(px(9.))
                                .text_color(rgb(MUTED))
                                .child("•"),
                        )
                    })
                    .child(div().flex_1().truncate().child(name))
                    .when(count > 0, |this| {
                        this.child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.))
                                .text_color(rgb(MUTED))
                                .child(count.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.join_channel(id, cx))),
            );
        }

        div()
            .w(px(312.))
            .flex_none()
            .h_full()
            .bg(rgb(PANEL))
            .border_r_1()
            .border_color(rgb(HAIRLINE))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(46.))
                    .px_5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child("Channels")
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.))
                            .child(format!("{}", channels.len())),
                    ),
            )
            .child(
                div()
                    .id("channel-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .children(rows),
            )
    }

    fn render_center(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected_channel().cloned();
        let channel_name = selected
            .as_ref()
            .map(|channel| channel.name.clone())
            .unwrap_or_else(|| "the room".to_string());
        let topic = selected
            .as_ref()
            .map(|channel| channel.topic.clone())
            .unwrap_or_default();
        let lines = self.lines.iter().map(|line| {
            let from = line.from.clone();
            let text = line.text.clone();
            let mine = line.mine;
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .py_2()
                .when(mine, |this| this.items_end())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(10.))
                        .font_family(MONO_FONT)
                        .text_color(if mine { rgb(BRASS) } else { rgb(MUTED) })
                        .child(if mine { "you".to_string() } else { from }),
                )
                .child(
                    div()
                        .max_w(px(620.))
                        .px_3()
                        .py_2()
                        .bg(if mine { rgb(0x2A2519) } else { rgb(PANEL) })
                        .border_l_2()
                        .border_color(if mine { rgb(BRASS) } else { rgb(HAIRLINE) })
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .child(text),
                )
        });
        let draft = self.draft.clone();
        let message_focused = self.focus == Some(FocusField::Message);
        let message_focus = self.message_focus.clone();

        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL_2))
            .child(
                div()
                    .h(px(68.))
                    .px_6()
                    .flex()
                    .items_end()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(HAIRLINE))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(19.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(format!("# {channel_name}")),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.))
                                    .text_color(rgb(MUTED))
                                    .child(if topic.is_empty() {
                                        "this channel has no topic".to_string()
                                    } else {
                                        topic
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.))
                            .text_color(rgb(MUTED))
                            .child(if self.online() { "live" } else { "waiting" }),
                    ),
            )
            .child(
                div()
                    .id("chat-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px_6()
                    .py_4()
                    .when(self.lines.is_empty(), |this| {
                        this.child(
                            div()
                                .mt_8()
                                .text_size(px(13.))
                                .text_color(rgb(MUTED))
                                .child("No messages here yet. The channel is quiet."),
                        )
                    })
                    .children(lines),
            )
            .child(
                div()
                    .h(px(66.))
                    .px_6()
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_t_1()
                    .border_color(rgb(HAIRLINE))
                    .child(
                        div()
                            .id("message-field")
                            .flex_1()
                            .h(px(38.))
                            .px_3()
                            .flex()
                            .items_center()
                            .bg(rgb(PANEL))
                            .border_1()
                            .border_color(if message_focused {
                                rgb(BRASS)
                            } else {
                                rgb(HAIRLINE)
                            })
                            .text_size(px(13.))
                            .text_color(if draft.is_empty() && !message_focused {
                                rgb(MUTED)
                            } else {
                                rgb(BONE)
                            })
                            .track_focus(&message_focus)
                            .cursor_text()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.focus(&this.message_focus);
                                this.focus = Some(FocusField::Message);
                                cx.notify();
                            }))
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                this.on_key(event, FocusField::Message, cx);
                            }))
                            .child(if draft.is_empty() {
                                "Write to the channel".to_string()
                            } else {
                                draft.clone()
                            }),
                    )
                    .child(
                        div()
                            .id("send")
                            .h(px(38.))
                            .px_4()
                            .flex()
                            .items_center()
                            .bg(rgb(BRASS))
                            .text_color(rgb(INK))
                            .text_size(px(12.))
                            .font_weight(FontWeight::BOLD)
                            .cursor_pointer()
                            .child("Send")
                            .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                    ),
            )
    }

    fn render_presence(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let users = self
            .selected_channel()
            .map(|channel| {
                self.snapshot
                    .users
                    .iter()
                    .filter(|user| user.channel_id == channel.id)
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let topic = self
            .selected_channel()
            .map(|channel| channel.topic.clone())
            .unwrap_or_default();
        let rows = users.iter().map(|user| self.user_row(user));

        div()
            .w(px(272.))
            .flex_none()
            .h_full()
            .bg(rgb(PANEL))
            .border_l_1()
            .border_color(rgb(HAIRLINE))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(46.))
                    .px_5()
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child("In the room"),
            )
            .child(
                div()
                    .id("presence-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px_4()
                    .children(rows),
            )
            .child(
                div()
                    .p_5()
                    .border_t_1()
                    .border_color(rgb(HAIRLINE))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_family(MONO_FONT)
                            .text_color(rgb(MUTED))
                            .child("TOPIC"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(rgb(BONE))
                            .child(if topic.is_empty() {
                                "Nothing pinned here.".to_string()
                            } else {
                                topic
                            }),
                    ),
            )
    }

    fn user_row(&self, user: &UserEntry) -> impl IntoElement {
        let name = if user.nickname.is_empty() {
            "unknown".to_string()
        } else {
            user.nickname.clone()
        };
        let muted = user.input_muted || !user.input_hardware_enabled;
        let away = user.away;
        let talking = user.talking;
        let initial = name
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();

        div()
            .h(px(38.))
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .size(px(24.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if talking { rgb(CORAL) } else { rgb(PANEL_2) })
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if talking { rgb(INK) } else { rgb(BRASS) })
                    .child(initial),
            )
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(if away { rgb(MUTED) } else { rgb(BONE) })
                    .child(name),
            )
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(9.))
                    .text_color(if away {
                        rgb(MUTED)
                    } else if muted {
                        rgb(CORAL)
                    } else {
                        rgb(SAGE)
                    })
                    .child(if away {
                        "away"
                    } else if muted {
                        "mic off"
                    } else if talking {
                        "talking"
                    } else {
                        "here"
                    }),
            )
    }

    fn render_talk_strip(
        &mut self,
        mic_on: bool,
        speaker_on: bool,
        own_name: &str,
        channel_name: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .h(px(88.))
            .flex_none()
            .bg(rgb(0x0E171B))
            .border_t_2()
            .border_color(if self.online() {
                rgb(BRASS)
            } else {
                rgb(HAIRLINE)
            })
            .px_6()
            .flex()
            .items_center()
            .gap_4()
            .child(
                div()
                    .id("mic")
                    .w(px(150.))
                    .h(px(52.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .px_4()
                    .border_1()
                    .border_color(if mic_on { rgb(BRASS) } else { rgb(CORAL) })
                    .bg(if mic_on { rgb(0x211E13) } else { rgb(0x241514) })
                    .cursor_pointer()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(if mic_on { rgb(BRASS) } else { rgb(CORAL) })
                            .child(if mic_on { "Mic live" } else { "Mic muted" }),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .text_color(rgb(MUTED))
                            .child("click to toggle"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_mic(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::BOLD)
                            .child(own_name.to_string()),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.))
                            .text_color(rgb(MUTED))
                            .child(format!("in # {channel_name}")),
                    ),
            )
            .child(level_meter(mic_on && self.snapshot.own_talking))
            .child(
                div()
                    .id("speaker")
                    .w(px(120.))
                    .h(px(52.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(if speaker_on {
                        rgb(HAIRLINE)
                    } else {
                        rgb(CORAL)
                    })
                    .text_size(px(12.))
                    .text_color(if speaker_on { rgb(BONE) } else { rgb(CORAL) })
                    .cursor_pointer()
                    .child(if speaker_on {
                        "Speaker on"
                    } else {
                        "Speaker off"
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_speaker(cx))),
            )
    }
}

// ── small pieces ───────────────────────────────────────────────────────────

fn rule() -> gpui::Div {
    div().h(px(1.)).w_full().bg(rgb(HAIRLINE))
}

fn signal_bars(online: bool) -> impl IntoElement {
    let color = if online { rgb(SAGE) } else { rgb(MUTED) };
    div()
        .flex()
        .items_end()
        .gap_1()
        .h(px(24.))
        .children([8., 14., 20., 11.].into_iter().map(|height| {
            div()
                .w(px(3.))
                .h(px(height))
                .bg(color)
                .opacity(if online { 1.0 } else { 0.55 })
        }))
}

fn level_meter(active: bool) -> impl IntoElement {
    div()
        .w(px(88.))
        .h(px(30.))
        .flex()
        .items_center()
        .gap_1()
        .children([0.35, 0.65, 1.0, 0.7, 0.45].into_iter().map(move |scale| {
            div()
                .w(px(3.))
                .h(px(22. * scale))
                .bg(if active { rgb(CORAL) } else { rgb(HAIRLINE) })
        }))
}

#[allow(clippy::too_many_arguments)]
fn field(
    id: &'static str,
    label: &'static str,
    value: &str,
    placeholder: &'static str,
    focused: bool,
    focus: FocusHandle,
    field: FocusField,
    cx: &mut Context<Desktop>,
) -> impl IntoElement {
    let focus_for_click = focus.clone();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_size(px(10.))
                .font_family(MONO_FONT)
                .text_color(rgb(MUTED))
                .child(label),
        )
        .child(
            div()
                .id(id)
                .h(px(40.))
                .px_2()
                .flex()
                .items_center()
                .border_b_1()
                .border_color(if focused { rgb(BRASS) } else { rgb(HAIRLINE) })
                .text_size(px(14.))
                .text_color(if value.is_empty() && !focused {
                    rgb(MUTED)
                } else {
                    rgb(BONE)
                })
                .track_focus(&focus)
                .cursor_text()
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&focus_for_click);
                    this.focus = Some(field);
                    cx.notify();
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    this.on_key(event, field, cx);
                }))
                .child(if value.is_empty() && !focused {
                    placeholder.to_string()
                } else if focused {
                    format!("{value}|")
                } else {
                    value.to_string()
                }),
        )
}

// ── event helpers ──────────────────────────────────────────────────────────

fn event_str(event: &QueuedEvent, key: &str) -> String {
    event
        .data
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Value::Str(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn event_bool(event: &QueuedEvent, key: &str) -> bool {
    event
        .data
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| match value {
            Value::Bool(flag) => Some(*flag),
            _ => None,
        })
        .unwrap_or(false)
}

fn main() {
    Application::new().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, gpui::size(px(1200.), px(760.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("LiteSpeak".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(gpui::point(px(18.), px(20.))),
                }),
                ..Default::default()
            },
            |_, cx| cx.new(Desktop::new),
        )
        .unwrap();
        cx.activate(true);
    });
}
