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
//! Server hashes and cloud file names key the immutable pictures. When a
//! member only announces their account ID, we keep the last known picture on
//! disk and refresh it in the background after it ages out.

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
const ACCOUNT_CACHE_AGE: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// One finished account-avatar fetch: the cache key, and a path or a reason.
type MytsResult = (String, Result<Option<PathBuf>, String>);

enum AccountAvatar<'a> {
    File(&'a str),
    Peer(&'a str),
}

impl AccountAvatar<'_> {
    fn key(&self) -> String {
        match self {
            Self::File(name) => myts_key(name),
            Self::Peer(id) => format!("account-{}", key(id)),
        }
    }
}

struct PendingServerAvatar {
    hash: String,
    temp: tempfile::TempPath,
}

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
    /// Account-ID lookups whose cached image can be displayed while it refreshes.
    peer_refresh: HashSet<String>,
    refreshed_pictures: Vec<PathBuf>,
    /// The client ids whose `clientinfo` has been asked for.
    details_asked: HashSet<i32>,
    /// In-flight avatars have private files until the full download completes.
    pending: HashMap<String, PendingServerAvatar>,
    /// Hashes that cannot be fetched, with the reason. Kept for the life of
    /// the connection so a refusal does not become one request per poll.
    failed: HashMap<String, String>,
    /// Account avatars that could not be fetched, same idea.
    myts_failed: HashMap<String, String>,
    /// Account avatars a worker was started for.
    myts_requested: HashSet<String>,
    /// Account-avatar fetches running right now.
    myts_inflight: usize,
    /// The cache key of the currently signed-in account's own picture.
    own_key: Option<String>,
    /// Last on-disk photo for that account, usable while a fresh one is fetched.
    cached_own: Option<PathBuf>,
    /// Workers reporting back: created with the cache so a task never outlives
    /// the receiver it would report to.
    results: Option<(Sender<MytsResult>, Receiver<MytsResult>)>,
}

/// A single automatic upload attempt scoped to a voice connection.
pub(crate) enum AvatarUpload {
    Disabled,
    Waiting,
    Checking(i32),
    Ready(String),
    Sending {
        name: String,
        hash: String,
        _file: tempfile::NamedTempFile,
    },
}

impl AvatarUpload {
    pub(crate) fn new(enabled: bool) -> Self {
        if enabled {
            Self::Waiting
        } else {
            Self::Disabled
        }
    }

    pub(crate) fn poll(
        &mut self,
        snapshot: &Snapshot,
        avatars: &Avatars,
        session: &litespeak_client::Session,
    ) {
        if !matches!(self, Self::Waiting | Self::Ready(_)) {
            return;
        }
        let Some(own) = snapshot
            .users
            .iter()
            .find(|user| Some(user.id) == snapshot.own_client_id)
        else {
            return;
        };
        if !own.avatar_hash.is_empty() {
            *self = Self::Disabled;
            return;
        }
        let Some(picture) = avatars
            .picture("", &own.my_teamspeak_avatar)
            .or_else(|| avatars.fresh_own_picture())
        else {
            return;
        };
        if matches!(self, Self::Waiting) {
            let args = serde_json::json!({ "clientId": own.id });
            if session.exec("client_info", &args.to_string()).is_empty() {
                *self = Self::Checking(own.id);
            } else {
                *self = Self::Disabled;
            }
            return;
        }
        let Self::Ready(name) = std::mem::replace(self, Self::Disabled) else {
            return;
        };
        let Some((file, hash)) = prepare_avatar_upload(picture) else {
            return;
        };
        let args = serde_json::json!({
            "channelId": 0,
            "path": format!("/{name}"),
            "local": file.path(),
            "overwrite": false,
        });
        if session.exec("upload", &args.to_string()).is_empty() {
            *self = Self::Sending {
                name,
                hash,
                _file: file,
            };
        }
    }

    pub(crate) fn checked(&mut self, id: i32, hash: &str, encoded_uid: &str) {
        if matches!(self, Self::Checking(own_id) if *own_id == id) {
            *self = if hash.is_empty() {
                upload_avatar_name(encoded_uid).map_or(Self::Disabled, Self::Ready)
            } else {
                Self::Disabled
            };
        }
    }

