//! Only the last address and nickname belong in the connection file.
//! Passwords are scoped to the server.
use keyring::{Entry, Error};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SavedConnection {
    pub(crate) address: String,
    pub(crate) nickname: String,
    #[serde(skip_serializing)]
    pub(crate) password: String,
}

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::OnceLock;

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainSetUserInteractionAllowed(state: u8) -> i32;

        #[cfg(test)]
        fn SecKeychainGetUserInteractionAllowed(state: *mut u8) -> i32;
    }

    pub(super) fn disable_prompts() -> keyring::Result<()> {
        static STATUS: OnceLock<i32> = OnceLock::new();
        // keyring's macOS backend uses the legacy Keychain Services APIs.
        // Leave interaction off for the whole process, including future reads
        // and writes, rather than opening a prompt window between operations.
        let status = *STATUS.get_or_init(|| unsafe { SecKeychainSetUserInteractionAllowed(0) });
        if status == 0 {
            Ok(())
        } else {
            Err(keyring::Error::NoStorageAccess(Box::new(
                std::io::Error::other(format!("could not disable Keychain prompts ({status})")),
            )))
        }
    }

    #[cfg(test)]
    #[test]
    fn keychain_interaction_stays_disabled_for_this_process() {
        disable_prompts().unwrap();
        let mut allowed = 1;
        assert_eq!(
            unsafe { SecKeychainGetUserInteractionAllowed(&mut allowed) },
            0
        );
        assert_eq!(allowed, 0);
    }
}

pub(crate) fn disable_credential_prompts() -> keyring::Result<()> {
    #[cfg(target_os = "macos")]
    macos::disable_prompts()?;
    Ok(())
}

fn entry(name: &str) -> keyring::Result<Entry> {
    // Fail closed even when an entry is requested outside the app startup path.
    disable_credential_prompts()?;
    Entry::new("io.github.Schallophy.LiteSpeak", name)
}

fn password(address: &str) -> keyring::Result<Entry> {
    entry(&format!("server:{}", address.trim()))
}

pub(crate) fn load() -> anyhow::Result<SavedConnection> {
    let path = config_path()?;
    if !path.try_exists()? {
        return Ok(SavedConnection::default());
    }
    load_from(&path, password)
}

/// Keeps the last endpoint usable when macOS denies a credential read.
pub(crate) fn load_metadata() -> anyhow::Result<SavedConnection> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Metadata {
        address: String,
        nickname: String,
    }

    let bytes = fs::read(config_path()?)?;
    let metadata: Metadata = serde_json::from_slice(&bytes)?;
    Ok(SavedConnection {
        address: metadata.address,
        nickname: metadata.nickname,
        ..Default::default()
    })
}

fn load_from(
    path: &Path,
    lookup: impl FnOnce(&str) -> keyring::Result<Entry>,
) -> anyhow::Result<SavedConnection> {
    let bytes = fs::read(path)?;
    let mut saved: SavedConnection = serde_json::from_slice(&bytes)?;
    if !saved.address.is_empty() {
        let key = lookup(&saved.address)?;
        if !saved.password.is_empty() {
            // Keep the old file intact until the secret has been accepted.
            key.set_password(&saved.password)?;
        } else {
            saved.password = match key.get_password() {
                Ok(value) => value,
                Err(Error::NoEntry) => String::new(),
                Err(e) => return Err(e.into()),
            };
        }
    }
    let legacy: serde_json::Value = serde_json::from_slice(&bytes)?;
    if legacy.get("password").is_some() {
        write(path, &saved)?;
    }
    Ok(saved)
}

pub(crate) fn save_connection(
    saved: &SavedConnection,
    retry: bool,
    password_edited: bool,
) -> anyhow::Result<()> {
    let path = config_path()?;
    // Do not replace a legacy configuration until its password migrated.
    if retry && path.try_exists()? {
        let old: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        if old["password"]
            .as_str()
            .is_some_and(|password| !password.is_empty())
        {
            load_from(&path, password)?;
        }
    }
    save_to(&path, saved, password_edited, password)
}

fn save_to(
    path: &Path,
    saved: &SavedConnection,
    password_edited: bool,
    lookup: impl FnOnce(&str) -> keyring::Result<Entry>,
) -> anyhow::Result<()> {
    let temp = stage(path, saved)?;
    if password_edited {
        let key = lookup(&saved.address)?;
        if saved.password.is_empty() {
            match key.delete_credential() {
                Ok(()) | Err(Error::NoEntry) => (),
                Err(e) => return Err(e.into()),
            }
        } else {
            key.set_password(&saved.password)?;
        }
    }
    temp.persist(path)?;
    Ok(())
}

fn write(path: &Path, saved: &SavedConnection) -> anyhow::Result<()> {
    stage(path, saved)?.persist(path)?;
    Ok(())
}

fn stage(path: &Path, saved: &SavedConnection) -> anyhow::Result<NamedTempFile> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing config directory"))?;
    fs::create_dir_all(dir)?;
    let temp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(temp.as_file(), saved)?;
    Ok(temp)
}

pub(crate) fn config_path() -> anyhow::Result<PathBuf> {
    directories::ProjectDirs::from("io.github", "Schallophy", "LiteSpeak")
        .map(|dirs| dirs.config_dir().join("connection.json"))
        .ok_or_else(|| anyhow::anyhow!("missing config directory"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migrate_only_after_keyring_accepts_password() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connection.json");
        let old = br#"{"address":"example.com","nickname":"Alice","password":"fixture","favorites":[{"address":"127.0.0.1","nickname":"Bob"}],"recent":[]}"#;
        fs::write(&path, old).unwrap();
        assert!(load_from(&path, |_| Err(Error::NoEntry)).is_err());
        assert_eq!(fs::read(&path).unwrap(), old);
        let key = Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
        let saved = load_from(&path, |_| Ok(key)).unwrap();
        assert_eq!(saved.password, "fixture");
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(json.get("password").is_none());
        assert_eq!(json["nickname"], "Alice");
        assert!(json.get("favorites").is_none());
        assert!(json.get("recent").is_none());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn connection_round_trips_without_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connection.json");
        let saved = SavedConnection {
            address: "example.com".into(),
            nickname: "Alice".into(),
            password: "fixture-secret".into(),
        };
        write(&path, &saved).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(value.get("password").is_none());
        assert_eq!(value["address"], "example.com");
        assert_eq!(value["nickname"], "Alice");
    }
    #[test]
    fn unchanged_password_never_opens_the_keychain_for_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connection.json");
        let mut saved = SavedConnection {
            address: "example.com".into(),
            nickname: "Alice".into(),
            ..Default::default()
        };
        save_to(&path, &saved, false, |_| {
            panic!("an empty form touched its keychain entry")
        })
        .unwrap();
        saved.password = "fixture".into();
        save_to(&path, &saved, false, |_| {
            panic!("an unchanged password was rewritten")
        })
        .unwrap();
    }
}
