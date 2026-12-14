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
    AnyElement, Context, Div, FontWeight, MouseButton, MouseUpEvent, div, prelude::*, px, rgb,
};
use gpui_kit::assets::IconName;
#[cfg(not(target_os = "macos"))]
use gpui_kit::base::Popover;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable;
use gpui_kit::component::input::Input;
#[cfg(target_os = "macos")]
use gpui_kit::component::native_menu::NativeMenu;

use crate::app::Desktop;
use crate::i18n::{self, Language};
use crate::theme::*;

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
    pub(crate) fn render_settings(&self, cx: &mut Context<Self>) -> Div {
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
                                    .child(self.render_general_group(language, cx))
                                    .child(div().mt(px(28.)).child(self.render_voice_group(cx)))
                                    .child(
                                        div()
                                            .mt(px(28.))
                                            .child(self.render_account_group(language, cx)),
                                    ),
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

    fn render_general_group(&self, language: Language, cx: &mut Context<Self>) -> Div {
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(group_header(i18n::settings_general(language), None))
            .child(group_card(vec![form_row(
                i18n::language_label(language),
                self.render_language_trigger(language, cx),
            )]))
    }

    fn render_voice_group(&self, cx: &mut Context<Self>) -> Div {
        let inputs = crate::voice::device_choices(true);
        let outputs = crate::voice::device_choices(false);
        let input_id = self.voice_preferences.input_device.clone();
        let output_id = self.voice_preferences.output_device.clone();
        let input = input_id
            .as_ref()
            .and_then(|id| {
                inputs
                    .iter()
                    .find(|(key, _)| key == id)
                    .map(|(_, name)| name.clone())
            })
            .unwrap_or_else(|| {
                if input_id.is_some() {
                    "Unavailable, using system default".into()
                } else {
                    "System default".into()
                }
            });
        let output = output_id
            .as_ref()
            .and_then(|id| {
                outputs
                    .iter()
                    .find(|(key, _)| key == id)
                    .map(|(_, name)| name.clone())
            })
            .unwrap_or_else(|| {
                if output_id.is_some() {
                    "Unavailable, using system default".into()
                } else {
                    "System default".into()
                }
            });
        let input_button = device_button(input, inputs, true, cx);
        let output_button = device_button(output, outputs, false, cx);
        let testing = self.microphone_test.is_some();
        let level = self
            .microphone_test
            .as_ref()
            .map_or(0.0, |test| test.level());
        let desktop_for_test = cx.entity().downgrade();
        let test_button = div()
            .id("voice-mic-test")
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(rgb(TEXT))
            .child(if testing {
                "Stop microphone test"
            } else {
                "Test microphone"
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                if let Some(entity) = desktop_for_test.upgrade() {
                    entity.update(cx, |this, cx| {
                        if this.microphone_test.is_some() {
                            this.microphone_test = None;
                            this.voice_error = None;
                        } else {
                            match crate::audio::MicrophoneTest::start(
                                this.voice_preferences.input_device.as_deref(),
                            ) {
                                Ok(test) => {
                                    this.microphone_test = Some(test);
                                    this.voice_error = None;
                                }
                                Err(error) => this.voice_error = Some(error),
                            }
                        }
                        cx.notify();
                    });
                }
            })
            .into_any_element();
        let ptt = self.voice_preferences.push_to_talk;
        let desktop = cx.entity().downgrade();
        let ptt_button = div()
            .id("voice-ptt")
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(rgb(TEXT))
            .child(if ptt { "On" } else { "Off" })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                if let Some(entity) = desktop.upgrade() {
                    entity.update(cx, |this, cx| {
                        this.voice_preferences.push_to_talk = !this.voice_preferences.push_to_talk;
                        this.voice_preferences.save();
                        cx.notify();
                    });
                }
            })
            .into_any_element();
        let desktop = cx.entity().downgrade();
        let talk = div()
            .id("voice-talk-hold")
            .mt(px(8.))
            .h(px(32.))
            .px(px(12.))
            .rounded(px(7.))
            .bg(rgb(SELECTED))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.))
            .text_color(rgb(TEXT))
            .child("Hold to talk · F8")
            .on_mouse_down(MouseButton::Left, {
                let desktop = desktop.clone();
                move |_, _, cx| {
                    if let Some(entity) = desktop.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.push_to_talk_active = true;
                            this.apply_audio_state();
                            cx.notify();
                        });
                    }
                }
            })
            .on_mouse_up(MouseButton::Left, move |_: &MouseUpEvent, _, cx| {
                if let Some(entity) = desktop.upgrade() {
                    entity.update(cx, |this, cx| {
                        this.push_to_talk_active = false;
                        this.apply_audio_state();
                        cx.notify();
                    });
                }
            });
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(group_header("Voice", None))
            .child(group_card(vec![
                form_row("Input", input_button),
                form_row("Output", output_button),
                form_row("Push to talk", ptt_button),
            ]))
            .child(group_card(vec![form_row("Mic test", test_button)]))
            .child(
                div()
                    .mt(px(8.))
                    .h(px(4.))
                    .w_full()
                    .rounded(px(2.))
                    .bg(rgb(HAIRLINE))
                    .child(
                        div()
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(rgb(SUCCESS))
                            .w(px(CONTENT_MAX * level.clamp(0.0, 1.0))),
                    ),
            )
            .when(self.voice_error.is_some(), |this| {
                this.child(
                    div()
                        .mt(px(4.))
                        .text_size(px(12.))
                        .text_color(rgb(DANGER))
                        .child(self.voice_error.clone().unwrap_or_default()),
                )
            })
            .when(ptt, |this| this.child(talk))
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
        let trigger = div()
            .id("language-combo")
            .debug_selector(|| "language-combo".to_string())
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
                    .text_size(px(13.))
                    .text_color(rgb(TEXT))
                    .child(current),
            )
            .child(
                Icon::new(IconName::ChevronsUpDown)
                    .with_size(px(14.))
                    .text_color(rgb(MUTED)),
            );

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
                    .h(px(ROW_H))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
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

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(group_header(
                i18n::account_group_title(language),
                Some(status),
            ))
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

