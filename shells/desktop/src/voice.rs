//! Voice preferences, kept separately from server connection details.

use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub push_to_talk: bool,
    pub shortcuts: crate::shortcuts::Bindings,
}

impl Preferences {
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
    fn preference_defaults_and_round_trips_without_secrets() {
        let pref = Preferences {
            input_device: Some("Fixture microphone".into()),
            output_device: None,
            push_to_talk: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&pref).unwrap();
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.input_device.as_deref(), Some("Fixture microphone"));
        assert!(restored.push_to_talk);
        assert!(Preferences::default().input_device.is_none());
    }
}
