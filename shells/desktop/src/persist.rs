//! The last connection form values, kept beside the app's own data.
//!
//! The password is stored in the same 0600 file so the form can be refilled.
//! An unauthenticated identity is not stored: the myTeamSpeak sign-in will
//! supply that.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SavedConnection {
    pub(crate) address: String,
    pub(crate) nickname: String,
    pub(crate) password: String,
}

pub(crate) fn load() -> SavedConnection {
    let Some(path) = config_path() else {
        return SavedConnection::default();
    };
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(crate) fn save(connection: &SavedConnection) {
    let Some(path) = config_path() else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Some(bytes) = serde_json::to_vec_pretty(connection).ok() else {
        return;
    };
    let temp = path.with_extension("json.tmp");
    if fs::write(&temp, bytes).is_err() {
        return;
    }
    if fs::rename(&temp, &path).is_err() {
        let _ = fs::remove_file(&temp);
        return;
    }
    restrict_permissions(&path);
}

fn config_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("io.github", "Schallophy", "LiteSpeak")
        .map(|dirs| dirs.config_dir().join("connection.json"))
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}
