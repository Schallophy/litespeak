//! LiteSpeak desktop shell — GPUI front end.

mod app;
mod debug;
mod i18n;
mod settings;
mod theme;
mod typography;
mod window;

use std::borrow::Cow;

use gpui::{
    App, Application, AssetSource, BorrowAppContext, KeyBinding, Menu, MenuItem, SharedString,
    actions,
};

use i18n::Language;

actions!(
    desktop,
    [
        Quit,
        CloseWindow,
        OpenSettings,
        SetLanguageZh,
        SetLanguageEn
    ]
);

pub(crate) struct LanguagePreference(pub(crate) Language);
impl gpui::Global for LanguagePreference {}

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(match path {
            "chevron-down.svg" => Some(Cow::Borrowed(include_bytes!("../assets/chevron-down.svg"))),
            "chevron-up.svg" => Some(Cow::Borrowed(include_bytes!("../assets/chevron-up.svg"))),
            _ => None,
        })
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

pub(crate) fn app_menus(language: Language) -> Vec<Menu> {
    vec![Menu {
        name: "LiteSpeak".into(),
        items: vec![
            MenuItem::action(i18n::settings_menu(language), OpenSettings),
            MenuItem::separator(),
            MenuItem::submenu(Menu {
                name: i18n::language_menu(language).into(),
                items: vec![
                    MenuItem::action("简体中文", SetLanguageZh),
                    MenuItem::action("English", SetLanguageEn),
                ],
            }),
            MenuItem::separator(),
            MenuItem::action(i18n::quit_app(language), Quit),
        ],
    }]
}

fn main() {
    let application = Application::new().with_assets(Assets);
    application.on_reopen(|cx| {
        if cx.windows().is_empty() {
            app::open_window(cx);
        }
    });
    application.run(|cx: &mut App| {
        cx.set_global(LanguagePreference(Language::from_env()));
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
        ]);
        cx.set_menus(app_menus(cx.global::<LanguagePreference>().0));
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &SetLanguageZh, cx| {
            cx.update_global::<LanguagePreference, _>(|preference, _| {
                preference.0 = Language::ZhHans;
            });
        });
        cx.on_action(|_: &SetLanguageEn, cx| {
            cx.update_global::<LanguagePreference, _>(|preference, _| {
                preference.0 = Language::En;
            });
        });

        app::open_window(cx);
        cx.activate(true);
    });
}
