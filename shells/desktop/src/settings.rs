//! Settings page shown in the right column.
//!
//! A centred column of grouped rows, in the style of a system settings pane:
//! the group's title sits outside the container, the container holds its rows
//! and puts a hairline between them, and a field is a label beside an input
//! that has no box of its own.

#[cfg(target_os = "macos")]
use gpui::MouseDownEvent;
#[cfg(not(target_os = "macos"))]
use gpui::{Anchor, WeakEntity};
use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, PathBuilder, canvas, div, point, prelude::*,
    px, relative, rgb,
};
use gpui_kit::assets::IconName;
#[cfg(not(target_os = "macos"))]
use gpui_kit::base::Popover;
use gpui_kit::base::slider::{
    Slider, SliderEvent, SliderIndicator, SliderState, SliderThumb, SliderTrack, SliderValue,
};
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable;
#[cfg(not(target_os = "macos"))]
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
#[cfg(not(target_os = "macos"))]
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
#[cfg(target_os = "macos")]
use gpui_kit::component::native_menu::NativeMenu;
use litespeak_client::Voice;

use crate::app::Desktop;
use crate::i18n::{self, Language};
use crate::shortcuts::{self, Bindings, Command};
use crate::theme::*;
use crate::voice::NotificationLanguage;

/// The header's height.
const HEADER_H: f32 = 52.;
/// The width the content column is held to.
const CONTENT_MAX: f32 = 520.;
/// One row of a group.
const ROW_H: f32 = 40.;
/// The width a row's label is given, so the inputs start on one line.
const LABEL_W: f32 = 80.;
/// A group container's corner.
const GROUP_RADIUS: f32 = 10.;

