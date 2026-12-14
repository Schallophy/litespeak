//! Only the last address and nickname belong in the connection file.
//! Passwords are scoped to the server. The local TS identity survives logout.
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
    pub(crate) favorites: Vec<SavedServer>,
    pub(crate) recent: Vec<SavedServer>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SavedServer {
    pub(crate) address: String,
    pub(crate) nickname: String,
}

fn entry(name: &str) -> keyring::Result<Entry> {
    Entry::new("io.github.Schallophy.LiteSpeak", name)
}

fn identity(key: &Entry) -> keyring::Result<String> {
    match key.get_password() {
        Err(Error::NoEntry) => {
            let value = litespeak_client::identity_to_ts_str(&litespeak_client::Identity::create());
            key.set_password(&value)?;
            Ok(value)
        }
        Ok(value) if value.is_empty() => Err(Error::Invalid("identity".into(), "empty".into())),
        other => other,
    }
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
    saved.favorites = legacy
        .get("favorites")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    saved.recent = legacy
        .get("recent")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    if legacy.get("password").is_some() {
        write(path, &saved)?;
    }
    Ok(saved)
}

pub(crate) fn prepare(saved: &SavedConnection, retry: bool) -> anyhow::Result<String> {
    // Never overwrite a legacy file after an unsuccessful migration.
    if retry {
        load()?;
    }
    let id = identity(&entry("identity")?)?;
    let mut merged = load_book(&config_path()?)?;
    merged.address = saved.address.clone();
    merged.nickname = saved.nickname.clone();
    merged.password = saved.password.clone();
    save(&merged)?;
    Ok(id)
}

pub(crate) fn record_success(server: SavedServer) -> anyhow::Result<()> {
    let path = config_path()?;
    let mut saved = load_book(&path)?;
    saved.recent.retain(|item| item.address != server.address);
    saved.recent.insert(0, server);
    saved.recent.truncate(10);
    write(&path, &saved)
}

pub(crate) fn password_for(address: &str) -> anyhow::Result<String> {
    match password(address)?.get_password() {
        Ok(value) => Ok(value),
        Err(Error::NoEntry) => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn toggle_favorite(server: SavedServer) -> anyhow::Result<bool> {
    if server.address.trim().is_empty() {
        anyhow::bail!("empty server address");
    }
    let path = config_path()?;
    let mut saved = load_book(&path)?;
    let added = if let Some(index) = saved
        .favorites
        .iter()
        .position(|item| item.address == server.address)
    {
        saved.favorites.remove(index);
        false
    } else {
        saved.favorites.push(server);
        true
    };
    write(&path, &saved)?;
    Ok(added)
}

fn load_book(path: &Path) -> anyhow::Result<SavedConnection> {
    if !path.try_exists()? {
        return Ok(SavedConnection::default());
    }
    let bytes = fs::read(path)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)?;
    if value.get("password").is_some() {
        return load_from(path, password);
    }
    Ok(serde_json::from_value(value)?)
}

fn save(saved: &SavedConnection) -> anyhow::Result<()> {
    let path = config_path()?;
    let temp = stage(&path, saved)?;
    let key = password(&saved.address)?;
    if saved.password.is_empty() {
        match key.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => (),
            Err(e) => return Err(e.into()),
        }
    } else {
        key.set_password(&saved.password)?;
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

fn config_path() -> anyhow::Result<PathBuf> {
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
        assert_eq!(json["favorites"][0]["address"], "127.0.0.1");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn connection_book_round_trips_without_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connection.json");
        let saved = SavedConnection {
            address: "example.com".into(),
            nickname: "Alice".into(),
            password: "fixture-secret".into(),
            favorites: vec![SavedServer {
                address: "127.0.0.1".into(),
                nickname: "Bob".into(),
            }],
            recent: vec![SavedServer {
                address: "example.net".into(),
                nickname: "Alice".into(),
            }],
        };
        write(&path, &saved).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(value.get("password").is_none());
        assert_eq!(value["favorites"][0]["address"], "127.0.0.1");
        assert_eq!(value["recent"][0]["address"], "example.net");
    }
    #[test]
    fn generated_identity_round_trips() {
        let key = Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
        let id = identity(&key).unwrap();
        assert!(id == identity(&key).unwrap());
        let restored = litespeak_client::Identity::new_from_ts_str(&id).unwrap();
        assert!(id == litespeak_client::identity_to_ts_str(&restored));
    }
}