    /// Publishes the server avatar hash only for our completed upload.
    pub(crate) fn finished(&mut self, name: &str) -> Option<String> {
        if let Self::Sending { name: expected, .. } = self
            && expected == name
            && let Self::Sending { hash, .. } = std::mem::replace(self, Self::Disabled)
        {
            return Some(hash);
        }
        None
    }

    pub(crate) fn failed(&mut self, name: &str) {
        if matches!(self, Self::Sending { name: expected, .. } if expected == name) {
            *self = Self::Disabled;
        }
    }
}

fn upload_avatar_name(encoded_uid: &str) -> Option<String> {
    (matches!(encoded_uid.len(), 40 | 64)
        && encoded_uid
            .bytes()
            .all(|byte| (b'a'..=b'p').contains(&byte)))
    .then(|| format!("avatar_{encoded_uid}"))
}

fn prepare_avatar_upload(picture: &Path) -> Option<(tempfile::NamedTempFile, String)> {
    use std::io::Read as _;

    // Use the stock file-size ceiling and the common TeamSpeak image formats.
    const MAX: u64 = 200_000;
    let mut bytes = Vec::new();
    std::fs::File::open(picture)
        .ok()?
        .take(MAX + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX
        || !(bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            || bytes.starts_with(b"\xff\xd8\xff")
            || bytes.starts_with(b"GIF87a")
            || bytes.starts_with(b"GIF89a"))
    {
        return None;
    }
    let mut file = tempfile::NamedTempFile::new().ok()?;
    file.write_all(&bytes).ok()?;
    // This is the TeamSpeak wire fingerprint, not an integrity decision.
    let hash = format!("{:x}", md5::compute(&bytes));
    Some((file, hash))
}

impl Avatars {
    pub(crate) fn new(source: Option<&AvatarSource>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let base = cache_dir();
        let mut avatars = Self {
            myts_dir: base.join("myts"),
            dir: base,
            results: Some((tx, rx)),
            ..Self::default()
        };
        if !avatars.dir.as_os_str().is_empty() {
            avatars.prepare_own_picture(source);
        }
        avatars
    }

    fn select_owner(&mut self, owner: Option<&str>) -> bool {
        let own_key = owner.map(|id| format!("own-{}", key(id)));
        if self.own_key == own_key {
            return false;
        }
        self.cached_own = own_key
            .as_ref()
            .map(|key| self.myts_dir.join(format!("{key}.img")))
            .filter(|path| path.is_file());
        self.own_key = own_key;
        true
    }

    fn prepare_own_picture(&mut self, source: Option<&AvatarSource>) -> bool {
        let owner = source.and_then(AvatarSource::account_uuid);
        let changed = self.select_owner(owner.as_deref());
        if let (Some(source), Some(owner)) = (source, owner.as_deref()) {
            self.request_own(source, owner);
        }
        changed
    }

    /// Fetches the account's own picture without a server connection.
    pub(crate) fn poll_own(&mut self, source: Option<&AvatarSource>) -> bool {
        let completed = self.collect_results();
        if self.dir.as_os_str().is_empty() {
            return completed;
        }
        self.prepare_own_picture(source) || completed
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

    pub(crate) fn member_picture(
        &self,
        hash: &str,
        my_teamspeak: &str,
        account_id: &str,
    ) -> Option<&Path> {
        self.picture(hash, my_teamspeak).or_else(|| {
            if account_id.is_empty() {
                return None;
            }
            self.myts_ready
                .get(&AccountAvatar::Peer(account_id).key())
                .map(PathBuf::as_path)
        })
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
        let owner_changed = self.poll_own(source);
        if self.dir.as_os_str().is_empty() {
            return owner_changed;
        }
        let cached = self.ready.len() + self.myts_ready.len();

        let mut budget = REQUESTS_PER_POLL;
        for user in &snapshot.users {
            // The server picture is the one the official client shows, so a
            // member who has one never asks the account service.
            if !user.avatar_hash.is_empty() {
                self.request_server(user, &mut budget, &mut exec);
                continue;
            }

            self.request_account(user, source, own_id == Some(user.id));
        }
        owner_changed || cached != self.ready.len() + self.myts_ready.len()
    }

    /// This client's own account picture, when it is on disk.
    pub(crate) fn own_picture(&self) -> Option<&Path> {
        self.fresh_own_picture().or(self.cached_own.as_deref())
    }

    fn fresh_own_picture(&self) -> Option<&Path> {
        self.myts_ready
            .get(self.own_key.as_ref()?)
            .map(PathBuf::as_path)
    }

    /// Starts the account pictures over for a sign-in.
    ///
    /// The own picture is the account's, so a different account must not keep
    /// the previous one, and a refusal recorded while signed out must not
    /// outlive the sign-in that could fix it.
    pub(crate) fn on_signed_in(&mut self) {
        if let Some(key) = self.own_key.as_ref() {
            self.myts_ready.remove(key);
            self.myts_checked.remove(key);
        }
        self.myts_failed.clear();
        self.myts_requested.clear();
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

        let path = self.path_for(&hash);
        if self.checked.insert(hash.clone()) && path.is_file() {
            self.ready.insert(hash, path);
            return;
        }

        if *budget == 0 {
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

        let name = format!("avatar_{}", user.avatar_encoded_uid);
        if self.pending.contains_key(&name) {
            return;
        }
        let temp = match std::fs::create_dir_all(&self.dir)
            .and_then(|()| tempfile::NamedTempFile::new_in(&self.dir))
        {
            Ok(file) => file.into_temp_path(),
            Err(error) => {
                self.failed.insert(hash, error.to_string());
                return;
            }
        };
        *budget -= 1;
        let args = serde_json::json!({
            "channelId": 0,
            "path": format!("/{name}"),
            "local": temp.to_string_lossy(),
        })
        .to_string();
        let error = exec("download", &args);
        if error.is_empty() {
            self.pending
                .insert(name, PendingServerAvatar { hash, temp });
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
        let file = AccountAvatar::File(&user.my_teamspeak_avatar);
        let request = if !user.my_teamspeak_avatar.is_empty()
            && !self.myts_failed.contains_key(&file.key())
        {
            file
        } else if own {
            return;
        } else if !user.my_teamspeak_id.is_empty() {
            AccountAvatar::Peer(&user.my_teamspeak_id)
        } else {
            return;
        };
        let key = request.key();
        let by_account = matches!(request, AccountAvatar::Peer(_));
        self.load_member_cache(&key, by_account);
        if self.myts_failed.contains_key(&key)
            || (self.myts_ready.contains_key(&key) && !self.peer_refresh.contains(&key))
        {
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
        let file = user.my_teamspeak_avatar.clone();
        let account = user.my_teamspeak_id.clone();
        let dir = self.myts_dir.clone();
        let source = source.clone();
        std::thread::spawn(move || {
            let result = if by_account {
                source.by_myts_id(&account)
            } else {
                source.by_file(&file)
            };
            let outcome = match result {
                Ok(Some(avatar)) => cache_account_picture(&dir, &key, &avatar.bytes).map(Some),
                Ok(None) => Ok(None),
                Err(e) => Err(e.message),
            };
            let _ = sender.send((key, outcome));
        });
    }

    fn load_member_cache(&mut self, key: &str, by_account: bool) {
        if !self.myts_checked.insert(key.to_owned()) {
            return;
        }
        let path = self.myts_dir.join(format!("{key}.img"));
        if path.is_file() {
            if by_account && !account_cache_is_fresh(&path) {
                self.peer_refresh.insert(key.to_owned());
            }
            self.myts_ready.insert(key.to_owned(), path);
        }
    }

    fn load_own_cache(&mut self, key: &str) -> bool {
        let path = self.myts_dir.join(format!("{key}.img"));
        if self.myts_checked.insert(key.to_owned()) && account_cache_is_fresh(&path) {
            self.myts_ready.insert(key.to_owned(), path);
            return true;
        }
        false
    }

    fn request_own(&mut self, source: &AvatarSource, owner: &str) {
        let Some(key) = self.own_key.clone() else {
            return;
        };
        if self.myts_ready.contains_key(&key)
            || self.myts_failed.contains_key(&key)
            || self.load_own_cache(&key)
            || self.myts_inflight >= MYTS_INFLIGHT
            || !self.myts_requested.insert(key.clone())
        {
            return;
        }
        let Some((sender, _)) = &self.results else {
            return;
        };
        self.myts_inflight += 1;
        let sender = sender.clone();
        let dir = self.myts_dir.clone();
        let source = source.clone();
        let owner = owner.to_owned();
        std::thread::spawn(move || {
            let outcome = match source.own_for_account(&owner) {
                Ok(Some(avatar)) => cache_account_picture(&dir, &key, &avatar.bytes).map(Some),
                Ok(None) => Ok(None),
                Err(e) => Err(e.message),
            };
            let _ = sender.send((key, outcome));
        });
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
                Ok(Some(path)) => {
                    if self.peer_refresh.remove(&key) || self.cached_own.as_ref() == Some(&path) {
                        self.refreshed_pictures.push(path.clone());
                    }
                    self.myts_ready.insert(key, path);
                    changed = true;
                }
                Ok(None) => {
                    self.peer_refresh.remove(&key);
                    changed |= self.myts_ready.remove(&key).is_some();
                    if self.own_key.as_deref() == Some(key.as_str()) {
                        changed |= self.cached_own.take().is_some();
                    }
                    let path = self.myts_dir.join(format!("{key}.img"));
                    if !account_cache_is_fresh(&path) {
                        let _ = std::fs::remove_file(path);
                    }
                    self.myts_failed
                        .insert(key, "the account service has no picture for it".into());
                }
                Err(reason) => {
                    self.myts_failed.insert(key, reason);
                }
            }
        }
        changed
    }

    pub(crate) fn invalidate_refreshed_pictures(&mut self, cx: &mut gpui::App) {
        for path in self.refreshed_pictures.drain(..) {
            gpui::ImageSource::from(path).remove_asset(cx);
        }
    }

    /// A transfer finished. If the file is one of ours, the picture is ready.
    pub(crate) fn finished(&mut self, local: &str) {
        let Some(name) = self
            .pending
            .iter()
            .find_map(|(name, item)| (&*item.temp == Path::new(local)).then(|| name.clone()))
        else {
            return;
        };
        let Some(PendingServerAvatar { hash, temp }) = self.pending.remove(&name) else {
            return;
        };
        let path = self.path_for(&hash);
        match temp.persist(&path) {
            Ok(()) => {
                self.ready.insert(hash, path);
            }
            Err(error) => {
                self.failed.insert(hash, error.to_string());
            }
        }
    }

    /// A transfer failed. Returns whether it was an avatar this cache asked
    /// for, so the caller can keep other transfers for their own handler.
    pub(crate) fn failed(&mut self, name: &str, message: &str) -> bool {
        let Some(pending) = self.pending.remove(name) else {
            return false;
        };
        self.failed.insert(pending.hash, message.to_string());
        true
    }

    fn path_for(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.img"))
    }
}

fn account_cache_is_fresh(path: &Path) -> bool {
    path.metadata()
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age < ACCOUNT_CACHE_AGE))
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
    fn auto_upload_requires_the_own_reply_and_an_empty_server_avatar() {
        let uid = "a".repeat(40);
        let mut disabled = AvatarUpload::new(false);
        disabled.checked(1, "", &uid);
        assert!(matches!(disabled, AvatarUpload::Disabled));

        let mut upload = AvatarUpload::Checking(1);
        upload.checked(2, "", &uid);
        assert!(matches!(upload, AvatarUpload::Checking(1)));
        upload.checked(1, "existing", &uid);
        assert!(matches!(upload, AvatarUpload::Disabled));

        let mut upload = AvatarUpload::Checking(1);
        upload.checked(1, "", &uid);
        assert!(matches!(upload, AvatarUpload::Ready(name) if name == format!("avatar_{uid}")));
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
        let mut local = String::new();
        avatars.request(&snapshot(1, "abc123", "a..p"), None, None, |name, args| {
            assert_eq!(name, "download");
            let args: serde_json::Value = serde_json::from_str(args).unwrap();
            local = args["local"].as_str().unwrap().to_owned();
            String::new()
        });
        fs::write(&local, b"picture").unwrap();
        assert!(!file.exists(), "a partial transfer must not be cached");
        avatars.finished(&local);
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
        avatars.request(&snapshot(1, "abc123", "a..p"), None, None, |_, _| {
            String::new()
        });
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
        avatars.request(&snapshot(1, "abc123", ""), None, None, |_, _| {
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
        tx.send((key, Ok(Some(path.clone())))).unwrap();

        let snapshot = snapshot_with(1, "", "", reference);
        assert!(avatars.request(&snapshot, None, None, |_, _| unreachable!()));
        assert_eq!(avatars.picture("", "avatar-alice"), Some(path.as_path()));
        assert!(!avatars.request(&snapshot, None, None, |_, _| unreachable!()));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_peer_without_a_file_reference_displays_its_own_account_picture() {
        let (mut avatars, dir) = cache();
        let (tx, rx) = std::sync::mpsc::channel();
        avatars.results = Some((tx.clone(), rx));
        let mut snapshot = snapshot(2, "", "");
        snapshot.users[0].my_teamspeak_id = "peer-account".into();
        let account = &snapshot.users[0].my_teamspeak_id;
        let key = AccountAvatar::Peer(account).key();
        let image = cache_account_picture(&avatars.myts_dir, &key, b"peer-picture").unwrap();
        tx.send((key, Ok(Some(image.clone())))).unwrap();

        assert!(avatars.request(&snapshot, None, Some(1), |_, _| unreachable!()));
        assert_eq!(
            avatars.member_picture("", "", account),
            Some(image.as_path())
        );
        assert_eq!(avatars.member_picture("", "", "another-account"), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cached_peer_pictures_are_visible_on_the_first_poll_even_if_stale() {
        let (mut avatars, dir) = cache();
        let mut snapshot = snapshot(2, "", "");
        snapshot.users[0].my_teamspeak_id = "peer-account".into();
        let key = AccountAvatar::Peer("peer-account").key();
        let path = cache_account_picture(&avatars.myts_dir, &key, b"cached picture").unwrap();
        let old = std::time::SystemTime::now() - ACCOUNT_CACHE_AGE * 2;
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(old))
            .unwrap();

        assert!(avatars.request(&snapshot, None, None, |_, _| unreachable!()));
        assert_eq!(
            avatars.member_picture("", "", "peer-account"),
            Some(path.as_path())
        );
        assert!(avatars.peer_refresh.contains(&key));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cache_hits_after_the_network_budget_are_visible_on_the_first_poll() {
        let (mut avatars, dir) = cache();
        let mut snapshot = Snapshot::default();
        for id in 1..=REQUESTS_PER_POLL as i32 {
            snapshot
                .users
                .extend(self::snapshot(id, &format!("uncached{id}"), "").users);
        }
        snapshot
            .users
            .extend(self::snapshot(10, "cached", "").users);
        let path = dir.join("cached.img");
        fs::write(&path, b"cached picture").unwrap();

        let mut requests = 0;
        assert!(avatars.request(&snapshot, None, None, |_, _| {
            requests += 1;
            String::new()
        }));
        assert_eq!(requests, REQUESTS_PER_POLL);
        assert_eq!(avatars.picture("cached", ""), Some(path.as_path()));
        let _ = fs::remove_dir_all(dir);
    }

    /// This client's own account picture: the server never relays it back, so
    /// it comes from the account and is cached under its own name.
    #[test]
    fn the_own_picture_is_found_on_disk() {
        let (mut avatars, dir) = cache();
        fs::create_dir_all(&avatars.myts_dir).expect("a cache directory");
        let key = "own-account_1";
        let file = avatars.myts_dir.join(format!("{key}.img"));
        fs::write(&file, b"picture").expect("write");
        assert!(avatars.select_owner(Some("account-1")));
        // Display can use the cache immediately, before the background path
        // has verified freshness for an automatic upload.
        assert_eq!(avatars.own_picture(), Some(file.as_path()));
        assert!(avatars.fresh_own_picture().is_none());
        assert!(avatars.load_own_cache(key));
        assert_eq!(avatars.fresh_own_picture(), Some(file.as_path()));

        assert!(avatars.select_owner(Some("account-2")));
        assert!(avatars.own_picture().is_none());
        let _ = fs::remove_dir_all(dir);
    }

    /// The server picture is the one the official client shows, so it wins
    /// over an account picture even when both are available.
    #[test]
    fn the_server_picture_wins_over_the_account_one() {
        let (mut avatars, dir) = cache();
        let server = dir.join("abc123.img");
        fs::write(&server, b"server").expect("write");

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