impl Desktop {
    pub(crate) fn render_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        div()
            // The panel group owns the column's width; this fills it.
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .debug_selector(|| "right-column".to_string())
            .child(self.render_header(language))
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .justify_center()
                            .px(px(20.))
                            .pt(px(24.))
                            .pb(px(32.))
                            .child(
                                div()
                                    .w_full()
                                    .max_w(px(CONTENT_MAX))
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(28.))
                                    .when(self.account.is_some(), |column| {
                                        column.child(self.render_account_group(language, cx))
                                    })
                                    .child(self.render_interface_group(language, cx))
                                    .child(self.render_audio_devices_group(cx))
                                    .child(self.render_microphone_group(cx))
                                    .child(self.render_notification_group(language, cx))
                                    .child(self.render_shortcut_group(cx)),
                            ),
                    ),
            )
    }

    /// The fixed header: the page's name and the way out.
    fn render_header(&self, language: Language) -> Div {
        div()
            .h(px(HEADER_H))
            .px(px(20.))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight(600.))
                    .text_color(rgb(TEXT))
                    .child(i18n::settings_title(language)),
            )
    }

    fn render_interface_group(&self, language: Language, cx: &mut Context<Self>) -> Div {
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(group_header(
                shortcuts::local(language, "界面", "Interface"),
                None,
            ))
            .child(group_card(vec![form_row(
                i18n::language_label(language),
                self.render_language_trigger(language, cx),
            )]))
    }

    fn render_notification_group(&self, language: Language, cx: &mut Context<Self>) -> Div {
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(group_header(
                shortcuts::local(language, "声音通知", "Sound notifications"),
                None,
            ))
            .child(group_card(vec![form_row_with_label_width(
                shortcuts::local(language, "语音通知语言", "Spoken notification language"),
                self.render_notification_language(cx),
                match language {
                    Language::ZhHans => LABEL_W + 8.,
                    Language::En => 144.,
                },
            )]))
    }

    fn render_notification_language(&self, cx: &mut Context<Self>) -> AnyElement {
        let follow = shortcuts::local(self.language, "跟随界面", "Follow interface");
        let choices = [
            (NotificationLanguage::FollowInterface, follow),
            (NotificationLanguage::ZhHans, "简体中文"),
            (NotificationLanguage::En, "English"),
        ];
        let selected = self.voice_preferences.notification_language;
        let current = match selected {
            NotificationLanguage::FollowInterface => follow,
            NotificationLanguage::ZhHans => "简体中文",
            NotificationLanguage::En => "English",
        };
        let id = "notification-language";

        #[cfg(target_os = "macos")]
        {
            let trigger = dropdown_trigger(id, current).on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    let menu = choices
                        .iter()
                        .fold(NativeMenu::new(), |menu, &(value, label)| {
                            menu.menu_with_check(
                                label,
                                value == selected,
                                Box::new(SelectNotificationLanguage(value)),
                            )
                        });
                    menu.show(event.position, window, cx);
                },
            );
            let _ = cx;
            div()
                .w_full()
                .flex()
                .justify_end()
                .child(trigger)
                .into_any_element()
        }

        #[cfg(not(target_os = "macos"))]
        {
            let desktop = cx.entity().downgrade();
            Button::new(id)
                .ghost()
                .small()
                .label(current)
                .dropdown_menu(move |menu, _, _| {
                    choices.iter().fold(menu, |menu, &(value, label)| {
                        let desktop = desktop.clone();
                        menu.item(
                            PopupMenuItem::new(label)
                                .checked(value == selected)
                                .on_click(move |_, _, cx| {
                                    if let Some(desktop) = desktop.upgrade() {
                                        desktop.update(cx, |this, cx| {
                                            this.select_notification_language(
                                                &SelectNotificationLanguage(value),
                                                cx,
                                            );
                                        });
                                    }
                                }),
                        )
                    })
                })
                .into_any_element()
        }
    }

    fn render_audio_devices_group(&self, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let label = |zh, en| match language {
            Language::ZhHans => zh,
            Language::En => en,
        };
        let default = label("系统默认", "System default");
        let unavailable = label(
            "不可用，使用系统默认设备",
            "Unavailable, using system default",
        );
        let input_button = device_button(
            true,
            self.voice_preferences.input_device.as_ref(),
            self.voice_input_fallback,
            default,
            unavailable,
            cx,
        );
        let output_button = device_button(
            false,
            self.voice_preferences.output_device.as_ref(),
            self.voice_output_fallback,
            default,
            unavailable,
            cx,
        );
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(group_header(label("音频设备", "Audio devices"), None))
            .child(group_card(vec![
                form_row(label("输入设备", "Input"), input_button),
                form_row(label("输出设备", "Output"), output_button),
            ]))
    }

    fn render_microphone_group(&mut self, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let label = |zh, en| shortcuts::local(language, zh, en);
        let test_buttons = self.render_microphone_test(cx);
        let gate = self.render_processing_checkbox(
            "voice-volume-gate",
            label("音量门限", "Volume gate"),
            self.voice_preferences.volume_gate,
            |preferences| &mut preferences.volume_gate,
            cx,
        );
        let denoise = self.render_processing_checkbox(
            "voice-noise-suppression",
            label("降噪", "Denoise"),
            self.voice_preferences.noise_suppression,
            |preferences| &mut preferences.noise_suppression,
            cx,
        );
        let gate = div()
            .flex()
            .flex_col()
            .child(gate)
            .child(self.render_gate_threshold(cx));
        let music_bypass = self.render_processing_checkbox(
            "voice-music-bypass",
            label(
                "Opus Music 频道跳过门限和降噪",
                "Skip volume gating and noise suppression in Opus Music channels",
            ),
            self.voice_preferences.skip_opus_music_processing,
            |preferences| &mut preferences.skip_opus_music_processing,
            cx,
        );
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(group_header(
                label("麦克风处理与测试", "Microphone processing and test"),
                None,
            ))
            .child(group_card(vec![
                gate,
                denoise,
                music_bypass,
                form_row(label("麦克风测试", "Mic test"), test_buttons),
            ]))
            .children(
                self.voice_error
                    .as_deref()
                    .or_else(|| self.microphone_test.monitor_error())
                    .map(|error| {
                        div()
                            .mt(px(4.))
                            .text_size(px(12.))
                            .text_color(rgb(DANGER))
                            .child(error.to_owned())
                    }),
            )
    }

    fn render_microphone_test(&self, cx: &mut Context<Self>) -> AnyElement {
        let recording = self.microphone_test.is_recording();
        let playing = self.microphone_test.is_playing();
        let can_play = self.microphone_test.has_recording() && !recording;
        let language = self.language;
        let label = |zh, en| match language {
            Language::ZhHans => zh,
            Language::En => en,
        };
        let action = |id: &'static str, text: &'static str, enabled: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .text_size(px(13.))
                .text_color(rgb(TEXT))
                .when(enabled, |button| button.cursor_pointer())
                .when(!enabled, |button| button.opacity(0.45))
                .child(text)
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(
                action(
                    "voice-mic-test",
                    if recording {
                        label("停止录音", "Stop recording")
                    } else {
                        label("录音（最多 10 秒）", "Record (up to 10s)")
                    },
                    !playing,
                )
                .when(!playing, |button| {
                    button.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.microphone_test.is_recording() {
                                this.microphone_test.stop_recording();
                                this.voice_error = None;
                            } else {
                                if let Some(audio) = &this.audio {
                                    audio.set_microphone_open(false);
                                }
                                let device = this
                                    .voice_preferences
                                    .input_device
                                    .as_deref()
                                    .filter(|_| !this.voice_input_fallback);
                                this.voice_error =
                                    this.microphone_test.start_recording(device).err();
                            }
                            this.apply_audio_state();
                            cx.notify();
                        }),
                    )
                }),
            )
            .child(
                action(
                    "voice-mic-playback",
                    if playing {
                        label("停止回放", "Stop playback")
                    } else {
                        label("回放录音", "Play recording")
                    },
                    can_play,
                )
                .when(can_play, |button| {
                    button.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.microphone_test.is_playing() {
                                this.microphone_test.stop_playback();
                                this.voice_error = None;
                            } else {
                                if let Some(audio) = &this.audio {
                                    audio.set_microphone_open(false);
                                }
                                let bypass = this.skip_current_channel_processing();
                                let preferences = &this.voice_preferences;
                                this.voice_error = this
                                    .microphone_test
                                    .start_playback(
                                        preferences
                                            .output_device
                                            .clone()
                                            .filter(|_| !this.voice_output_fallback),
                                        if bypass { None } else { preferences.gate() },
                                        preferences.noise_suppression && !bypass,
                                    )
                                    .err();
                            }
                            this.apply_audio_state();
                            cx.notify();
                        }),
                    )
                }),
            )
            .into_any_element()
    }

    fn render_processing_checkbox(
        &self,
        id: &'static str,
        label: &'static str,
        enabled: bool,
        preference: fn(&mut crate::voice::Preferences) -> &mut bool,
        cx: &mut Context<Self>,
    ) -> Div {
        checkbox_row(
            id,
            label,
            enabled,
            cx.listener(move |this, checked: &bool, _, cx| {
                *preference(&mut this.voice_preferences) = *checked;
                this.apply_audio_state();
                this.voice_preferences.save();
                cx.notify();
            }),
        )
    }

    fn render_gate_threshold(&mut self, cx: &mut Context<Self>) -> Div {
        let enabled = self.voice_preferences.volume_gate;
        let threshold = self.voice_preferences.gate_threshold();
        let level = self.microphone_test.input_level_db().or_else(|| {
            self.audio
                .as_ref()
                .and_then(crate::audio::Audio::input_level_db)
        });
        let label = |zh, en| shortcuts::local(self.language, zh, en);
        let (slider, focus) = self.volume_gate_slider.get_or_insert_with(|| {
            let slider = cx.new(|_| {
                SliderState::new()
                    .min(Voice::MIN_VOLUME_GATE_DB as f32)
                    .max(Voice::MAX_VOLUME_GATE_DB as f32)
                    .step(1.)
                    .default_value(threshold as f32)
            });
            cx.subscribe(&slider, |this, _, event, cx| match event {
                SliderEvent::Change(SliderValue::Single(value)) => {
                    this.voice_preferences.volume_gate_db = value.round() as i32;
                    this.apply_audio_state();
                    cx.notify();
                }
                SliderEvent::Release(_) => this.voice_preferences.save(),
                _ => {}
            })
            .detach();
            (slider, cx.focus_handle())
        });
        let position = slider.read(cx).percentage().end;
        let level_fill = level.map(|db| {
            let min = Voice::MIN_VOLUME_GATE_DB as f32;
            let max = Voice::MAX_VOLUME_GATE_DB as f32;
            let width = ((db - min) / (max - min)).clamp(0., 1.);
            let color = if enabled && db >= threshold as f32 {
                SUCCESS
            } else {
                STATUS_TALKING
            };
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(relative(width))
                .rounded_full()
                .bg(rgb(color))
        });
        let pointer_color = rgb(if enabled { STATUS_TALKING } else { MUTED });
        div()
            .w_full()
            .px(px(12.))
            .pb(px(8.))
            .flex()
            .flex_col()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("{threshold} dBFS")),
            )
            .child(
                Slider::new(slider)
                    .w_full()
                    .disabled(!enabled)
                    .accessibility_label(label("音量门限", "Volume gate threshold"))
                    .track_focus(&focus.clone().tab_stop(enabled))
                    .child(
                        SliderTrack::new(slider)
                            .disabled(!enabled)
                            .w_full()
                            .h(px(30.))
                            .px(px(8.))
                            .pb(px(4.))
                            .flex()
                            .items_end()
                            .when(enabled, |track| track.cursor_pointer())
                            .child(
                                SliderIndicator::new(slider)
                                    .debug_selector(|| "voice-gate-threshold".to_string())
                                    .relative()
                                    .w_full()
                                    .h(px(8.))
                                    .rounded_full()
                                    .bg(rgb(HAIRLINE))
                                    .child(
                                        div()
                                            .absolute()
                                            .left_0()
                                            .top_0()
                                            .h_full()
                                            .w(relative(position))
                                            .rounded_full()
                                            .bg(pointer_color.opacity(0.4)),
                                    )
                                    .children(level_fill)
                                    .child(
                                        SliderThumb::new(slider)
                                            .disabled(!enabled)
                                            .absolute()
                                            .top(px(-14.))
                                            .left(relative(position))
                                            .ml(px(-8.))
                                            .w(px(16.))
                                            .h(px(22.))
                                            .when(enabled, |thumb| thumb.cursor_pointer())
                                            .child(
                                                canvas(
                                                    |_, _, _| {},
                                                    move |bounds, (), window, _| {
                                                        let mut path = PathBuilder::fill();
                                                        path.move_to(bounds.origin);
                                                        path.line_to(point(
                                                            bounds.right(),
                                                            bounds.top(),
                                                        ));
                                                        path.line_to(point(
                                                            bounds.center().x,
                                                            bounds.bottom(),
                                                        ));
                                                        path.close();
                                                        if let Ok(pointer) = path.build() {
                                                            window
                                                                .paint_path(pointer, pointer_color);
                                                        }
                                                    },
                                                )
                                                .w_full()
                                                .h(px(14.)),
                                            ),
                                    ),
                            ),
                    ),
            )
    }

    #[cfg(target_os = "macos")]
    fn background_talk_hint(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.voice_preferences.push_to_talk || self.background_talk_available() {
            return None;
        }
        let label = |zh, en| shortcuts::local(self.language, zh, en);
        let hint = div().mt_2().text_xs().text_color(rgb(MUTED));
        if !self.can_use_background_talk() {
            return Some(hint.child(label(
                "后台按键说话需要 F1–F20 快捷键。",
                "Background push to talk requires an F1–F20 shortcut.",
            )));
        }
        Some(hint.child(label(
            "请在 macOS「系统设置 → 隐私与安全性 → 输入监控」中允许 LiteSpeak。授权后如未生效，请重启应用。",
            "Allow LiteSpeak in macOS System Settings → Privacy & Security → Input Monitoring. Restart the app if needed.",
        )).child(
            div().id("request-input-monitoring").mt_1().cursor_pointer().text_color(rgb(TEXT))
                .child(label("请求输入监控权限", "Request Input Monitoring access"))
                .on_click(cx.listener(|this, _, _, cx| this.request_background_input_access(cx))),
        ))
    }

    #[cfg(not(target_os = "macos"))]
    fn background_talk_hint(&self, _: &mut Context<Self>) -> Option<Div> {
        None
    }

    fn render_push_to_talk_row(&self, cx: &mut Context<Self>) -> Div {
        checkbox_row(
            "voice-ptt",
            shortcuts::local(self.language, "启用按键说话", "Enable push to talk"),
            self.voice_preferences.push_to_talk,
            cx.listener(|this, checked: &bool, _, cx| {
                this.voice_preferences.push_to_talk = *checked;
                this.disarm_background_talk();
                this.push_to_talk_active = false;
                this.apply_audio_state();
                this.voice_preferences.save();
                cx.notify();
            }),
        )
    }

    fn render_shortcut_group(&self, cx: &mut Context<Self>) -> Div {
        let label = |zh, en| shortcuts::local(self.language, zh, en);
        let rows = Command::ALL
            .into_iter()
            .enumerate()
            .map(|(index, command)| {
                let recording = self.shortcut_editor.recording == Some(command);
                let value = if recording {
                    label("请按快捷键…", "Press shortcut…").to_owned()
                } else {
                    self.voice_preferences.shortcuts.get(command).map_or_else(
                        || label("未设置", "Unassigned").to_owned(),
                        |key| key.display(cx),
                    )
                };
                div()
                    .h(px(ROW_H))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(rgb(MUTED))
                            .child(command.label(self.language)),
                    )
                    .child(
                        div()
                            .id(("record-shortcut", index))
                            .px_2()
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(rgb(TEXT))
                            .hover(|this| this.bg(rgb(HOVER)))
                            .child(value)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.focus_handle.focus(window, cx);
                                this.disarm_background_talk();
                                this.stop_shortcut_talk(cx);
                                this.shortcut_editor.recording = Some(command);
                                this.shortcut_editor.error = None;
                                cx.notify();
                            })),
                    )
            })
            .collect();
        let reset = div()
            .id("restore-shortcuts")
            .cursor_pointer()
            .text_color(rgb(MUTED))
            .hover(|this| this.text_color(rgb(TEXT)))
            .child(label("重置快捷键", "Reset shortcuts"))
            .on_click(cx.listener(|this, _, _, cx| this.save_shortcuts(Bindings::default(), cx)))
            .into_any_element();
        let hint = if self.shortcut_editor.recording.is_some() {
            label(
                "Esc 取消，退格键清除绑定。",
                "Esc cancels. Backspace clears the shortcut.",
            )
        } else {
            label(
                "静音快捷键在 LiteSpeak 主窗口激活时生效。",
                "Mute shortcuts work when the LiteSpeak main window is active.",
            )
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(group_header(
                label("按键说话与快捷键", "Push to talk and shortcuts"),
                Some(reset),
            ))
            .child(group_card(vec![self.render_push_to_talk_row(cx)]))
            .children(self.background_talk_hint(cx))
            .when(self.voice_preferences.push_to_talk, |this| {
                let hint = if let Some(binding) =
                    self.voice_preferences.shortcuts.get(Command::Talk)
                {
                    let key = binding.display(cx);
                    match self.language {
                        Language::ZhHans if self.background_talk_available() => {
                            format!("切换到其他应用后，仍可按住 {key} 说话。")
                        }
                        Language::En if self.background_talk_available() => {
                            format!("Hold {key} to talk while using other apps.")
                        }
                        Language::ZhHans => format!("窗口激活时，按住 {key} 说话。"),
                        Language::En => format!("Hold {key} to talk while this window is active."),
                    }
                } else {
                    label(
                        "请在下方绑定按键说话快捷键。",
                        "Assign a push-to-talk shortcut below.",
                    )
                    .to_owned()
                };
                this.child(div().mt_2().text_xs().text_color(rgb(MUTED)).child(hint))
            })
            .child(div().mt_2().child(group_card(rows)))
            .child(div().mt_2().text_xs().text_color(rgb(MUTED)).child(hint))
            .children(
                self.shortcut_editor
                    .error
                    .clone()
                    .map(|error| div().mt_1().text_xs().text_color(rgb(DANGER)).child(error)),
            )
    }

    /// The row's value: the current language and its menu.
    ///
    /// The menu is the popover element, so it is positioned against the
    /// trigger it belongs to rather than against a hand-computed window
    /// coordinate: it hangs below the trigger's right edge, follows it while
    /// the page scrolls or the column narrows, and closes on a press outside.
    fn render_language_trigger(&self, language: Language, cx: &mut Context<Self>) -> AnyElement {
        let current = match language {
            Language::ZhHans => "简体中文",
            Language::En => "English",
        };
        let trigger = dropdown_trigger("language-combo", current)
            .debug_selector(|| "language-combo".to_string());

        // macOS shows the platform's own menu: a check beside the current
        // language, the system's material, and the system's dismissal. Nothing
        // in the shell has to track whether it is open.
        #[cfg(target_os = "macos")]
        {
            let _open = self.language_dropdown_open;
            div()
                .w_full()
                .flex()
                .justify_end()
                .child(trigger.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        let current = this.language;
                        NativeMenu::new()
                            .menu_with_check(
                                "简体中文",
                                current == Language::ZhHans,
                                Box::new(crate::SetLanguageZh),
                            )
                            .menu_with_check(
                                "English",
                                current == Language::En,
                                Box::new(crate::SetLanguageEn),
                            )
                            .show(event.position, window, cx);
                    }),
                ))
                .into_any_element()
        }

        // Elsewhere the shell draws the menu itself: the platform has no menu
        // it can borrow, and a GPUI popover reports its dismissal.
        #[cfg(not(target_os = "macos"))]
        {
            let desktop = cx.entity().downgrade();
            let open_change = {
                let desktop = desktop.clone();
                move |open: &bool, _window: &mut gpui::Window, cx: &mut gpui::App| {
                    if let Some(desktop) = desktop.upgrade() {
                        desktop.update(cx, |this, cx| {
                            this.language_dropdown_open = *open;
                            cx.notify();
                        });
                    }
                }
            };
            let trigger = trigger.into_any_element();
            div()
                .w_full()
                .flex()
                .justify_end()
                .child(
                    Popover::new("language-menu")
                        .anchor(Anchor::TopRight)
                        .offset(px(4.))
                        .open(self.language_dropdown_open)
                        .on_open_change(open_change)
                        .trigger_with(move |_, _, _| trigger)
                        .content(move |_, _, _| {
                            div()
                                .min_w(px(160.))
                                .bg(rgb(INPUT))
                                .border_1()
                                .border_color(rgb(HAIRLINE))
                                .rounded(px(6.))
                                .shadow_lg()
                                .child(language_option(
                                    "简体中文",
                                    Language::ZhHans,
                                    language,
                                    &desktop,
                                ))
                                .child(language_option("English", Language::En, language, &desktop))
                        }),
                )
                .into_any_element()
        }
    }

    fn render_account_group(&self, language: Language, cx: &mut Context<Self>) -> Div {
        let Some(account) = &self.account else {
            return div();
        };
        let report = account.report();
        let signed_in = report.logged_in;
        let name = if report.username.is_empty() {
            report.email.clone()
        } else {
            report.username.clone()
        };
        let error = if !account.local_error().is_empty() {
            account.local_error().to_string()
        } else {
            report.last_error.clone()
        };
        // The service asks for the second factor with its own code after a
        // password-only login. Until it does, the form is the two credentials.
        let needs_second_factor = !signed_in
            && matches!(
                report.last_error_code.as_str(),
                "ERROR_AUTH_REQUIRES_OTP" | "ERROR_2FA_OTP_INVALID"
            );

        let status = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                div()
                    .w(px(6.))
                    .h(px(6.))
                    .rounded_full()
                    .bg(rgb(if signed_in { SUCCESS } else { MUTED })),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(if signed_in {
                        i18n::account_signed_in_badge(language)
                    } else {
                        i18n::account_signed_out(language)
                    }),
            )
            .into_any_element();

        let rows: Vec<Div> = if signed_in {
            vec![
                div()
                    .h(px(56.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(crate::avatar::avatar(account.avatar_picture(), 32.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(13.))
                            .text_color(rgb(MUTED))
                            .child(name),
                    )
                    .child(
                        div()
                            .id("account-sign-out")
                            .debug_selector(|| "account-sign-out".to_string())
                            .h(px(28.))
                            .px(px(8.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(rgb(TEXT))
                            .hover(|this| this.bg(rgb(HOVER)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(account) = &mut this.account {
                                        account.logout();
                                    }
                                    this.account_use_recovery_key = false;
                                    cx.notify();
                                }),
                            )
                            .child(i18n::account_sign_out(language)),
                    ),
            ]
        } else {
            let mut rows = vec![
                form_row(
                    i18n::account_email(language),
                    Input::new(&self.account_email)
                        .appearance(false)
                        .focus_bordered(false)
                        .into_any_element(),
                ),
                form_row(
                    i18n::account_password(language),
                    self.render_password_field(cx),
                ),
            ];
            if needs_second_factor {
                let recovery = self.account_use_recovery_key;
                rows.push(form_row(
                    if recovery {
                        i18n::account_recovery(language)
                    } else {
                        i18n::account_otp(language)
                    },
                    self.render_second_factor_field(language, cx),
                ));
            }
            rows
        };

        // The account's last answer sits beside the button, not above it: the
        // two share one row, so an answer never moves the action. The "send a
        // code" answer is left out: the row that appeared says it.
        let caption = if needs_second_factor && report.last_error_code == "ERROR_AUTH_REQUIRES_OTP"
        {
            String::new()
        } else {
            error
        };
        let colour = if caption.is_empty() { MUTED } else { DANGER };

        // A second-factor answer that is still empty cannot be submitted.
        let second_factor_value = if self.account_use_recovery_key {
            self.account_recovery.read(cx).value().to_string()
        } else {
            self.account_otp.read(cx).value().to_string()
        };
        let can_submit = !needs_second_factor || !second_factor_value.trim().is_empty();
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .when(!signed_in, |title| {
                title.child(
                    div()
                        .debug_selector(|| "account-avatar-placeholder".to_string())
                        .child(crate::avatar::avatar(None, 32.)),
                )
            })
            .child(i18n::account_group_title(language));

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(group_header(title, Some(status)).items_center())
            .child(group_card(rows))
            // The answer and the action share one row: an error never moves
            // the button, and no empty line is reserved above it.
            .when(!signed_in, |this| {
                this.child(
                    div()
                        .mt(px(12.))
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(colour))
                                .child(caption),
                        )
                        .child(
                            div()
                                .id("account-sign-in")
                                .flex_none()
                                .debug_selector(|| "account-sign-in".to_string())
                                .h(px(30.))
                                .px(px(22.))
                                .rounded(px(7.))
                                .bg(rgb(SELECTED))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(13.))
                                .font_weight(FontWeight(600.))
                                .text_color(rgb(TEXT))
                                .opacity(if can_submit { 1. } else { 0.55 })
                                .hover(|this| this.opacity(0.9))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        let language = this.language;
                                        let email = this.account_email.read(cx).value().to_string();
                                        let password =
                                            this.account_password.read(cx).value().to_string();
                                        let otp = if needs_second_factor
                                            && !this.account_use_recovery_key
                                        {
                                            this.account_otp.read(cx).value().to_string()
                                        } else {
                                            String::new()
                                        };
                                        let recovery_key = if needs_second_factor
                                            && this.account_use_recovery_key
                                        {
                                            this.account_recovery.read(cx).value().to_string()
                                        } else {
                                            String::new()
                                        };
                                        if needs_second_factor
                                            && otp.trim().is_empty()
                                            && recovery_key.trim().is_empty()
                                        {
                                            return;
                                        }
                                        if !needs_second_factor {
                                            this.account_use_recovery_key = false;
                                        }
                                        if let Some(account) = &mut this.account {
                                            account.login(
                                                &email,
                                                &password,
                                                &otp,
                                                &recovery_key,
                                                language,
                                            );
                                        }
                                        cx.notify();
                                    }),
                                )
                                .child(i18n::account_sign_in(language)),
                        ),
                )
            })
    }

    /// The password input and its reveal button.
    fn render_password_field(&self, cx: &mut Context<Self>) -> AnyElement {
        let masked = self.account_password_masked;
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                div().flex_1().min_w(px(0.)).child(
                    Input::new(&self.account_password)
                        .appearance(false)
                        .focus_bordered(false),
                ),
            )
            .child(
                div()
                    .id("account-eye")
                    .w(px(28.))
                    .h(px(28.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|this| this.bg(rgb(HOVER)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            let next = !this.account_password_masked;
                            this.account_password_masked = next;
                            this.account_password
                                .update(cx, |state, cx| state.set_masked(next, window, cx));
                            cx.notify();
                        }),
                    )
                    .child(
                        Icon::new(if masked {
                            IconName::Eye
                        } else {
                            IconName::EyeOff
                        })
                        .with_size(px(16.))
                        .text_color(rgb(if masked {
                            MUTED
                        } else {
                            TEXT
                        })),
                    ),
            )
            .into_any_element()
    }

    /// The second-factor answer: the current code, or a recovery key.
    fn render_second_factor_field(&self, language: Language, cx: &mut Context<Self>) -> AnyElement {
        let recovery = self.account_use_recovery_key;
        let input: AnyElement = if recovery {
            Input::new(&self.account_recovery)
                .appearance(false)
                .focus_bordered(false)
                .into_any_element()
        } else {
            Input::new(&self.account_otp)
                .appearance(false)
                .focus_bordered(false)
                .into_any_element()
        };
        div()
            .id("account-second-factor")
            .debug_selector(|| "account-second-factor".to_string())
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(div().flex_1().min_w(px(0.)).child(input))
            .child(
                div()
                    .id("account-second-factor-toggle")
                    .h(px(28.))
                    .px(px(6.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .hover(|this| this.bg(rgb(HOVER)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.account_use_recovery_key = !this.account_use_recovery_key;
                            cx.notify();
                        }),
                    )
                    .child(if recovery {
                        i18n::account_use_code(language)
                    } else {
                        i18n::account_use_recovery(language)
                    }),
            )
            .into_any_element()
    }
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = desktop, no_json)]
pub(crate) struct SelectAudioDevice {
    pub(crate) input: bool,
    pub(crate) device: Option<String>,
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = desktop, no_json)]
pub(crate) struct SelectNotificationLanguage(NotificationLanguage);

