//! Member avatars: the server file, or the myTeamSpeak one.
//!
//! A TeamSpeak avatar is not a chat attachment. The client uploads a picture
//! to the server's root channel as `/avatar_<encoded uid>` and announces its
//! hash as `client_flag_avatar`; the encoded uid only arrives with
//! `clientinfo`, which is why a shell that wants pictures has to ask for that
//! first. The file itself comes down the same file-transfer path as any other.
//!
//! A client with no server picture may still have a myTeamSpeak one. The
//! server relays its file name, and only a signed-in account can turn that
//! name into a URL, so those are fetched on a worker thread and stored beside
//! the server pictures.
//!
//! Both caches are addressed by what the server announced: a picture that
//! changes arrives under a new name, so an old one is never shown in place of
//! the new one, and two members using the same picture share one file.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};

use litespeak_client::{AvatarSource, Snapshot};

/// How many requests one poll may start, for the server-file path.
///
/// A busy server has hundreds of members, and asking for all of them at once
/// turns opening a window into a burst of commands. Four per poll fills a
/// screen within a second and leaves the rest of the connection alone.
const REQUESTS_PER_POLL: usize = 4;

/// How many account avatars may be in flight at once.
///
/// Each one is a signed-URL exchange plus a download on its own thread. Two is
/// enough to keep the list filling while leaving the network to voice.
const MYTS_INFLIGHT: usize = 2;

/// The cache key for this client's own account picture.
///
/// The server never relays this client's own account avatar back to it, so
/// the picture comes from the account itself rather than from a member's
/// `client_myteamspeak_avatar`.
const OWN: &str = "own";

/// One finished account-avatar fetch: the cache key, and a path or a reason.
type MytsResult = (String, Result<PathBuf, String>);

/// The avatars of the members on one connection.
#[derive(Default)]
pub(crate) struct Avatars {
    /// Where the server pictures are kept. Empty means nowhere, and the
    /// placeholder stays: a test connection and a machine without a cache
    /// directory both end up here.
    dir: PathBuf,
    /// Where the account pictures are kept.
    myts_dir: PathBuf,
    /// Hash → the file on disk.
    ready: HashMap<String, PathBuf>,
    /// Sanitised myTeamSpeak file name → the file on disk.
    myts_ready: HashMap<String, PathBuf>,
    /// Hashes whose file was looked for, so a missing one is not `stat`ed on
    /// every poll.
    checked: HashSet<String>,
    myts_checked: HashSet<String>,
    /// The client ids whose `clientinfo` has been asked for.
    details_asked: HashSet<i32>,
    /// Downloads that are out: avatar file name → hash.
    pending: HashMap<String, String>,
    /// Hashes that cannot be fetched, with the reason. Kept for the life of
    /// the connection so a refusal does not become one request per poll.
    failed: HashMap<String, String>,
    /// Account avatars that could not be fetched, same idea.
    myts_failed: HashMap<String, String>,
    /// Account avatars a worker was started for.
    myts_requested: HashSet<String>,
    /// Account-avatar fetches running right now.
    myts_inflight: usize,
    /// Whether this client's own account picture has been asked for.
    own_requested: bool,
    /// Workers reporting back: created with the cache so a task never outlives
    /// the receiver it would report to.
    results: Option<(Sender<MytsResult>, Receiver<MytsResult>)>,
}

