//! Channel files: the directory layout, path rules and listings.
//!
//! A TeamSpeak server exposes a per-channel file tree over a second TCP port.
//! The UDP connection only says *where* to connect and *which key* to send; the
//! bytes travel on that TCP connection. This module owns the part that decides
//! what a path means, so both the UDP replies (`ftgetfilelist`, `ftgetfileinfo`)
//! and the TCP transfer agree on the layout.
//!
//! # Layout
//!
//! The official server stores a channel's files under
//! `files/virtualserver_<id>/channel_<cid>`, and a client sees that tree rooted
//! at `/`. The mapping is done here so no other module has to know the on-disk
//! shape.
//!
//! # Path rules
//!
//! A client-supplied path is the one place this server writes to disk from
//! untrusted input, so it is validated rather than trusted: `..` segments,
//! absolute paths inside the channel root, and symlinks that escape the root are
//! all refused. A refusal is an error code, not a silent write somewhere else.

use std::path::{Component, Path, PathBuf};

use crate::commands::error;

/// One entry in a listing.
#[derive(Debug, Clone)]
pub struct Entry {
    /// The path the client uses, relative to the channel root.
    pub path: String,
    pub name: String,
    pub size: u64,
    /// Unix seconds.
    pub datetime: i64,
    /// `true` for a file, `false` for a directory.
    pub is_file: bool,
}

/// The file root of one channel.
pub struct ChannelFiles {
    root: PathBuf,
}

impl ChannelFiles {
    /// The tree for `channel` of `server` under `base` (normally `files`).
    pub fn new(base: impl AsRef<Path>, server: u64, channel: u64) -> Self {
        Self {
            root: base
                .as_ref()
                .join(format!("virtualserver_{server}"))
                .join(format!("channel_{channel}")),
        }
    }

