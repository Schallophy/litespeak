//! Configurable voice shortcuts.

use gpui::{App, Context, KeyBinding, KeyDownEvent, Keystroke, Modifiers, Window};
use serde::{Deserialize, Serialize};

use crate::app::{Desktop, SelfControl};
use crate::i18n::Language;

pub(crate) fn bind_app_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", crate::Quit, None),
        KeyBinding::new("cmd-w", crate::CloseWindow, None),
        KeyBinding::new("cmd-,", crate::OpenSettings, None),
        KeyBinding::new("cmd-c", crate::CopySelection, Some("Desktop")),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Talk,
    Microphone,
    Speaker,
}

impl Command {
    pub(crate) const ALL: [Self; 3] = [Self::Talk, Self::Microphone, Self::Speaker];

    pub(crate) fn label(self, language: Language) -> &'static str {
        match (self, language) {
            (Self::Talk, Language::ZhHans) => "按键说话",
            (Self::Talk, Language::En) => "Push to talk",
            (Self::Microphone, Language::ZhHans) => "麦克风静音",
            (Self::Microphone, Language::En) => "Toggle microphone mute",
            (Self::Speaker, Language::ZhHans) => "扬声器静音",
            (Self::Speaker, Language::En) => "Toggle speaker mute",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Shortcut {
    key: String,
    modifiers: Modifiers,
}

impl Shortcut {
    fn from_key(key: &Keystroke) -> Self {
        let mut modifiers = key.modifiers;
        // macOS may report Fn along with the function key it produced.
        modifiers.function = false;
        Self {
            key: key.key.to_ascii_lowercase(),
            modifiers,
        }
    }

    pub(crate) fn is_function_key(&self) -> bool {
        self.key
            .strip_prefix('f')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=20).contains(&n))
    }

    fn is_supported(&self) -> bool {
        let m = self.modifiers;
        self.is_function_key()
            || ((m.platform || m.control)
                && self.key.len() == 1
                && self.key.as_bytes()[0].is_ascii_alphanumeric())
    }

    pub(crate) fn display(&self, cx: &App) -> String {
        Keystroke {
            key: if self.is_function_key() {
                self.key.to_ascii_uppercase()
            } else {
                self.key.clone()
            },
            modifiers: self.modifiers,
            key_char: None,
        }
        .display(cx.platform_info().os)
        .to_string()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Bindings {
    talk: Option<Shortcut>,
    microphone: Option<Shortcut>,
    speaker: Option<Shortcut>,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            talk: Some(Shortcut {
                key: "f8".into(),
                modifiers: Modifiers::none(),
            }),
            microphone: None,
            speaker: None,
        }
    }
}

impl Bindings {
    pub(crate) fn get(&self, command: Command) -> Option<&Shortcut> {
        match command {
            Command::Talk => self.talk.as_ref(),
            Command::Microphone => self.microphone.as_ref(),
            Command::Speaker => self.speaker.as_ref(),
        }
    }

    fn set(&mut self, command: Command, binding: Option<Shortcut>) {
        match command {
            Command::Talk => self.talk = binding,
            Command::Microphone => self.microphone = binding,
            Command::Speaker => self.speaker = binding,
        }
    }
}

#[derive(Default)]
pub(crate) struct Editor {
    pub(crate) interceptor: Option<gpui::Subscription>,
    #[cfg(target_os = "macos")]
    pub(crate) background_armed: bool,
    #[cfg(target_os = "macos")]
    background_input_access: bool,
    pub(crate) recording: Option<Command>,
    pub(crate) error: Option<String>,
}

pub(crate) fn local(language: Language, zh: &'static str, en: &'static str) -> &'static str {
    match language {
        Language::ZhHans => zh,
        Language::En => en,
    }
}

impl Desktop {
    pub(crate) fn record_shortcut(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(command) = self
            .shortcut_editor
            .recording
            .filter(|_| self.show_settings && !self.connect_dialog_open)
        else {
            return false;
        };
        if key.is_modifier_key() {
            return true;
        }
        self.shortcut_editor.error = None;
        let mut bindings = self.voice_preferences.shortcuts.clone();
        match key.key.as_str() {
            "escape" => self.shortcut_editor.recording = None,
            "backspace" => {
                bindings.set(command, None);
                self.save_shortcuts(bindings, cx);
            }
            _ => {
                let binding = Shortcut::from_key(key);
                let conflict = Command::ALL
                    .into_iter()
                    .find(|other| *other != command && bindings.get(*other) == Some(&binding));
                if !binding.is_supported() {
                    self.shortcut_editor.error = Some(local(self.language,
                        "请使用功能键，或按住 Ctrl / ⌘ 再按字母或数字。",
                        "Use a function key, or hold Ctrl / Command and press a letter or digit."
                    ).into());
                } else if !cx
                    .all_bindings_for_input(std::slice::from_ref(key))
                    .is_empty()
                {
                    self.shortcut_editor.error = Some(
                        local(
                            self.language,
                            "此快捷键已被应用使用。",
                            "This shortcut is already used by the app.",
                        )
                        .into(),
                    );
                } else if let Some(other) = conflict {
                    self.shortcut_editor.error = Some(format!(
                        "{} {}",
                        local(self.language, "此快捷键已用于", "Shortcut already used for"),
                        other.label(self.language)
                    ));
                } else {
                    bindings.set(command, Some(binding));
                    self.save_shortcuts(bindings, cx);
                }
            }
        }
        cx.notify();
        true
    }