impl Desktop {
    pub(crate) fn select_notification_language(
        &mut self,
        action: &SelectNotificationLanguage,
        cx: &mut Context<Self>,
    ) {
        self.voice_preferences.notification_language = action.0;
        self.voice_preferences.save();
        cx.notify();
    }

    pub(crate) fn select_audio_device(
        &mut self,
        action: &SelectAudioDevice,
        cx: &mut Context<Self>,
    ) {
        if action.input {
            self.voice_preferences.input_device = action.device.clone();
            self.voice_input_fallback = false;
        } else {
            self.voice_preferences.output_device = action.device.clone();
            self.voice_output_fallback = false;
        }
        self.push_to_talk_active = false;
        self.microphone_test.stop();
        self.voice_preferences.save();
        self.start_audio();
        cx.notify();
    }
}

fn device_button(
    input: bool,
    selected: Option<&String>,
    fallback: bool,
    default_name: &'static str,
    unavailable: &'static str,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let devices = crate::voice::device_choices(input);
    let selected = selected.cloned();
    let name = match selected.as_ref() {
        Some(id) if !fallback => devices
            .iter()
            .find(|(key, _)| key == id)
            .map_or_else(|| unavailable.to_owned(), |(_, name)| name.clone()),
        Some(_) => unavailable.to_owned(),
        None => default_name.to_owned(),
    };
    let choices = std::iter::once((None, default_name.to_owned()))
        .chain(devices.into_iter().map(|(id, name)| (Some(id), name)))
        .collect::<Vec<_>>();
    let id = if input {
        "voice-input-device"
    } else {
        "voice-output-device"
    };

    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        let trigger = dropdown_trigger(id, name).on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, window, cx| {
                let menu = choices
                    .iter()
                    .fold(NativeMenu::new(), |menu, (device, name)| {
                        menu.menu_with_check(
                            name.clone(),
                            device == &selected && !fallback,
                            Box::new(SelectAudioDevice {
                                input,
                                device: device.clone(),
                            }),
                        )
                    });
                menu.show(event.position, window, cx);
            },
        );
        div()
            .w_full()
            .flex()
            .justify_end()
            .child(trigger)
            .into_any_element()
    }

    #[cfg(not(target_os = "macos"))]
    {
        let desktop = cx.entity().downgrade();
        Button::new(id)
            .ghost()
            .small()
            .label(name)
            .dropdown_menu(move |menu, _, _| {
                choices.iter().fold(
                    menu.scrollable(true).max_h(px(220.)),
                    |menu, (device, name)| {
                        let desktop = desktop.clone();
                        let action = SelectAudioDevice {
                            input,
                            device: device.clone(),
                        };
                        menu.item(
                            PopupMenuItem::new(name.clone())
                                .checked(device == &selected && !fallback)
                                .on_click(move |_, _, cx| {
                                    if let Some(entity) = desktop.upgrade() {
                                        entity.update(cx, |this, cx| {
                                            this.select_audio_device(&action, cx)
                                        });
                                    }
                                }),
                        )
                    },
                )
            })
            .into_any_element()
    }
}

