//! LiteSpeak desktop shell — GPUI front end.

mod app;
mod connect;
mod debug;
mod i18n;
mod session;
mod settings;
mod theme;
mod typography;
mod window;

use std::borrow::Cow;

use gpui::{App, AssetSource, BorrowAppContext, KeyBinding, Menu, MenuItem, SharedString, actions};
use gpui_kit::component::{Theme, ThemeMode};

use i18n::Language;

actions!(
    desktop,
    [
        Quit,
        CloseWindow,
        OpenSettings,
        SetLanguageZh,
        SetLanguageEn,
        Connect
    ]
);

/// One entry in the Connections > Disconnect menu.
#[derive(Clone, Debug)]
pub(crate) struct ConnectionSummary {
    pub id: u64,
    pub label: String,
}

/// The connections the shell currently owns. Empty until the session layer
/// creates one; the menu is already built from this list.
#[derive(Clone, Default)]
pub(crate) struct Connections(pub Vec<ConnectionSummary>);
impl gpui::Global for Connections {}

/// The menu action that disconnects one specific server.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = desktop, no_json)]
pub(crate) struct DisconnectServer {
    pub id: u64,
}

pub(crate) struct LanguagePreference(pub(crate) Language);
impl gpui::Global for LanguagePreference {}

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(match path {
            "chevron-down.svg" => Some(Cow::Borrowed(include_bytes!("../assets/chevron-down.svg"))),
            "chevron-up.svg" => Some(Cow::Borrowed(include_bytes!("../assets/chevron-up.svg"))),
            _ => gpui_kit::assets::Assets.load(path).unwrap_or_default(),
        })
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

pub(crate) fn app_menus(language: Language, connections: &[ConnectionSummary]) -> Vec<Menu> {
    let disconnect_items = if connections.is_empty() {
        vec![MenuItem::action(i18n::no_connected_servers(language), gpui::NoAction).disabled(true)]
    } else {
        connections
            .iter()
            .map(|connection| {
                MenuItem::action(
                    connection.label.clone(),
                    DisconnectServer { id: connection.id },
                )
            })
            .collect()
    };

    vec![
        Menu::new("LiteSpeak").items([
            MenuItem::action(i18n::settings_menu(language), OpenSettings),
            MenuItem::separator(),
            MenuItem::submenu(Menu::new(i18n::language_menu(language)).items([
                MenuItem::action("简体中文", SetLanguageZh),
                MenuItem::action("English", SetLanguageEn),
            ])),
            MenuItem::separator(),
            MenuItem::action(i18n::quit_app(language), Quit),
        ]),
        Menu::new(i18n::connections_menu(language)).items([
            MenuItem::action(i18n::connect_menu(language), Connect),
            MenuItem::submenu(Menu::new(i18n::disconnect_menu(language)).items(disconnect_items)),
        ]),
    ]
}

fn main() {
    let application = gpui_platform::application().with_assets(Assets);
    application.on_reopen(|cx| {
        if cx.windows().is_empty() {
            app::open_window(cx);
        }
    });
    application.run(|cx: &mut App| {
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        cx.set_global(LanguagePreference(Language::from_env()));
        cx.set_global(Connections::default());
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
        ]);
        // One handler for every window, including the connect window and any
        // child window added later. The active window is the one Cmd-W means.
        cx.on_action(|_: &CloseWindow, cx: &mut App| {
            if let Some(window) = cx.active_window() {
                window
                    .update(cx, |_, window, _| window.remove_window())
                    .ok();
            }
        });
        let language = cx.global::<LanguagePreference>().0;
        let connections = cx.global::<Connections>().0.clone();
        cx.set_menus(app_menus(language, &connections));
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