impl Avatars {
    pub(crate) fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let base = cache_dir();
        Self {
            myts_dir: base.join("myts"),
            dir: base,
            results: Some((tx, rx)),
            ..Self::default()
        }
    }

    /// The picture for a member: server file first, then myTeamSpeak.
    ///
    /// `hash` is `client_flag_avatar`, `my_teamspeak` the relayed account file
    /// name. Empty means the member has neither.
    pub(crate) fn picture(&self, hash: &str, my_teamspeak: &str) -> Option<&Path> {
        if !hash.is_empty()
            && let Some(path) = self.ready.get(&key(hash))
        {
            return Some(path);
        }
        if !my_teamspeak.is_empty()
            && let Some(path) = self.myts_ready.get(&myts_key(my_teamspeak))
        {
            return Some(path);
        }
        None
    }

    /// Asks for whatever the snapshot is missing, within this poll's budget.
    ///
    /// `source` is the signed-in account side, absent when nobody is signed
    /// in: account avatars cannot even be resolved without it. `exec` is the
    /// session's command entry point; it returns the error the shell produced,
    /// or an empty string when the command was sent.
    pub(crate) fn request(
        &mut self,
        snapshot: &Snapshot,
        source: Option<&AvatarSource>,
        own_id: Option<i32>,
        mut exec: impl FnMut(&str, &str) -> String,
    ) -> bool {
        let completed = self.collect_results();
        let cached = self.ready.len() + self.myts_ready.len();
        if self.dir.as_os_str().is_empty() {
            return completed;
        }

        let mut budget = REQUESTS_PER_POLL;
        for user in &snapshot.users {
            // The server picture is the one the official client shows, so a
            // member who has one never asks the account service.
            if !user.avatar_hash.is_empty() {
                if budget == 0 {
                    break;
                }
                self.request_server(user, &mut budget, &mut exec);
                continue;
            }

            self.request_account(user, source, own_id == Some(user.id));
        }
        completed || cached != self.ready.len() + self.myts_ready.len()
    }

    /// This client's own account picture, when it is on disk.
    pub(crate) fn own_picture(&self) -> Option<&Path> {
        self.myts_ready.get(OWN).map(PathBuf::as_path)
    }

    /// Starts the account pictures over for a sign-in.
    ///
    /// The own picture is the account's, so a different account must not keep
    /// the previous one, and a refusal recorded while signed out must not
    /// outlive the sign-in that could fix it.
    pub(crate) fn on_signed_in(&mut self) {
        self.myts_ready.remove(OWN);
        self.myts_failed.remove(OWN);
        self.myts_checked.remove(OWN);
        self.own_requested = false;
        self.myts_failed.clear();
        self.myts_requested.clear();
        let path = self.myts_dir.join(format!("{OWN}.img"));
        let _ = std::fs::remove_file(path);
    }

    fn request_server(
        &mut self,
        user: &litespeak_client::UserEntry,
        budget: &mut usize,
        exec: &mut impl FnMut(&str, &str) -> String,
    ) {
        let hash = key(&user.avatar_hash);
        if self.ready.contains_key(&hash) || self.failed.contains_key(&hash) {
            return;
        }

        // The file name needs the encoded uid, and that only comes with
        // `clientinfo`. Ask once; the answer lands in the next snapshot.
        if user.avatar_encoded_uid.is_empty() {
            if self.details_asked.insert(user.id) {
                *budget -= 1;
                let args = serde_json::json!({ "clientId": user.id }).to_string();
                let error = exec("client_info", &args);
                if !error.is_empty() {
                    self.failed.insert(hash, error);
                }
            }
            return;
        }

        let path = self.path_for(&hash);
        if self.checked.insert(hash.clone()) && path.is_file() {
            self.ready.insert(hash, path);
            return;
        }

        let name = format!("avatar_{}", user.avatar_encoded_uid);
        if self.pending.contains_key(&name) {
            return;
        }
        *budget -= 1;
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

    fn request_account(
        &mut self,
        user: &litespeak_client::UserEntry,
        source: Option<&AvatarSource>,
        own: bool,
    ) {
        // The own row has no relayed file name: the server does not send this
        // client its own account avatar. The account itself knows it.
        if own && user.my_teamspeak_avatar.is_empty() {
            self.request_own(source);
            return;
        }
        if user.my_teamspeak_avatar.is_empty() {
            return;
        }
        let key = myts_key(&user.my_teamspeak_avatar);
        if self.myts_ready.contains_key(&key) || self.myts_failed.contains_key(&key) {
            return;
        }

        // A file already on disk needs no login at all: a member's picture
        // that was fetched once is still their picture after signing out.
        let path = self.myts_dir.join(format!("{key}.img"));
        if self.myts_checked.insert(key.clone()) && path.is_file() {
            self.myts_ready.insert(key, path);
            return;
        }

        let Some(source) = source else {
            return;
        };
        if self.myts_inflight >= MYTS_INFLIGHT || !self.myts_requested.insert(key.clone()) {
            return;
        }
        let Some((sender, _)) = &self.results else {
            return;
        };
        self.myts_inflight += 1;
        let sender = sender.clone();
        let file_name = user.my_teamspeak_avatar.clone();
        let dir = self.myts_dir.clone();
        let source = source.clone();
        std::thread::spawn(move || fetch_account(source, file_name, key, dir, sender));
    }

    fn request_own(&mut self, source: Option<&AvatarSource>) {
        if self.myts_ready.contains_key(OWN) || self.myts_failed.contains_key(OWN) {
            return;
        }
        let path = self.myts_dir.join(format!("{OWN}.img"));
        if self.myts_checked.insert(OWN.to_string()) && path.is_file() {
            self.myts_ready.insert(OWN.to_string(), path);
            return;
        }
        let Some(source) = source else {
            return;
        };
        if self.own_requested || self.myts_inflight >= MYTS_INFLIGHT {
            return;
        }
        let Some((sender, _)) = &self.results else {
            return;
        };
        self.own_requested = true;
        self.myts_inflight += 1;
        let sender = sender.clone();
        let dir = self.myts_dir.clone();
        let source = source.clone();
        std::thread::spawn(move || fetch_own(source, dir, sender));
    }

    /// Picks up what the workers finished since the last poll.
    fn collect_results(&mut self) -> bool {
        let Some((_, receiver)) = &self.results else {
            return false;
        };
        let mut changed = false;
        while let Ok((key, outcome)) = receiver.try_recv() {
            self.myts_inflight = self.myts_inflight.saturating_sub(1);
            match outcome {
                Ok(path) => {
                    self.myts_ready.insert(key, path);
                    changed = true;
                }
                Err(reason) => {
                    self.myts_failed.insert(key, reason);
                }
            }
        }
        changed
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

/// Writes through a unique temporary file so two tabs can cache the same image.
fn cache_account_picture(dir: &Path, key: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let path = dir.join(format!("{key}.img"));
    let written = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(bytes)?;
        temp.persist(&path)?;
        Ok(())
    })();
    written
        .map(|()| path)
        .map_err(|error| format!("cannot store the avatar: {error}"))
}

