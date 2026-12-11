//! Where the login state lives between restarts.
//!
//! The state is a credential: the token is a bearer credential for the music
//! account, and the device identity is what the upstream binds it to. The file
//! is written with mode 600 and never logged.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::kugou::{DeviceIdentity, LoginState};

/// The persisted state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredLogin {
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub userid: i64,
    #[serde(default)]
    pub guid: String,
    #[serde(default)]
    pub mid: String,
    #[serde(default)]
    pub dev: String,
    #[serde(default)]
    pub mac: String,
    /// When the token was last checked or renewed. The upstream token lasts
    /// about 30 days; refreshing it three days early avoids the window where
    /// a long-lived bot suddenly cannot play.
    #[serde(default)]
    pub checked_at: u64,
}

impl StoredLogin {
    pub fn from_state(state: &LoginState) -> StoredLogin {
        StoredLogin {
            token: state.token.clone(),
            userid: state.userid,
            guid: state.device.guid.clone(),
            mid: state.device.mid.clone(),
            dev: state.device.dev.clone(),
            mac: state.device.mac.clone(),
            checked_at: now_seconds(),
        }
    }

    pub fn to_state(&self) -> LoginState {
        LoginState {
            token: self.token.clone(),
            userid: self.userid,
            device: DeviceIdentity {
                guid: self.guid.clone(),
                mid: self.mid.clone(),
                dev: self.dev.clone(),
                mac: self.mac.clone(),
            },
        }
    }

    pub fn is_logged_in(&self) -> bool {
        !self.token.is_empty() && self.userid > 0
    }

    /// Whether the token should be renewed now.
    ///
    /// Three days before it expires, and at most once a minute: the upstream
    /// watches how often a client refreshes.
    pub fn refresh_due(&self, now: u64) -> bool {
        if !self.is_logged_in() {
            return false;
        }
        if now.saturating_sub(self.checked_at) < REFRESH_AFTER_SECONDS {
            return false;
        }
        now.saturating_sub(self.checked_at) >= REFRESH_ATTEMPT_GAP_SECONDS
    }

    /// Records that the token was checked, so the next refresh is a day away.
    pub fn note_checked(&mut self) {
        self.checked_at = now_seconds();
    }
}

/// The upstream token lasts about 30 days. Renewing three days early leaves
/// room for a failure and a retry.
pub const REFRESH_AFTER_SECONDS: u64 = 3 * 24 * 60 * 60;

/// The shortest gap between two renewal attempts. The upstream watches the
/// rate, so a failed retry must not turn into a loop.
pub const REFRESH_ATTEMPT_GAP_SECONDS: u64 = 60;

/// Reads the stored login. A missing file is an empty login, not an error.
pub fn load(path: &Path) -> Result<StoredLogin, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|error| format!("could not parse {}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(StoredLogin::default()),
        Err(error) => Err(format!("could not read {}: {error}", path.display())),
    }
}

/// Writes the stored login with mode 600.
pub fn save(path: &Path, login: &StoredLogin) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(login)
        .map_err(|error| format!("could not serialise the login: {error}"))?;
    fs::write(path, text)
        .map_err(|error| format!("could not write {}: {error}", path.display()))?;
    restrict(path)?;
    Ok(())
}

/// Removes the stored login.
pub fn forget(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("could not remove {}: {error}", path.display())),
    }
}

#[cfg(unix)]
fn restrict(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("could not protect {}: {error}", path.display()))
}

#[cfg(not(unix))]
fn restrict(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// The default location of the login file.
pub fn default_path() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local)
            .join("litespeak")
            .join("bot-login.json");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local/share/litespeak")
            .join("bot-login.json");
    }
    PathBuf::from("bot-login.json")
}

fn now_seconds() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_round_trips_through_the_state() {
        let state = LoginState {
            token: "token-1".to_string(),
            userid: 42,
            device: DeviceIdentity::from_guid("guid-1"),
        };
        let stored = StoredLogin::from_state(&state);
        let back = stored.to_state();
        assert_eq!(back.token, "token-1");
        assert_eq!(back.userid, 42);
        assert_eq!(back.device.guid, state.device.guid);
        assert_eq!(back.device.mid, state.device.mid);
    }

    #[test]
    fn a_fresh_login_is_not_due_for_a_refresh() {
        let stored = StoredLogin {
            token: "t".to_string(),
            userid: 1,
            checked_at: now_seconds(),
            ..StoredLogin::default()
        };
        assert!(!stored.refresh_due(now_seconds()));
    }

    #[test]
    fn an_old_login_is_due_for_a_refresh() {
        let stored = StoredLogin {
            token: "t".to_string(),
            userid: 1,
            checked_at: now_seconds() - REFRESH_AFTER_SECONDS - 1,
            ..StoredLogin::default()
        };
        assert!(stored.refresh_due(now_seconds()));
    }

    #[test]
    fn an_empty_login_is_never_due() {
        let stored = StoredLogin::default();
        assert!(!stored.refresh_due(now_seconds() + 10 * REFRESH_AFTER_SECONDS));
    }
}