    /// The on-disk root, for tests and logging.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves a client path to a location on disk, or refuses it.
    ///
    /// The result is always inside the channel root: a path that would escape it
    /// is an error, not a path outside.
    pub fn resolve(&self, client_path: &str) -> Result<PathBuf, u32> {
        let mut relative = PathBuf::new();
        for component in Path::new(client_path).components() {
            match component {
                Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
                Component::ParentDir => {
                    // Refuse rather than pop: a path with `..` is a probe, and
                    // popping would silently reinterpret it.
                    return Err(error::FILE_INVALID_NAME);
                }
                Component::Normal(part) => {
                    let text = part.to_string_lossy();
                    if text.is_empty() || text == "." || text == ".." {
                        return Err(error::FILE_INVALID_NAME);
                    }
                    // A NUL cannot appear in a real path; a backslash is the
                    // client's own separator and would be a filename here.
                    if text.contains('\0') || text.contains('/') {
                        return Err(error::FILE_INVALID_NAME);
                    }
                    relative.push(part);
                }
            }
        }
        let path = self.root.join(relative);
        // A symlink inside the channel tree could point anywhere on the
        // machine. Refuse it in the path itself or in any ancestor rather
        // than relying on the final open/metadata call to stay inside.
        let mut prefix = self.root.clone();
        for component in path
            .strip_prefix(&self.root)
            .unwrap_or(Path::new(""))
            .components()
        {
            if let Component::Normal(part) = component {
                prefix.push(part);
                match std::fs::symlink_metadata(&prefix) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(error::FILE_INVALID_NAME);
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err(error::FILE_NOT_FOUND),
                }
            }
        }
        Ok(path)
    }

    /// The client path of a location inside the root.
    fn client_path(&self, path: &Path) -> String {
        let relative = path.strip_prefix(&self.root).unwrap_or(path);
        let text = relative.to_string_lossy().replace('\\', "/");
        if text.is_empty() {
            "/".to_string()
        } else {
            format!("/{text}")
        }
    }

    /// Lists a directory, creating it when `create` is set.
    ///
    /// The listing is sorted so two clients asking at the same time see the same
    /// order; the protocol does not require it, but an unstable order makes a
    /// file browser jump.
    pub fn list(&self, client_path: &str, create: bool) -> Result<Vec<Entry>, u32> {
        let path = self.resolve(client_path)?;
        if create {
            std::fs::create_dir_all(&path).map_err(|_| error::FILE_NOT_FOUND)?;
        }

        let read = match std::fs::read_dir(&path) {
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(error::FILE_NOT_FOUND),
        };

        let mut entries = Vec::new();
        for entry in read.flatten() {
            // `DirEntry::metadata` follows a symlink; skip it instead, so a
            // link to `/etc` cannot be browsed or downloaded.
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_file = metadata.is_file();
            let datetime = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            entries.push(Entry {
                path: self.client_path(&entry.path()),
                name,
                size: if is_file { metadata.len() } else { 0 },
                datetime,
                is_file,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    /// The metadata of one file or directory.
    pub fn info(&self, client_path: &str) -> Result<Entry, u32> {
        let path = self.resolve(client_path)?;
        let metadata = std::fs::metadata(&path).map_err(|_| error::FILE_NOT_FOUND)?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".to_string());
        let datetime = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Ok(Entry {
            path: self.client_path(&path),
            name,
            size: if metadata.is_file() {
                metadata.len()
            } else {
                0
            },
            datetime,
            is_file: metadata.is_file(),
        })
    }

    /// Creates a directory, including parents.
    pub fn create_dir(&self, client_path: &str) -> Result<(), u32> {
        let path = self.resolve(client_path)?;
        std::fs::create_dir_all(&path).map_err(|_| error::FILE_ALREADY_EXISTS)
    }

    /// Deletes a file or an empty directory.
    ///
    /// A non-empty directory is refused rather than deleted recursively: the
    /// client asked to delete one name, and deleting everything under it would
    /// be a surprise it did not ask for.
    pub fn delete(&self, client_path: &str) -> Result<(), u32> {
        let path = self.resolve(client_path)?;
        let metadata = std::fs::metadata(&path).map_err(|_| error::FILE_NOT_FOUND)?;
        if metadata.is_dir() {
            std::fs::remove_dir(&path).map_err(|_| error::FILE_NOT_EMPTY)?;
        } else {
            std::fs::remove_file(&path).map_err(|_| error::FILE_NOT_FOUND)?;
        }
        Ok(())
    }

    /// Renames or moves a file within the channel.
    pub fn rename(&self, from: &str, to: &str) -> Result<(), u32> {
        let source = self.resolve(from)?;
        let target = self.resolve(to)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|_| error::FILE_NOT_FOUND)?;
        }
        std::fs::rename(&source, &target).map_err(|_| error::FILE_NOT_FOUND)
    }

    /// Opens a file for reading, refusing a directory.
    pub fn open_read(&self, client_path: &str) -> Result<std::fs::File, u32> {
        let path = self.resolve(client_path)?;
        std::fs::File::open(&path).map_err(|_| error::FILE_NOT_FOUND)
    }

    /// Creates a file for writing, making its directory.
    pub fn open_write(&self, client_path: &str) -> Result<std::fs::File, u32> {
        let path = self.resolve(client_path)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|_| error::FILE_NOT_FOUND)?;
        }
        std::fs::File::create(&path).map_err(|_| error::FILE_NOT_FOUND)
    }

    /// The size of a file, or 0 when it does not exist.
    pub fn size(&self, client_path: &str) -> Option<u64> {
        let path = self.resolve(client_path).ok()?;
        let metadata = std::fs::metadata(path).ok()?;
        metadata.is_file().then_some(metadata.len())
    }
}

/// The official avatar name for a client uid.
///
/// `client_base64HashClientUID` is not a hash of the uid despite its name: it is
/// the file name the official server uses for that client's avatar. The uid is
/// base64 of the identity's public-key digest — SHA-1 for a TS3 identity (20
/// bytes, 40 characters) and SHA-256 for TS6 (32 bytes, 64 characters). Every
/// byte becomes two letters, high nibble first, `a`..`p`, so the mapping is
/// reversible and the value contains nothing that is unsafe in a path.
pub fn encode_uid(uid: &str) -> Option<String> {
    use base64::prelude::*;
    let bytes = BASE64_STANDARD.decode(uid).ok()?;
    // A query login or a malformed identity must not produce a file name.
    if bytes.len() != 20 && bytes.len() != 32 {
        return None;
    }
    Some(
        bytes
            .iter()
            .flat_map(|&byte| {
                [
                    char::from(b'a' + (byte >> 4)),
                    char::from(b'a' + (byte & 0x0f)),
                ]
            })
            .collect(),
    )
}