/// Fetches one account avatar and stores its bytes, on the calling thread.
fn fetch_account(
    source: AvatarSource,
    file_name: String,
    key: String,
    dir: PathBuf,
    sender: Sender<MytsResult>,
) {
    let outcome = match source.by_file(&file_name) {
        Ok(Some(avatar)) => cache_account_picture(&dir, &key, &avatar.bytes),
        Ok(None) => Err("the account service has no picture for it".to_string()),
        Err(e) => Err(e.message),
    };
    let _ = sender.send((key, outcome));
}

/// Fetches this client's own account avatar, on the calling thread.
fn fetch_own(source: AvatarSource, dir: PathBuf, sender: Sender<MytsResult>) {
    let outcome = match source.own() {
        Ok(Some(avatar)) => cache_account_picture(&dir, OWN, &avatar.bytes),
        Ok(None) => Err("the account has no picture".to_string()),
        Err(e) => Err(e.message),
    };
    let _ = sender.send((OWN.to_string(), outcome));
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

/// The same for a myTeamSpeak file name.
fn myts_key(file_name: &str) -> String {
    key(file_name.trim())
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
            myts_dir: dir.join("myts"),
            ..Avatars::default()
        };
        (avatars, dir)
    }

    fn snapshot(id: i32, hash: &str, encoded: &str) -> Snapshot {
        snapshot_with(id, hash, encoded, "")
    }

    fn snapshot_with(id: i32, hash: &str, encoded: &str, my_teamspeak: &str) -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.users.push(UserEntry {
            id,
            nickname: "Alice".to_string(),
            avatar_hash: hash.to_string(),
            avatar_encoded_uid: encoded.to_string(),
            my_teamspeak_avatar: my_teamspeak.to_string(),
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
        assert_eq!(avatars.picture("abc123", ""), Some(file.as_path()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_from_elsewhere_is_not_ours() {
        let (mut avatars, dir) = cache();
        let other = std::env::temp_dir().join("litespeak-not-an-avatar.img");
        fs::write(&other, b"x").expect("write");
        avatars.finished(&other.to_string_lossy());
        assert_eq!(avatars.picture("litespeak-not-an-avatar", ""), None);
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
        avatars.request(&without_name, None, None, |name, args| {
            record(name, args, &mut calls)
        });
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "client_info");

        // A second poll must not ask again; the answer may still be in flight.
        avatars.request(&without_name, None, None, |name, args| {
            record(name, args, &mut calls)
        });
        assert_eq!(calls.len(), 1, "clientinfo was asked twice");

        // The details arrived: now the file is what is missing.
        let with_name = snapshot(1, "abc123", "a..p");
        avatars.request(&with_name, None, None, |name, args| {
            record(name, args, &mut calls)
        });
        let (name, args) = calls.last().expect("a request");
        assert_eq!(name, "download");
        assert!(args.contains("/avatar_a..p"), "{args}");

        // And not twice.
        avatars.request(&with_name, None, None, |name, args| {
            record(name, args, &mut calls)
        });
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
        avatars.request(&snapshot(1, "abc123", "a..p"), None, None, |_, _| {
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
        avatars.request(&snapshot(1, "abc123", "a..p"), None, None, |_, _| {
            calls += 1;
            String::new()
        });
        assert_eq!(calls, 0);
        assert!(avatars.picture("abc123", "").is_some());
        let _ = fs::remove_dir_all(dir);
    }

    /// An account picture already on disk is drawn without a login: it was
    /// fetched once and does not stop being the member's picture.
    #[test]
    fn a_cached_account_picture_needs_no_login() {
        let (mut avatars, dir) = cache();
        fs::create_dir_all(&avatars.myts_dir).expect("a cache directory");
        let file = avatars.myts_dir.join(format!("{}.img", myts_key("a..p")));
        fs::write(&file, b"picture").expect("write");

        let mut calls = 0;
        avatars.request(&snapshot_with(1, "", "", "a..p"), None, None, |_, _| {
            calls += 1;
            String::new()
        });
        assert_eq!(calls, 0);
        assert_eq!(avatars.picture("", "a..p"), Some(file.as_path()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_account_worker_requests_a_redraw_when_its_picture_arrives() {
        let (mut avatars, dir) = cache();
        let (tx, rx) = std::sync::mpsc::channel();
        avatars.results = Some((tx.clone(), rx));
        let reference = "avatar-alice";
        let key = myts_key(reference);
        let path = cache_account_picture(&avatars.myts_dir, &key, b"picture").unwrap();
        tx.send((key, Ok(path.clone()))).unwrap();

        let snapshot = snapshot_with(1, "", "", reference);
        assert!(avatars.request(&snapshot, None, None, |_, _| unreachable!()));
        assert_eq!(avatars.picture("", "avatar-alice"), Some(path.as_path()));
        assert!(!avatars.request(&snapshot, None, None, |_, _| unreachable!()));
        let _ = fs::remove_dir_all(dir);
    }

    /// This client's own account picture: the server never relays it back, so
    /// it comes from the account and is cached under its own name.
    #[test]
    fn the_own_picture_is_found_on_disk() {
        let (mut avatars, dir) = cache();
        fs::create_dir_all(&avatars.myts_dir).expect("a cache directory");
        let file = avatars.myts_dir.join(format!("{OWN}.img"));
        fs::write(&file, b"picture").expect("write");

        avatars.request(&snapshot_with(1, "", "", ""), None, Some(1), |_, _| {
            String::new()
        });
        assert_eq!(avatars.own_picture(), Some(file.as_path()));
        let _ = fs::remove_dir_all(dir);
    }

    /// The server picture is the one the official client shows, so it wins
    /// over an account picture even when both are available.
    #[test]
    fn the_server_picture_wins_over_the_account_one() {
        let (mut avatars, dir) = cache();
        let server = dir.join("abc123.img");
        fs::write(&server, b"server").expect("write");
        avatars.finished(&server.to_string_lossy());

        fs::create_dir_all(&avatars.myts_dir).expect("a cache directory");
        fs::write(
            avatars.myts_dir.join(format!("{}.img", myts_key("a..p"))),
            b"account",
        )
        .expect("write");
        avatars.request(
            &snapshot_with(1, "abc123", "a..p", "a..p"),
            None,
            None,
            |_, _| String::new(),
        );

        let picture = avatars.picture("abc123", "a..p").expect("a picture");
        assert_eq!(picture, server.as_path());
        let _ = fs::remove_dir_all(dir);
    }
}