fn device_button(
    current: String,
    devices: Vec<(String, String)>,
    input: bool,
    cx: &mut Context<Desktop>,
) -> AnyElement {
    let mut options = vec![None];
    options.extend(devices.into_iter().map(|(id, _)| Some(id)));
    let desktop = cx.entity().downgrade();
    let selected = if input {
        cx.entity().read(cx).voice_preferences.input_device.clone()
    } else {
        cx.entity().read(cx).voice_preferences.output_device.clone()
    };
    let next = options
        .iter()
        .position(|value| value == &selected)
        .unwrap_or(0);
    let value = options
        .get((next + 1) % options.len().max(1))
        .cloned()
        .unwrap_or(None);
    div()
        .id(if input {
            "voice-input-device"
        } else {
            "voice-output-device"
        })
        .cursor_pointer()
        .text_size(px(13.))
        .text_color(rgb(TEXT))
        .child(current)
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            if let Some(entity) = desktop.upgrade() {
                entity.update(cx, |this, cx| {
                    if input {
                        this.voice_preferences.input_device = value.clone();
                    } else {
                        this.voice_preferences.output_device = value.clone();
                    }
                    this.push_to_talk_active = false;
                    this.microphone_test = None;
                    this.voice_preferences.save();
                    // Apply routing immediately to an active connection.
                    this.start_audio();
                    cx.notify();
                });
            }
        })
        .into_any_element()
}

/// A group's title, outside its container, with what sits on its right.
fn group_header(title: &'static str, right: Option<AnyElement>) -> Div {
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
    div()
        .h(px(ROW_H))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .w(px(LABEL_W))
                .flex_none()
                // The input's own text is 14, and a one-pixel mismatch reads as
                // a mistake; the label follows it rather than the body size.
                .text_size(px(14.))
                .text_color(rgb(MUTED))
                .child(label),
        )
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