/// The uid a `avatar_<value>` file name or `/avatar_<value>` path refers to.
///
/// `None` for a value that is not 40 or 64 letters `a`..`p`, which is what a
/// malformed or non-TeamSpeak uid encodes to.
pub fn decode_uid(value: &str) -> Option<String> {
    if value.len() != 40 && value.len() != 64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().chunks_exact(2) {
        let high = pair[0].checked_sub(b'a')?;
        let low = pair[1].checked_sub(b'a')?;
        if high >= 16 || low >= 16 {
            return None;
        }
        bytes.push((high << 4) | low);
    }
    use base64::prelude::*;
    Some(BASE64_STANDARD.encode(bytes))
}

/// The target uid a channel-0 path names.
///
/// `Ok(Some(None))` is the bare `/avatar` an older client sends for its own
/// picture; `Ok(Some(Some(uid)))` is the official `/avatar_<encoded>` form.
/// `Ok(None)` means the path is not an avatar path. A `/avatar_…` name whose
/// suffix does not decode is refused rather than looked up in a channel tree.
pub fn avatar_path_target(path: &str) -> Result<Option<Option<String>>, u32> {
    if path == "/avatar" {
        return Ok(Some(None));
    }
    if let Some(encoded) = path.strip_prefix("/avatar_") {
        return decode_uid(encoded)
            .map(|uid| Some(Some(uid)))
            .ok_or(error::FILE_INVALID_NAME);
    }
    Ok(None)
}

/// The server-wide avatar store.
///
/// An avatar is a channel-0 file named by the client uid, so the official server
/// keeps it under `virtualserver_<id>/internal/avatar_<encoded>`. The file name
/// is the same `client_base64HashClientUID` the client sees in its info rows.
/// Kept beside the icons because both are "channel 0" files that do not live in
/// a channel tree.
pub struct AvatarFiles {
    root: PathBuf,
    /// The old layout (`virtualserver_<id>/avatars/<hex-of-uid>`). Read as a
    /// fallback so an avatar uploaded to an earlier build does not vanish on
    /// upgrade; new uploads always use the official path.
    legacy: PathBuf,
}

impl AvatarFiles {
    pub fn new(base: impl AsRef<Path>, server: u64) -> Self {
        let server_root = base.as_ref().join(format!("virtualserver_{server}"));
        Self {
            root: server_root.join("internal"),
            legacy: server_root.join("avatars"),
        }
    }

    /// The on-disk root, for tests and logging.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The official file name, or `None` for an invalid uid.
    pub fn name(uid: &str) -> Option<String> {
        encode_uid(uid).map(|encoded| format!("avatar_{encoded}"))
    }

    fn path(&self, uid: &str) -> Option<PathBuf> {
        Self::name(uid).map(|name| self.root.join(name))
    }

    /// The old hex-named file. Uids are text here, so this stays reversible and
    /// produces a safe name even for a uid that is not a TeamSpeak identity.
    fn legacy_path(&self, uid: &str) -> PathBuf {
        self.legacy
            .join(uid.bytes().map(|b| format!("{b:02x}")).collect::<String>())
    }

    /// The file currently backing this uid: official first, then legacy.
    fn existing(&self, uid: &str) -> Option<PathBuf> {
        if let Some(path) = self.path(uid) {
            if path.is_file() {
                return Some(path);
            }
        }
        let legacy = self.legacy_path(uid);
        legacy.is_file().then_some(legacy)
    }

    pub fn write(&self, uid: &str, bytes: &[u8]) -> Result<(), u32> {
        let path = self.path(uid).ok_or(error::FILE_INVALID_NAME)?;
        std::fs::create_dir_all(&self.root).map_err(|_| error::FILE_NOT_FOUND)?;
        std::fs::write(path, bytes).map_err(|_| error::FILE_NOT_FOUND)
    }