fn dropdown_trigger(id: &'static str, label: impl Into<gpui::SharedString>) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .min_w(px(0.))
        .h(px(28.))
        .px(px(4.))
        .flex()
        .items_center()
        .gap(px(4.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|this| this.bg(rgb(HOVER)))
        .child(
            div()
                .min_w(px(0.))
                .truncate()
                .text_size(px(13.))
                .text_color(rgb(TEXT))
                .child(label.into()),
        )
        .child(
            div().flex_none().flex().items_center().child(
                Icon::new(IconName::ChevronsUpDown)
                    .with_size(px(14.))
                    .text_color(rgb(MUTED)),
            ),
        )
}

/// A group's title, outside its container, with what sits on its right.
fn group_header(title: impl IntoElement, right: Option<AnyElement>) -> Div {
    div()
        .mb(px(6.))
        .px(px(12.))
        .flex()
        .items_baseline()
        .justify_between()
        .child(div().text_size(px(12.)).text_color(rgb(MUTED)).child(title))
        .children(right)
}

/// A group's rows: one rounded surface each, with a small gap between them.
fn group_card(rows: Vec<Div>) -> Div {
    let mut group = div().w_full().flex().flex_col().gap(px(6.));
    for row in rows {
        group = group.child(
            div()
                .w_full()
                .rounded(px(GROUP_RADIUS))
                .overflow_hidden()
                .bg(rgb(INPUT))
                .child(row),
        );
    }
    group
}

/// One row: a label, then the control that fills the rest.
fn form_row(label: &'static str, content: AnyElement) -> Div {
    form_row_with_label_width(label, content, LABEL_W)
}

fn form_row_with_label_width(label: &'static str, content: AnyElement, label_width: f32) -> Div {
    div()
        .h(px(ROW_H))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(form_label(label).w(px(label_width)).flex_none())
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .h_full()
                .flex()
                .items_center()
                .child(content),
        )
}

