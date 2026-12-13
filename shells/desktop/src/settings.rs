//! Settings page shown in the right column.

use gpui::{Context, Div, Entity, MouseButton, div, prelude::*, px, rgb};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable;
use gpui_kit::component::input::{Input, InputState};

use crate::app::Desktop;
use crate::i18n::{self, Language};
use crate::theme::*;

impl Desktop {
    pub(crate) fn render_settings(&self, cx: &mut Context<Self>) -> Div {
        let language = self.language;
        let current = match language {
            Language::ZhHans => "简体中文",
            Language::En => "English",
        };
        let chevron = Icon::new(if self.language_dropdown_open {
            IconName::ChevronUp
        } else {
            IconName::ChevronDown
        })
        .with_size(px(12.))
        .text_color(rgb(MUTED));

        div()
            // The panel group owns the column's width; this fills it.
            .size_full()
            .bg(rgb(BG))
            .flex()
            .flex_col()
            .pt(px(SETTINGS_PAD))
            .px(px(SETTINGS_PAD))
            .pb(px(SETTINGS_PAD))
            .debug_selector(|| "right-column".to_string())
            .child(
                div().h(px(SETTINGS_TITLE_H)).flex().items_center().child(
                    div()
                        .text_lg()
                        .text_color(rgb(TEXT))
                        .child(i18n::settings_title(language)),
                ),
            )
            .child(
                div()
                    .mt(px(SETTINGS_GAP))
                    .flex()
                    .flex_wrap()
                    .gap(px(SETTINGS_GAP))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .h(px(SETTINGS_LABEL_H))
                            .flex()
                            .items_center()
                            .text_sm()
                            .text_color(rgb(MUTED))
                            .child(i18n::language_label(language)),
                    )
                    .child(
                        div()
                            .id("language-combo")
                            .h(px(CONTROL_HEIGHT))
                            // The control takes what the column has and gives
                            // the rest back; below its own minimum the label
                            // above it wraps onto its own line instead, so the
                            // pair never overlaps.
                            .flex_1()
                            .min_w(px(140.))
                            .max_w(px(COMBO_WIDTH))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .rounded_md()
                            .bg(rgb(INPUT))
                            .border_1()
                            .border_color(rgb(HAIRLINE))
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.language_dropdown_open = !this.language_dropdown_open;
                                    cx.notify();
                                }),
                            )
                            .child(div().flex_1().min_w(px(0.)).truncate().child(current))
                            .child(chevron),
                    ),
            )
            .child(self.render_account(language, cx))
    }

    /// The myTeamSpeak section: sign in, sign out, and what the sign-in says.
    fn render_account(&self, language: Language, cx: &mut Context<Self>) -> Div {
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

        // One line, always there, so a longer answer cannot push the form
        // around: either what the account is, or the last thing it said.
        let status = if signed_in {
            i18n::account_signed_in(language, &name)
        } else if !account.local_error().is_empty() {
            account.local_error().to_string()
        } else if !report.last_error.is_empty() {
            report.last_error.clone()
        } else {
            i18n::account_signed_out(language).to_string()
        };
        let error =
            !signed_in && !account.local_error().is_empty() && !report.last_error.is_empty();

        div()
            .mt(px(SETTINGS_GAP))
            .border_t_1()
            .border_color(rgb(HAIRLINE))
            .pt(px(SETTINGS_GAP))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(TEXT))
                    .child(i18n::account_title(language)),
            )
            .child(
                div()
                    .h(px(SETTINGS_LABEL_H))
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(if error { rgb(DANGER) } else { rgb(MUTED) })
                    .child(status),
            )
            .when(signed_in, |this| {
                this.child(
                    div()
                        .id("account-sign-out")
                        .debug_selector(|| "account-sign-out".to_string())
                        .h(px(CONTROL_HEIGHT))
                        .px(px(14.))
                        .rounded_md()
                        .bg(rgb(INPUT))
                        .border_1()
                        .border_color(rgb(HAIRLINE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_sm()
                        .text_color(rgb(TEXT))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                if let Some(account) = &mut this.account {
                                    account.logout();
                                }
                                cx.notify();
                            }),
                        )
                        .child(i18n::account_sign_out(language)),
                )
            })
            .when(!signed_in, |this| {
                this.child(account_field(
                    i18n::account_email(language),
                    &self.account_email,
                ))
                .child(account_field(
                    i18n::account_password(language),
                    &self.account_password,
                ))
                .child(account_field(
                    i18n::account_otp(language),
                    &self.account_otp,
                ))
                .child(
                    div().flex().items_center().justify_end().child(
                        div()
                            .id("account-sign-in")
                            .debug_selector(|| "account-sign-in".to_string())
                            .h(px(CONTROL_HEIGHT))
                            .px(px(14.))
                            .rounded_md()
                            .bg(rgb(SELECTED))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(TEXT))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let language = this.language;
                                    let email = this.account_email.read(cx).value().to_string();
                                    let password =
                                        this.account_password.read(cx).value().to_string();
                                    let otp = this.account_otp.read(cx).value().to_string();
                                    if let Some(account) = &mut this.account {
                                        account.login(&email, &password, &otp, language);
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(i18n::account_sign_in(language)),
                    ),
                )
            })
    }
}

/// One labelled form field: the label beside the input, clicking the row
/// putting the caret in it.
fn account_field(label: &'static str, state: &Entity<InputState>) -> impl IntoElement {
    div()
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
                .min_w(px(0.))
                .h(px(CONTROL_HEIGHT))
                // No horizontal padding of our own: the input keeps its text
                // inset, and adding ours on top doubled it.
                .rounded_md()
                .bg(rgb(INPUT))
                .border_1()
                .border_color(rgb(HAIRLINE))
                .flex()
                .items_center()
                .on_mouse_down(MouseButton::Left, {
                    let state = state.clone();
                    move |_, window, cx| {
                        state.update(cx, |state, cx| state.focus(window, cx));
                    }
                })
                // The wrapper is the box. The component would draw a second
                // one inside it, and its padding would show the wrapper's
                // darker background as two strips down the edges.
                .child(Input::new(state).appearance(false).focus_bordered(false)),
        )
}
