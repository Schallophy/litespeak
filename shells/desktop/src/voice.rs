//! Voice preferences, kept separately from server connection details.

use litespeak_client::Voice;
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

use crate::i18n::Language;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum NotificationLanguage {
    ZhHans,
    En,
    #[default]
    #[serde(other)]
    FollowInterface,
}

impl NotificationLanguage {
    pub(crate) fn resolve(self, interface: Language) -> Language {
        match self {
            Self::FollowInterface => interface,
            Self::ZhHans => Language::ZhHans,
            Self::En => Language::En,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub notification_language: NotificationLanguage,
    pub push_to_talk: bool,
    pub volume_gate: bool,
    pub volume_gate_db: i32,
    pub noise_suppression: bool,
    pub skip_opus_music_processing: bool,
    pub shortcuts: crate::shortcuts::Bindings,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            input_device: None,
            output_device: None,
            notification_language: NotificationLanguage::default(),
            push_to_talk: false,
            volume_gate: true,
            volume_gate_db: Voice::DEFAULT_VOLUME_GATE_DB,
            noise_suppression: false,
            skip_opus_music_processing: true,
            shortcuts: Default::default(),
        }
    }
}

impl Preferences {
    pub(crate) fn gate(&self) -> Option<i32> {
        self.volume_gate.then(|| self.gate_threshold())
    }

    pub(crate) fn gate_threshold(&self) -> i32 {
        self.volume_gate_db
            .clamp(Voice::MIN_VOLUME_GATE_DB, Voice::MAX_VOLUME_GATE_DB)
    }

    pub(crate) fn load() -> Self {
        path()
            .and_then(|p| fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub(crate) fn save(&self) {
        if let Err(error) = self.try_save() {
            log::warn!("Could not save voice preferences: {error}");
        }
    }

    pub(crate) fn try_save(&self) -> anyhow::Result<()> {
        let path = path().ok_or_else(|| anyhow::anyhow!("missing config directory"))?;
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("missing config directory"))?;
        fs::create_dir_all(parent)?;
        let file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(file.as_file(), self)?;
        file.persist(path)?;
        Ok(())
    }
}

fn path() -> Option<PathBuf> {
    directories::ProjectDirs::from("io.github", "Schallophy", "LiteSpeak")
        .map(|dirs| dirs.config_dir().join("voice.json"))
}

pub(crate) fn device_choices(input: bool) -> Vec<(String, String)> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    let iter = if input {
        host.input_devices()
    } else {
        host.output_devices()
    };
    let Ok(iter) = iter else { return Vec::new() };
    let mut items = iter
        .filter_map(|device| {
            Some((
                device.id().ok()?.to_string(),
                device.description().ok()?.name().to_owned(),
            ))
        })
        .collect::<Vec<_>>();
    items.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_background_toggle_does_not_change_push_to_talk() {
        let restored: Preferences =
            serde_json::from_str(r#"{"push_to_talk":true,"background_push_to_talk":false}"#)
                .unwrap();
        assert!(restored.push_to_talk);
        assert!(
            serde_json::to_value(restored)
                .unwrap()
                .get("background_push_to_talk")
                .is_none()
        );
    }

    #[test]
    fn preference_defaults_and_round_trips_without_secrets() {
        let pref = Preferences {
            input_device: Some("Fixture microphone".into()),
            output_device: None,
            notification_language: NotificationLanguage::En,
            push_to_talk: true,
            volume_gate: false,
            volume_gate_db: -56,
            noise_suppression: true,
            skip_opus_music_processing: false,
            ..Default::default()
        };
        let json = serde_json::to_string(&pref).unwrap();
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.input_device.as_deref(), Some("Fixture microphone"));
        assert_eq!(restored.notification_language, NotificationLanguage::En);
        assert!(restored.push_to_talk);
        assert!(!restored.volume_gate);
        assert_eq!(restored.gate_threshold(), -56);
        assert!(restored.noise_suppression);
        assert!(!restored.skip_opus_music_processing);
        assert!(Preferences::default().input_device.is_none());
    }

    #[test]
    fn an_old_preferences_file_keeps_the_existing_gate_behavior() {
        let old: Preferences = serde_json::from_str(r#"{"push_to_talk":false}"#).unwrap();
        assert!(old.volume_gate);
        assert_eq!(old.gate_threshold(), Voice::DEFAULT_VOLUME_GATE_DB);
        assert!(!old.noise_suppression);
        assert!(old.skip_opus_music_processing);
        assert_eq!(
            old.notification_language,
            NotificationLanguage::FollowInterface
        );
    }
}
