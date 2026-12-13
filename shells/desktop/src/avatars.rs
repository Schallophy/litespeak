//! Member avatars, fetched from the server as files.
//!
//! A TeamSpeak avatar is not a chat attachment. The client uploads a picture
//! to the server's root channel as `/avatar_<encoded uid>` and announces its
//! hash as `client_flag_avatar`; the encoded uid only arrives with
//! `clientinfo`, which is why a shell that wants pictures has to ask for that
//! first. The file itself comes down the same file-transfer path as any other
//! file.
//!
//! The cache is addressed by the announced hash: an avatar that changes
//! arrives under a new name, so an old picture is never shown in place of the
//! new one, and two members using the same picture share one file.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use litespeak_client::Snapshot;

/// How many requests one poll may start.
///
/// A busy server has hundreds of members, and asking for all of them at once
/// turns opening a window into a burst of commands. Four per poll fills a
/// screen within a second and leaves the rest of the connection alone.
const REQUESTS_PER_POLL: usize = 4;

/// The avatars of the members on one connection.
#[derive(Debug, Default)]
pub(crate) struct Avatars {
    /// Where the pictures are kept. Empty means nowhere, and the placeholder
    /// stays: a test connection and a machine without a cache directory both
    /// end up here.
    dir: PathBuf,
    /// Hash → the file on disk.
    ready: HashMap<String, PathBuf>,
    /// Hashes whose file was looked for, so a missing one is not `stat`ed on
    /// every poll.
    checked: HashSet<String>,
    /// The client ids whose `clientinfo` has been asked for.
    details_asked: HashSet<i32>,
    /// Downloads that are out: avatar file name → hash.
    pending: HashMap<String, String>,
    /// Hashes that cannot be fetched, with the reason. Kept for the life of
    /// the connection so a refusal does not become one request per poll.
    failed: HashMap<String, String>,
}

impl Avatars {
    pub(crate) fn new() -> Self {
        Self {
            dir: cache_dir(),
            ..Self::default()
        }
    }

    /// The picture for an avatar hash, when it is on disk.
    pub(crate) fn picture(&self, hash: &str) -> Option<&Path> {
        self.ready.get(&key(hash)).map(PathBuf::as_path)
    }

    /// Asks for whatever the snapshot is missing, within this poll's budget.
    ///
    /// `exec` is the session's command entry point; it returns the error the
    /// shell produced, or an empty string when the command was sent.
    pub(crate) fn request(
        &mut self,
        snapshot: &Snapshot,
        mut exec: impl FnMut(&str, &str) -> String,
    ) {
        if self.dir.as_os_str().is_empty() {
            return;
        }

        let mut budget = REQUESTS_PER_POLL;
        for user in &snapshot.users {
            if budget == 0 {
                break;
            }
            if user.avatar_hash.is_empty() {
                continue;
            }
            let hash = key(&user.avatar_hash);
            if self.ready.contains_key(&hash) || self.failed.contains_key(&hash) {
                continue;
            }

            // The file name needs the encoded uid, and that only comes with
            // `clientinfo`. Ask once; the answer lands in the next snapshot.
            if user.avatar_encoded_uid.is_empty() {
                if self.details_asked.insert(user.id) {
                    budget -= 1;
                    let args = serde_json::json!({ "clientId": user.id }).to_string();
                    let error = exec("client_info", &args);
                    if !error.is_empty() {
                        self.failed.insert(hash, error);
                    }
                }
                continue;
            }

            let path = self.path_for(&hash);
            if self.checked.insert(hash.clone()) && path.is_file() {
                self.ready.insert(hash, path);
                continue;
            }

            let name = format!("avatar_{}", user.avatar_encoded_uid);
            if self.pending.contains_key(&name) {
                continue;
            }
            budget -= 1;
            let args = serde_json::json!({
                "channelId": 0,
                "path": format!("/{name}"),
                "local": path.to_string_lossy(),
            })
            .to_string();
            let error = exec("download", &args);
            if error.is_empty() {
                self.pending.insert(name, hash);
            } else {
                self.failed.insert(hash, error);
            }
        }
    }

    /// A transfer finished. If the file is one of ours, the picture is ready.
    pub(crate) fn finished(&mut self, local: &str) {
        let path = Path::new(local);
        if path.parent() != Some(self.dir.as_path()) || !path.is_file() {
            return;
        }
        let Some(hash) = path.file_stem().and_then(|stem| stem.to_str()) else {
            return;
        };
        let hash = hash.to_string();
        self.ready.insert(hash.clone(), path.to_path_buf());
        self.pending.retain(|_, value| value != &hash);
    }

    /// A transfer failed. Returns whether it was an avatar this cache asked
    /// for, so the caller can keep other transfers for their own handler.
    pub(crate) fn failed(&mut self, name: &str, message: &str) -> bool {
        let Some(hash) = self.pending.remove(name) else {
            return false;
        };
        self.failed.insert(hash, message.to_string());
        true
    }