fn form_label(label: &'static str) -> Div {
    div().text_size(px(14.)).text_color(rgb(MUTED)).child(label)
}

fn checkbox_row(
    id: &'static str,
    label: &'static str,
    checked: bool,
    on_change: impl Fn(&bool, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Div {
    div()
        .min_h(px(ROW_H))
        .px(px(12.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(form_label(label).flex_1().min_w_0())
        .child(
            div()
                .flex_none()
                .debug_selector(move || id.to_string())
                .child(
                    Checkbox::new(id)
                        .accessibility_label(label)
                        .checked(checked)
                        .on_change(on_change),
                ),
        )
}

/// One language in the menu.
#[cfg(not(target_os = "macos"))]
fn language_option(
    label: &'static str,
    value: Language,
    current: Language,
    desktop: &WeakEntity<Desktop>,
) -> impl IntoElement {
    let selected = value == current;
    let desktop = desktop.clone();
    div()
        .id(format!("language-option-{label}"))
        .w_full()
        .px(px(10.))
        .py(px(6.))
        .cursor_pointer()
        .text_size(px(13.))
        .text_color(if selected { rgb(TEXT) } else { rgb(MUTED) })
        .when(selected, |this| this.bg(rgb(SELECTED)))
        // The chosen row keeps its chosen surface; only the other one hovers.
        .when(!selected, |this| this.hover(|this| this.bg(rgb(HOVER))))
        .on_mouse_down(MouseButton::Left, move |_, _window, cx| {
            if let Some(desktop) = desktop.upgrade() {
                desktop.update(cx, |this, cx| {
                    this.language_dropdown_open = false;
                    cx.update_global::<crate::LanguagePreference, _>(|preference, _| {
                        preference.0 = value;
                    });
                    cx.notify();
                });
            }
        })
        .child(label)
}