    pub fn read(&self, uid: &str) -> Option<Vec<u8>> {
        let path = self.existing(uid)?;
        std::fs::read(path).ok()
    }

    pub fn size(&self, uid: &str) -> Option<u64> {
        let path = self.existing(uid)?;
        std::fs::metadata(path)
            .ok()
            .filter(|metadata| metadata.is_file())
            .map(|metadata| metadata.len())
    }

    /// The size and unix modification time of the avatar, or `None` when there
    /// is no file.
    pub fn info(&self, uid: &str) -> Option<(u64, i64)> {
        let path = self.existing(uid)?;
        let metadata = std::fs::metadata(path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let datetime = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Some((metadata.len(), datetime))
    }

    /// The official `client_flag_avatar` value: lowercase MD5 of the file's
    /// contents, or empty when there is no file or the file is empty.
    ///
    /// The official server stores this in the client's database row and clients
    /// compare it to decide whether their cached avatar is stale.
    pub fn hash(&self, uid: &str) -> String {
        // An invalid uid has no official name, so even a stray legacy file must
        // not make the row look like it has an avatar.
        if encode_uid(uid).is_none() {
            return String::new();
        }
        let Some(path) = self.existing(uid) else {
            return String::new();
        };
        let Ok(bytes) = std::fs::read(path) else {
            return String::new();
        };
        if bytes.is_empty() {
            return String::new();
        }
        format!("{:x}", md5::compute(&bytes))
    }

    pub fn remove(&self, uid: &str) -> bool {
        let official = self
            .path(uid)
            .map(|path| std::fs::remove_file(path).is_ok())
            .unwrap_or(false);
        // Removing the legacy copy too means a stale fallback cannot resurface
        // after the official one is deleted.
        let legacy = std::fs::remove_file(self.legacy_path(uid)).is_ok();
        official || legacy
    }
}

pub struct IconFiles {
    root: PathBuf,
}

impl IconFiles {
    pub fn new(base: impl AsRef<Path>, server: u64) -> Self {
        Self {
            root: base
                .as_ref()
                .join(format!("virtualserver_{server}"))
                .join("icons"),
        }
    }

    /// The on-disk root, for tests and logging.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Stores `bytes` as icon `id`, creating the directory if needed.
    pub fn write(&self, id: i64, bytes: &[u8]) -> Result<(), u32> {
        std::fs::create_dir_all(&self.root).map_err(|_| error::FILE_NOT_FOUND)?;
        std::fs::write(self.path(id), bytes).map_err(|_| error::FILE_NOT_FOUND)
    }

    /// The bytes of icon `id`, or `None` when it is not stored.
    pub fn read(&self, id: i64) -> Option<Vec<u8>> {
        std::fs::read(self.path(id)).ok()
    }

    /// The size of icon `id`, or `None` when it is not stored.
    pub fn size(&self, id: i64) -> Option<u64> {
        std::fs::metadata(self.path(id)).ok().map(|m| m.len())
    }

    /// Removes icon `id`; `false` when it was not there.
    pub fn delete(&self, id: i64) -> bool {
        std::fs::remove_file(self.path(id)).is_ok()
    }