    fn path_for(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.img"))
    }
}

/// A hash as a file name.
///
/// `client_flag_avatar` is a hash, not a path component: it can carry `/` or
/// `=`. Only letters and digits are kept, which is enough to tell two pictures
/// apart and makes it impossible for a hash to name a file outside the cache.
fn key(hash: &str) -> String {
    hash.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn cache_dir() -> PathBuf {
    directories::ProjectDirs::from("io.github", "Schallophy", "LiteSpeak")
        .map(|dirs| dirs.cache_dir().join("avatars"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use litespeak_client::UserEntry;
    use std::fs;

    fn cache() -> (Avatars, PathBuf) {
        // One directory per test: the cases run in parallel, and a shared
        // cache let one test delete a file another was about to find.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("litespeak-avatars-{}-{unique}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a temp directory");
        let avatars = Avatars {
            dir: dir.clone(),
            ..Avatars::default()
        };
        (avatars, dir)
    }

    fn snapshot(id: i32, hash: &str, encoded: &str) -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.users.push(UserEntry {
            id,
            nickname: "Alice".to_string(),
            avatar_hash: hash.to_string(),
            avatar_encoded_uid: encoded.to_string(),
            ..UserEntry::default()
        });
        snapshot
    }

    #[test]
    fn a_hash_is_only_ever_a_file_name() {
        let (avatars, dir) = cache();
        let path = avatars.path_for(&key("ab/cd="));
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert_eq!(
            path.file_stem().and_then(|stem| stem.to_str()),
            Some("ab_cd_")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_downloaded_file_becomes_the_picture() {
        let (mut avatars, dir) = cache();
        let file = dir.join("abc123.img");
        fs::write(&file, b"picture").expect("write");
        avatars.finished(&file.to_string_lossy());
        assert_eq!(avatars.picture("abc123"), Some(file.as_path()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_from_elsewhere_is_not_ours() {
        let (mut avatars, dir) = cache();
        let other = std::env::temp_dir().join("litespeak-not-an-avatar.img");
        fs::write(&other, b"x").expect("write");
        avatars.finished(&other.to_string_lossy());
        assert_eq!(avatars.picture("litespeak-not-an-avatar"), None);
        let _ = fs::remove_dir_all(dir);
    }

    /// The details are asked for once, and the file only after they arrive.
    #[test]
    fn the_details_are_asked_for_once_and_then_the_file() {
        let (mut avatars, dir) = cache();
        let mut calls: Vec<(String, String)> = Vec::new();
        let record = |name: &str, args: &str, calls: &mut Vec<(String, String)>| {
            calls.push((name.to_string(), args.to_string()));
            String::new()
        };

        let without_name = snapshot(1, "abc123", "");
        avatars.request(&without_name, |name, args| record(name, args, &mut calls));
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "client_info");

        // A second poll must not ask again; the answer may still be in flight.
        avatars.request(&without_name, |name, args| record(name, args, &mut calls));
        assert_eq!(calls.len(), 1, "clientinfo was asked twice");

        // The details arrived: now the file is what is missing.
        let with_name = snapshot(1, "abc123", "a..p");
        avatars.request(&with_name, |name, args| record(name, args, &mut calls));
        let (name, args) = calls.last().expect("a request");
        assert_eq!(name, "download");
        assert!(args.contains("/avatar_a..p"), "{args}");

        // And not twice.
        avatars.request(&with_name, |name, args| record(name, args, &mut calls));
        assert_eq!(calls.len(), 2, "the same file was requested twice");
        let _ = fs::remove_dir_all(dir);
    }

    /// A refusal is remembered: the file is not asked for on every poll.
    #[test]
    fn a_refused_avatar_is_not_asked_for_again() {
        let (mut avatars, dir) = cache();
        avatars
            .pending
            .insert("avatar_a..p".to_string(), key("abc123"));
        assert!(avatars.failed("avatar_a..p", "no download power"));

        let mut calls = 0;
        avatars.request(&snapshot(1, "abc123", "a..p"), |_, _| {
            calls += 1;
            String::new()
        });
        assert_eq!(calls, 0, "a refused avatar was requested again");
        let _ = fs::remove_dir_all(dir);
    }

    /// A file already in the cache is used without a request.
    #[test]
    fn a_cached_file_is_ready_without_asking() {
        let (mut avatars, dir) = cache();
        fs::write(dir.join("abc123.img"), b"picture").expect("write");

        let mut calls = 0;
        avatars.request(&snapshot(1, "abc123", "a..p"), |_, _| {
            calls += 1;
            String::new()
        });
        assert_eq!(calls, 0);
        assert!(avatars.picture("abc123").is_some());
        let _ = fs::remove_dir_all(dir);
    }
}