    pub(crate) fn save_shortcuts(&mut self, bindings: Bindings, cx: &mut Context<Self>) {
        let mut preferences = self.voice_preferences.clone();
        preferences.shortcuts = bindings;
        self.shortcut_editor.recording = None;
        self.shortcut_editor.error = match preferences.try_save() {
            Ok(()) => {
                self.voice_preferences = preferences;
                self.disarm_background_talk();
                self.stop_shortcut_talk(cx);
                None
            }
            Err(error) => {
                log::warn!("Could not save shortcuts: {error}");
                Some(crate::i18n::storage_error(self.language).into())
            }
        };
        cx.notify();
    }

    pub(crate) fn shortcut_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_editor.recording.is_some()
            || self.connect_dialog_open
            || self.management_prompt.is_some()
        {
            return;
        }
        let binding = Shortcut::from_key(&event.keystroke);
        if !binding.is_supported() {
            return;
        }
        let Some(command) = Command::ALL
            .into_iter()
            .find(|command| self.voice_preferences.shortcuts.get(*command) == Some(&binding))
        else {
            return;
        };
        if !self
            .connection
            .as_ref()
            .is_some_and(|c| c.is_connected() && !c.ended)
            || (command == Command::Talk && !self.voice_preferences.push_to_talk)
        {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        if event.is_held {
            return;
        }
        match command {
            Command::Talk => {
                if self.background_talk_available() {
                    return;
                }
                self.push_to_talk_active = true;
                self.apply_audio_state();
            }
            Command::Microphone => self.toggle_control(SelfControl::Mic),
            Command::Speaker => self.toggle_control(SelfControl::Speaker),
        }
        cx.notify();
    }

    pub(crate) fn shortcut_up(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        if self.background_talk_available() {
            return;
        }
        if self
            .voice_preferences
            .shortcuts
            .get(Command::Talk)
            .is_some_and(|binding| binding.key.eq_ignore_ascii_case(&key.key))
        {
            self.stop_shortcut_talk(cx);
        }
    }

    pub(crate) fn shortcut_modifiers_changed(
        &mut self,
        mut modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        if self.background_talk_available() {
            return;
        }
        modifiers.function = false;
        if self
            .voice_preferences
            .shortcuts
            .get(Command::Talk)
            .is_some_and(|binding| binding.modifiers != modifiers)
        {
            self.stop_shortcut_talk(cx);
        }
    }

    pub(crate) fn stop_shortcut_talk(&mut self, cx: &mut Context<Self>) {
        if self.push_to_talk_active {
            self.push_to_talk_active = false;
            self.apply_audio_state();
            cx.notify();
        }
    }
}

