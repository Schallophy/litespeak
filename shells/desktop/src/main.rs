//! LiteSpeak desktop shell — GPUI front end.

mod account;
mod app;
#[cfg(test)]
mod assets_test;
mod audio;
mod avatar;
mod avatars;
mod badges;
mod channels;
mod chat;
mod chat_pane;
#[cfg(test)]
mod chat_test;
mod connect;
mod day_line;
mod debug;
mod demo;
mod divider;
mod group_icons;
mod i18n;
#[cfg(test)]
mod layout_test;
#[cfg(test)]
mod listener_test;
mod log_pane;
#[cfg(test)]
mod log_test;
mod password_prompt;
mod persist;
mod right_column;
mod session;
mod settings;
mod theme;
#[cfg(test)]
mod tree_test;
mod typography;
mod voice;
mod window;
mod window_move;
mod window_root;

use std::borrow::Cow;

use gpui::{App, AssetSource, BorrowAppContext, KeyBinding, Menu, MenuItem, SharedString, actions};
use gpui_kit::component::{Theme, ThemeMode};

use i18n::Language;

#[cfg(target_os = "macos")]
mod updater;

#[cfg(target_os = "macos")]
actions!(desktop, [CheckForUpdates]);

actions!(
    desktop,
    [
        Quit,
        CloseWindow,
        OpenSettings,
        SetLanguageZh,
        SetLanguageEn,
        Connect,
        UsePrivilegeKey,
        CopySelection
    ]
);

/// One entry in the Connections > Disconnect menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConnectionSummary {
    pub id: u64,
    pub label: String,
}

/// The connections the shell currently owns. Empty until the session layer
/// creates one; the menu is already built from this list.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Connections(pub Vec<ConnectionSummary>);
impl gpui::Global for Connections {}

/// The menu action that disconnects one specific server.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = desktop, no_json)]
pub(crate) struct DisconnectServer {
    pub id: u64,
}

/// The native menu action that copies one chat message.
///
/// The menu is drawn by the operating system, so its item cannot run a closure:
/// it dispatches an action, and the message is found again by key.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = desktop, no_json)]
pub(crate) struct CopyChatMessage {
    pub key: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ChannelNameOperation {
    CreateSubchannel,
    Rename,
}

/// Opens the channel name form for the row under the pointer.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = desktop, no_json)]
pub(crate) struct NameChannel {
    pub channel_id: i64,
    pub operation: ChannelNameOperation,
}

pub(crate) struct LanguagePreference(pub(crate) Language);
impl gpui::Global for LanguagePreference {}

// The Lucide icons this shell uses.
//
// Only the icons named here are embedded. The catalogue has over eighteen
// hundred of them, and embedding all of them would add a megabyte to the
// binary for icons the shell never draws.
gpui_kit_assets::icon_assets!(
    LucideIcons,
    [
        ChevronDown,
        ChevronRight,
        ChevronUp,
        Mic,
        MicOff,
        Volume2,
        VolumeX,
        Coffee,
        UserRound,
        ChevronsUpDown,
        Eye,
        EyeOff,
        Settings,
        X,
    ]
);

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if path.starts_with("badges/") {
            return Ok(badges::asset(path).map(Cow::Borrowed));
        }
        if path.starts_with("group-icons/") {
            return Ok(group_icons::asset(path).map(Cow::Borrowed));
        }
        if let Some(bytes) = LucideIcons.load(path)? {
            return Ok(Some(bytes));
        }
        Ok(gpui_kit::assets::Assets.load(path).unwrap_or_default())
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        let mut paths = LucideIcons.list(path)?;
        paths.extend(gpui_kit::assets::Assets.list(path).unwrap_or_default());
        paths.extend(
            badges::BADGES
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::from(*name)),
        );
        paths.extend(
            group_icons::GROUP_ICONS
                .iter()
                .filter(|(_, name, _)| name.starts_with(path))
                .map(|(_, name, _)| SharedString::from(*name)),
        );
        paths.sort();
        paths.dedup();
        Ok(paths)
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
        Menu::new("LiteSpeak").items(vec![
            #[cfg(target_os = "macos")]
            MenuItem::action(
                match language {
                    Language::ZhHans => "检查更新…",
                    Language::En => "Check for Updates…",
                },
                CheckForUpdates,
            )
            .disabled(!updater::available()),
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
            MenuItem::action(i18n::privilege_key_title(language), UsePrivilegeKey)
                .disabled(connections.is_empty()),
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
        {
            let theme = Theme::global_mut(cx);
            theme.radius = gpui::px(theme::CONTROL_RADIUS);
            theme.radius_lg = gpui::px(theme::SHEET_RADIUS);
        }
        cx.set_global(LanguagePreference(Language::from_env()));
        cx.set_global(Connections::default());
        #[cfg(target_os = "macos")]
        {
            if !demo::enabled() {
                updater::start();
            }
            cx.on_action(|_: &CheckForUpdates, _| updater::check());
        }
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            // Text selection lives in the window, and the window is the only
            // place that can turn one into clipboard text.
            KeyBinding::new("cmd-c", CopySelection, Some("Desktop")),
        ]);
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