    /// Every stored icon as `(id, size)`, ascending by id.
    pub fn list(&self) -> Vec<(i64, u64)> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Some(id) = name
                .strip_prefix("icon_")
                .and_then(|rest| rest.parse::<i64>().ok())
            else {
                continue;
            };
            if let Ok(meta) = entry.metadata() {
                out.push((id, meta.len()));
            }
        }
        out.sort_by_key(|(id, _)| *id);
        out
    }

    /// The next free id, so an upload never overwrites another icon.
    pub fn next_id(&self) -> i64 {
        self.list().last().map(|(id, _)| id + 1).unwrap_or(1)
    }

    /// The path of an icon's file. A negative id would escape the root, so it is
    /// mapped to a name that cannot.
    fn path(&self, id: i64) -> PathBuf {
        self.root.join(format!("icon_{}", id.max(0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_channel(name: &str) -> (ChannelFiles, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("litespeak-files-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("temp");
        let files = ChannelFiles::new(&base, 1, 4);
        (files, base)
    }

    fn temp_avatars(name: &str) -> (AvatarFiles, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("litespeak-avatars-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("temp");
        let avatars = AvatarFiles::new(&base, 1);
        (avatars, base)
    }

    /// The official `client_base64HashClientUID` value: nibbles of the decoded
    /// uid, `a`..`p`, high nibble first. It is the avatar file name, not a hash.
    #[test]
    fn a_uid_encodes_to_the_official_avatar_name() {
        let uid = "AAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        assert_eq!(
            encode_uid(uid).as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        // The mapping is reversible, which is how `/avatar_<value>` names a uid.
        assert_eq!(
            decode_uid("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").as_deref(),
            Some(uid)
        );
        // A TS6 identity is a SHA-256 digest: 32 bytes, 64 letters.
        use base64::prelude::*;
        let ts6 = BASE64_STANDARD.encode([0x5au8; 32]);
        let encoded = encode_uid(&ts6).expect("a 32-byte identity encodes");
        assert_eq!(encoded.len(), 64);
        assert_eq!(decode_uid(&encoded).as_deref(), Some(ts6.as_str()));

        // The query login and malformed values cannot name a file.
        assert_eq!(encode_uid("serveradmin"), None);
        assert_eq!(encode_uid("not base64!"), None);
        assert_eq!(decode_uid("not-an-avatar"), None);
        // Valid length but outside `a`..`p`.
        assert_eq!(decode_uid(&"z".repeat(40)), None);

        assert_eq!(
            avatar_path_target("/avatar"),
            Ok(Some(None)),
            "the bare form has no uid of its own"
        );
        assert_eq!(
            avatar_path_target("/avatar_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            Ok(Some(Some(uid.to_string())))
        );
        assert_eq!(avatar_path_target("/file"), Ok(None));
        assert_eq!(
            avatar_path_target("/avatar_not-an-avatar"),
            Err(error::FILE_INVALID_NAME)
        );
    }

    /// A new avatar uses the official `internal/avatar_<encoded>` layout, and a
    /// file from the old `avatars/<hex>` layout is still readable.
    #[test]
    fn an_avatar_is_stored_under_internal_and_legacy_is_read() {
        let uid = "AAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        let encoded = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let (avatars, base) = temp_avatars("layout");

        avatars.write(uid, b"picture").expect("write");
        assert_eq!(
            std::fs::read(
                base.join("virtualserver_1")
                    .join("internal")
                    .join(format!("avatar_{encoded}"))
            )
            .expect("the official file"),
            b"picture"
        );
        assert_eq!(avatars.read(uid).as_deref(), Some(b"picture".as_slice()));
        assert_eq!(avatars.size(uid), Some(7));
        assert_eq!(avatars.hash(uid), format!("{:x}", md5::compute(b"picture")));
        assert!(!avatars.hash(uid).is_empty());

        // An empty file has no usable hash.
        avatars.write(uid, b"").expect("empty write");
        assert_eq!(avatars.hash(uid), "");

        // The old layout is a fallback read, not a write target.
        let legacy_name: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        std::fs::create_dir_all(avatars.legacy.clone()).expect("legacy dir");
        std::fs::write(avatars.legacy.join(&legacy_name), b"legacy").expect("legacy file");
        std::fs::remove_file(avatars.path(uid).expect("official path")).expect("remove official");
        assert_eq!(avatars.read(uid).as_deref(), Some(b"legacy".as_slice()));
        assert_eq!(avatars.hash(uid), format!("{:x}", md5::compute(b"legacy")));

        // Removing the uid clears the fallback too, so it cannot resurface.
        assert!(avatars.remove(uid));
        assert_eq!(avatars.read(uid), None);
    }

    #[test]
    fn servers_get_their_own_file_trees() {
        let base = Path::new("/tmp/files");
        let first = ChannelFiles::new(base, 1, 4);
        let second = ChannelFiles::new(base, 2, 4);
        assert_ne!(first.root(), second.root());
        assert!(first.root().to_string_lossy().contains("virtualserver_1"));
        assert!(second.root().to_string_lossy().contains("virtualserver_2"));
        let a = crate::files::AvatarFiles::new(base, 1);
        let b = crate::files::AvatarFiles::new(base, 2);
        assert_ne!(a.root(), b.root());
        let a = crate::files::IconFiles::new(base, 1);
        let b = crate::files::IconFiles::new(base, 2);
        assert_ne!(a.root(), b.root());
    }

    #[test]
    fn a_path_stays_inside_the_channel_root() {
        let (files, _base) = temp_channel("inside");
        let resolved = files.resolve("/sub/file.txt").expect("resolved");
        assert!(resolved.starts_with(files.root()), "{resolved:?}");
        assert!(resolved.ends_with("sub/file.txt"));
    }

    /// A traversal attempt is refused, not reinterpreted.
    #[test]
    fn a_parent_segment_is_refused() {
        let (files, _base) = temp_channel("traversal");
        assert_eq!(files.resolve("/../secret"), Err(error::FILE_INVALID_NAME));
        assert_eq!(files.resolve("sub/../../x"), Err(error::FILE_INVALID_NAME));
    }

    /// A symlink inside the channel tree cannot be used to escape it.
    #[cfg(unix)]
    #[test]
    fn a_symlink_escape_is_refused() {
        use std::os::unix::fs::symlink;
        let (files, base) = temp_channel("symlink");
        std::fs::create_dir_all(files.root()).expect("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).expect("outside");
        std::fs::write(outside.join("secret"), b"private").expect("write");
        symlink(&outside, files.root().join("escape")).expect("symlink");

        assert_eq!(
            files.resolve("/escape/secret"),
            Err(error::FILE_INVALID_NAME)
        );
        assert!(matches!(
            files.open_read("/escape/secret"),
            Err(error::FILE_INVALID_NAME)
        ));
        assert!(matches!(
            files.info("/escape"),
            Err(error::FILE_INVALID_NAME)
        ));
        assert!(matches!(
            files.open_write("/escape/new"),
            Err(error::FILE_INVALID_NAME)
        ));
        // The listing skips the link instead of following it.
        let entries = files.list("/", false).expect("list");
        assert!(entries.iter().all(|entry| entry.name != "escape"));
    }

    #[test]
    fn a_listing_reports_files_and_directories() {
        let (files, _base) = temp_channel("listing");
        files.create_dir("/docs").expect("dir");
        files
            .open_write("/docs/readme.txt")
            .expect("file")
            .write_all(b"hello")
            .expect("write");

        let root = files.list("/", false).expect("list");
        assert_eq!(root.len(), 1);
        assert_eq!(root[0].name, "docs");
        assert!(!root[0].is_file);

        let docs = files.list("/docs", false).expect("list");
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].name, "readme.txt");
        assert!(docs[0].is_file);
        assert_eq!(docs[0].size, 5);
    }

    #[test]
    fn deleting_a_file_removes_it() {
        let (files, _base) = temp_channel("delete");
        files.open_write("/a.txt").expect("file");
        files.delete("/a.txt").expect("deleted");
        assert!(files.size("/a.txt").is_none());
    }

    /// A non-empty directory is refused, not deleted recursively.
    #[test]
    fn deleting_a_non_empty_directory_is_refused() {
        let (files, _base) = temp_channel("nonempty");
        files.open_write("/dir/a.txt").expect("file");
        assert_eq!(files.delete("/dir"), Err(error::FILE_NOT_EMPTY));
    }

    #[test]
    fn a_rename_moves_the_file() {
        let (files, _base) = temp_channel("rename");
        files.open_write("/a.txt").expect("file");
        files.rename("/a.txt", "/b.txt").expect("rename");
        assert!(files.size("/a.txt").is_none());
        assert_eq!(files.size("/b.txt"), Some(0));
    }

    #[test]
    fn the_client_path_round_trips() {
        let (files, _base) = temp_channel("roundtrip");
        files.open_write("/x/y.txt").expect("file");
        let info = files.info("/x/y.txt").expect("info");
        assert_eq!(info.path, "/x/y.txt");
        assert_eq!(info.name, "y.txt");
    }
}