impl Desktop {
    pub(crate) fn disarm_background_talk(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.shortcut_editor.background_armed = false;
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn can_use_background_talk(&self) -> bool {
        self.voice_preferences.push_to_talk
            && self
                .voice_preferences
                .shortcuts
                .get(Command::Talk)
                .is_some_and(Shortcut::is_function_key)
    }

    pub(crate) fn background_talk_available(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.can_use_background_talk() && self.shortcut_editor.background_input_access
        }
        #[cfg(not(target_os = "macos"))]
        false
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn request_background_input_access(&mut self, cx: &mut Context<Self>) {
        if self.can_use_background_talk() && !macos::has_input_access() {
            macos::request_input_access();
        }
        self.refresh_background_input_access(cx);
    }

    #[cfg(target_os = "macos")]
    fn refresh_background_input_access(&mut self, cx: &mut Context<Self>) {
        let access = self.can_use_background_talk() && macos::has_input_access();
        if access != self.shortcut_editor.background_input_access {
            self.disarm_background_talk();
            self.stop_shortcut_talk(cx);
            self.shortcut_editor.background_input_access = access;
            cx.notify();
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn start_background_talk(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async |desktop, cx| {
            use std::time::{Duration, Instant};

            let mut next_access_check = Instant::now();
            loop {
                let Ok(enabled) = desktop.update(cx, |this, cx| {
                    let now = Instant::now();
                    if now >= next_access_check {
                        this.refresh_background_input_access(cx);
                        next_access_check = now + Duration::from_secs(1);
                    }
                    this.poll_background_talk(cx);
                    this.background_talk_available()
                }) else {
                    break;
                };
                // Poll only the chosen key and modifier flags. No event tap or
                // keyboard event capture is needed.
                let millis = if enabled { 20 } else { 200 };
                cx.background_executor()
                    .timer(Duration::from_millis(millis))
                    .await;
            }
        })
        .detach();
    }

    #[cfg(target_os = "macos")]
    fn poll_background_talk(&mut self, cx: &mut Context<Self>) {
        if !self.background_talk_available() {
            if self.shortcut_editor.background_armed {
                self.stop_shortcut_talk(cx);
            }
            self.disarm_background_talk();
            return;
        }
        if self.connect_dialog_open
            || self.management_prompt.is_some()
            || self.shortcut_editor.recording.is_some()
            || self.microphone_test.is_active()
            || !self.connection.as_ref().is_some_and(|connection| {
                connection.is_connected()
                    && !connection.ended
                    && connection.snapshot.own_channel_id.is_some()
            })
        {
            self.disarm_background_talk();
            self.stop_shortcut_talk(cx);
            return;
        }
        let Some(binding) = self.voice_preferences.shortcuts.get(Command::Talk) else {
            return;
        };
        let Some((down, modifiers_match)) = macos::key_state(binding) else {
            return;
        };
        let active = background_key_active(
            &mut self.shortcut_editor.background_armed,
            down,
            modifiers_match,
        );
        if active != self.push_to_talk_active {
            self.push_to_talk_active = active;
            self.apply_audio_state();
            cx.notify();
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn background_key_active(armed: &mut bool, down: bool, modifiers_match: bool) -> bool {
    if !down {
        *armed = true;
        return false;
    }
    if !modifiers_match {
        *armed = false;
        return false;
    }
    *armed
}

#[cfg(test)]
mod tests {
    use super::background_key_active;

    #[test]
    fn background_talk_requires_a_fresh_press_and_stops_on_release() {
        let mut armed = false;
        assert!(!background_key_active(&mut armed, true, true));
        assert!(!background_key_active(&mut armed, false, true));
        assert!(background_key_active(&mut armed, true, true));
        assert!(!background_key_active(&mut armed, true, false));
        assert!(!background_key_active(&mut armed, true, true));
        assert!(!background_key_active(&mut armed, false, true));
        assert!(background_key_active(&mut armed, true, true));
        assert!(!background_key_active(&mut armed, false, true));
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::Shortcut;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightListenEventAccess() -> bool;
        fn CGRequestListenEventAccess() -> bool;
        fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
        fn CGEventSourceFlagsState(state: i32) -> u64;
    }

    pub(super) fn has_input_access() -> bool {
        // This preflight never prompts the user.
        unsafe { CGPreflightListenEventAccess() }
    }

    pub(super) fn request_input_access() {
        unsafe { CGRequestListenEventAccess() };
    }

    pub(super) fn key_state(shortcut: &Shortcut) -> Option<(bool, bool)> {
        // Carbon virtual key codes for F1 through F20, independent of layout.
        const FUNCTION_KEYS: [u16; 20] = [
            122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80,
            90,
        ];
        const HID_SYSTEM_STATE: i32 = 1;
        const SHIFT: u64 = 1 << 17;
        const CONTROL: u64 = 1 << 18;
        const OPTION: u64 = 1 << 19;
        const COMMAND: u64 = 1 << 20;

        let index = shortcut
            .key
            .strip_prefix('f')?
            .parse::<usize>()
            .ok()?
            .checked_sub(1)?;
        let key = *FUNCTION_KEYS.get(index)?;
        let modifiers = shortcut.modifiers;
        let expected = [
            (modifiers.shift, SHIFT),
            (modifiers.control, CONTROL),
            (modifiers.alt, OPTION),
            (modifiers.platform, COMMAND),
        ]
        .into_iter()
        .filter_map(|(enabled, flag)| enabled.then_some(flag))
        .fold(0, |all, flag| all | flag);
        // Core Graphics copies the state of this key and modifier flags.
        let down = unsafe { CGEventSourceKeyState(HID_SYSTEM_STATE, key) };
        let actual = unsafe { CGEventSourceFlagsState(HID_SYSTEM_STATE) };
        Some((
            down,
            actual & (SHIFT | CONTROL | OPTION | COMMAND) == expected,
        ))
    }
}
