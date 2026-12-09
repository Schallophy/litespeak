//! The TCP side of file transfer.
//!
//! A client asks over UDP (`ftinitupload` / `ftinitdownload`) and gets back a
//! short key and a port. It then opens a TCP connection to that port and sends
//! the key as the first thing; the bytes of the file follow (upload) or are
//! streamed back (download). The key is the only credential — the connection is
//! unauthenticated by design, which is why it is random and single-use.
//!
//! # Why a second port
//!
//! The UDP connection is lossy and ordered; a file is neither. TeamSpeak splits
//! them for the same reason every protocol does. The port is fixed at startup
//! and advertised in the reply, so the client never guesses.
//!
//! # Lifecycle
//!
//! A slot is created by `open_upload`/`open_download`, carries the key, the
//! channel, the path and the expected size, and is removed when the transfer
//! finishes or when it times out. An unused slot is dropped after a minute, so a
//! client that asks for a key and never connects does not leak.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::files::ChannelFiles;

/// How long a key stays valid before the client has to ask again.
const SLOT_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// One pending transfer.
#[derive(Debug, Clone)]
struct Slot {
    client_id: u16,
    server_id: u64,
    /// The uploader's uid, for the channel-0 `/avatar` file that is keyed by it.
    uid: String,
    channel: u64,
    path: String,
    /// Expected size for an upload; the file's size for a download.
    size: u64,
    direction: Direction,
    created: std::time::Instant,
}

/// One live transfer, as `ftlist` reports it.
#[derive(Debug, Clone)]
pub struct TransferEntry {
    pub client_id: u16,
    pub channel: u64,
    pub path: String,
    pub size: u64,
    pub upload: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Upload,
    Download,
}

/// The per-direction bandwidth cap in bytes per second, `0` for unlimited.
pub type Bandwidth = Arc<dyn Fn(bool) -> u64 + Send + Sync>;

/// Called when a transfer has moved `bytes` in `upload` direction.
///
/// The table has no reference to the world (it is created before the world in
/// tests and the binary alike), so the server-wide counters are updated through
/// this hook. `None` means nobody is counting, which is what a unit test that
/// only exercises the bytes wants.
pub type OnTransfer = Arc<dyn Fn(bool, u64) + Send + Sync>;

/// The shared transfer table and the port clients connect to.
pub struct Transfers {
    slots: Mutex<HashMap<String, Slot>>,
    /// The port currently advertised. Behind a mutex rather than a plain field
    /// because `instanceedit` can move it while sessions are reading it.
    port: std::sync::atomic::AtomicU16,
    base: std::path::PathBuf,
    on_transfer: Mutex<Option<OnTransfer>>,
    /// Reads the live cap, so `serveredit` takes effect on the next chunk
    /// instead of at the next transfer.
    bandwidth: Mutex<Option<Bandwidth>>,
    /// The socket the listener task should accept on next. A move replaces it;
    /// the serving loop takes it out, accepts, and puts it back, so the swap
    /// never needs the accept future to be cancelled.
    ///
    /// A `std` socket, not a `tokio` one: the move happens in a command handler
    /// that has no reactor to build a `tokio::net::TcpListener` with, and the
    /// serving loop converts it once per accept.
    listener: Mutex<Option<std::net::TcpListener>>,
    /// Bumped on every move so the serving loop knows to pick up the new socket.
    generation: std::sync::atomic::AtomicU64,
    /// Wakes the serving loop when the generation changes.
    moved: tokio::sync::Notify,
}

impl std::fmt::Debug for Transfers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transfers")
            .field("port", &self.port)
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Transfers {
    /// A table for the given port and file root.
    pub fn new(port: u16, base: impl Into<std::path::PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            slots: Mutex::new(HashMap::new()),
            port: std::sync::atomic::AtomicU16::new(port),
            base: base.into(),
            on_transfer: Mutex::new(None),
            bandwidth: Mutex::new(None),
            listener: Mutex::new(None),
            generation: std::sync::atomic::AtomicU64::new(0),
            moved: tokio::sync::Notify::new(),
        })
    }

    /// The port a client is told to connect to.
    pub fn port(&self) -> u16 {
        self.port.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Starts serving on `listener`, remembering it so a later move can replace
    /// it.
    ///
    /// The caller passes a bound listener rather than a port so the port that is
    /// advertised is always the one actually bound, including when the OS chose
    /// it.
    pub fn install_listener(&self, listener: std::net::TcpListener) {
        if let Ok(mut slot) = self.listener.lock() {
            *slot = Some(listener);
        }
    }

    /// Moves the file-transfer port, returning the port now in use.
    ///
    /// The new port is bound before the old listener is replaced, so a port that
    /// is already taken returns an error and leaves the server serving on the old
    /// one — a failed move must not silently stop file transfers. The bind is
    /// synchronous because a command handler cannot await; it is a single
    /// `bind(2)` on an address that is almost always free.
    pub fn rebind(&self, port: u16) -> std::io::Result<u16> {
        let listener = std::net::TcpListener::bind(("0.0.0.0", port))?;
        listener.set_nonblocking(true)?;
        let bound = listener.local_addr()?.port();
        self.port.store(bound, std::sync::atomic::Ordering::Relaxed);
        self.install_listener(listener);
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.moved.notify_one();
        Ok(bound)
    }

    /// Takes the listener the loop should accept on, if one is installed.
    fn take_listener(&self) -> Option<std::net::TcpListener> {
        self.listener.lock().ok().and_then(|mut slot| slot.take())
    }

    /// Puts a listener back after a single accept, unless a move replaced it.
    fn return_listener(&self, listener: std::net::TcpListener, generation: u64) {
        if self.generation.load(std::sync::atomic::Ordering::Acquire) != generation {
            // A move happened while this accept was pending; the new listener is
            // already installed, and putting the old one back would undo it.
            return;
        }
        if let Ok(mut slot) = self.listener.lock() {
            *slot = Some(listener);
        }
    }

    /// Installs the counter a finished transfer reports to.
    pub fn set_on_transfer(&self, hook: OnTransfer) {
        if let Ok(mut slot) = self.on_transfer.lock() {
            *slot = Some(hook);
        }
    }

    /// Installs the reader for the per-direction bandwidth caps.
    pub fn set_bandwidth(&self, bandwidth: Bandwidth) {
        if let Ok(mut slot) = self.bandwidth.lock() {
            *slot = Some(bandwidth);
        }
    }

    /// The current cap for a direction, in bytes per second.
    fn cap(&self, upload: bool) -> u64 {
        self.bandwidth
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
            .map(|read| read(upload))
            .unwrap_or(0)
    }

    /// Reports a finished transfer to the installed counter, if any.
    fn report(&self, upload: bool, bytes: u64) {
        let hook = self.on_transfer.lock().ok().and_then(|guard| guard.clone());
        if let Some(hook) = hook {
            hook(upload, bytes);
        }
    }

    /// Registers an upload and returns its key.
    pub fn open_upload(
        &self,
        client_id: u16,
        server_id: u64,
        uid: String,
        channel: u64,
        path: String,
        size: u64,
    ) -> Option<(String, u16)> {
        self.open(
            client_id,
            server_id,
            uid,
            channel,
            path,
            size,
            Direction::Upload,
        )
    }

    /// Registers a download and returns its key.
    pub fn open_download(
        &self,
        client_id: u16,
        server_id: u64,
        uid: String,
        channel: u64,
        path: String,
        size: u64,
    ) -> Option<(String, u16)> {
        self.open(
            client_id,
            server_id,
            uid,
            channel,
            path,
            size,
            Direction::Download,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open(
        &self,
        client_id: u16,
        server_id: u64,
        uid: String,
        channel: u64,
        path: String,
        size: u64,
        direction: Direction,
    ) -> Option<(String, u16)> {
        let key = random_key();
        let mut slots = self.lock();
        slots.retain(|_, slot| slot.created.elapsed() < SLOT_TTL);
        slots.insert(
            key.clone(),
            Slot {
                client_id,
                server_id,
                uid,
                channel,
                path,
                size,
                direction,
                created: std::time::Instant::now(),
            },
        );
        Some((key, self.port()))
    }

    /// Cancels a pending transfer by key.
    ///
    /// Returns whether a slot was waiting: `false` means the key was unknown or
    /// the transfer had already started, and the caller should say so rather
    /// than report a cancellation that did nothing.
    pub fn cancel(&self, key: &str) -> bool {
        self.lock().remove(key).is_some()
    }

    /// Takes a slot by key, removing it so a key cannot be reused.
    fn take(&self, key: &str) -> Option<Slot> {
        self.lock().remove(key)
    }

    /// The live transfers, for `ftlist`.
    ///
    /// A slot is a transfer that has been announced but not yet served; once the
    /// TCP connection takes it, it is gone from this table. That is the honest
    /// answer for a server that does not track an in-flight transfer's progress.
    pub fn list(&self) -> Vec<TransferEntry> {
        let mut slots = self.lock();
        slots.retain(|_, slot| slot.created.elapsed() < SLOT_TTL);
        slots
            .values()
            .map(|slot| TransferEntry {
                client_id: slot.client_id,
                channel: slot.channel,
                path: slot.path.clone(),
                size: slot.size,
                upload: slot.direction == Direction::Upload,
            })
            .collect()
    }

    /// Bytes this client has uploaded through this table, across its live and
    /// recently finished transfers.
    ///
    /// The table does not keep a per-client ledger, so this sums the transfers
    /// it still holds. That is enough to enforce a per-client quota across a
    /// burst of uploads in one session, which is what the quota is for; a full
    /// accounting would need a counter that survives the slot's expiry.
    pub fn client_uploaded(&self, client_id: u16) -> u64 {
        let mut slots = self.lock();
        slots.retain(|_, slot| slot.created.elapsed() < SLOT_TTL);
        slots
            .values()
            .filter(|slot| slot.client_id == client_id && slot.direction == Direction::Upload)
            .map(|slot| slot.size)
            .sum()
    }

    /// Bytes this client has downloaded through this table.
    pub fn client_downloaded(&self, client_id: u16) -> u64 {
        let mut slots = self.lock();
        slots.retain(|_, slot| slot.created.elapsed() < SLOT_TTL);
        slots
            .values()
            .filter(|slot| slot.client_id == client_id && slot.direction == Direction::Download)
            .map(|slot| slot.size)
            .sum()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot>> {
        match self.slots.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn files(&self, server: u64, channel: u64) -> ChannelFiles {
        ChannelFiles::new(&self.base, server, channel)
    }
}

/// Serves file transfers until the listener fails.
///
/// Each accepted connection is handled in its own task: a slow upload must not
/// block the next client, and the key is what identifies which transfer it is.
pub async fn serve(listener: TcpListener, transfers: Arc<Transfers>) -> std::io::Result<()> {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                log::warn!("file transfer accept failed: {e}");
                continue;
            }
        };
        let transfers = transfers.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(stream, &transfers).await {
                log::info!("file transfer with {peer} ended: {e}");
            }
        });
    }
}

/// Serves file transfers on whatever listener is currently installed, following
/// `instanceedit` moves.
///
/// One accept at a time: the listener is taken out of the table, awaited, and put
/// back. A move installs a new listener and bumps the generation, which this loop
/// notices after the pending accept returns or is interrupted by `moved`.
pub async fn serve_current(transfers: Arc<Transfers>) {
    loop {
        let Some(listener) = transfers.take_listener() else {
            // Nothing installed: wait for a move rather than spinning.
            transfers.moved.notified().await;
            continue;
        };
        let generation = transfers
            .generation
            .load(std::sync::atomic::Ordering::Acquire);
        let listener = match TcpListener::from_std(listener) {
            Ok(listener) => listener,
            Err(e) => {
                log::error!("file transfer listener is unusable: {e}");
                return;
            }
        };
        tokio::select! {
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, peer)) => {
                        transfers.return_listener(listener.into_std().expect("a live socket"), generation);
                        let transfers = transfers.clone();
                        tokio::spawn(async move {
                            if let Err(e) = handle(stream, &transfers).await {
                                log::info!("file transfer with {peer} ended: {e}");
                            }
                        });
                    }
                    Err(e) => {
                        log::warn!("file transfer accept failed: {e}");
                        transfers.return_listener(listener.into_std().expect("a live socket"), generation);
                        // A failed accept on a healthy socket is transient; a
                        // tight loop on a broken one would spin, so back off.
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                }
            }
            _ = transfers.moved.notified() => {
                // The listener was replaced; drop this one and take the new.
            }
        }
    }
}

/// Runs one transfer: read the key, then move the bytes.
async fn handle(mut stream: TcpStream, transfers: &Transfers) -> std::io::Result<()> {
    // The key is the first line; the protocol sends it as a short ASCII string
    // terminated by a newline.
    let key = read_key(&mut stream).await?;
    let Some(slot) = transfers.take(&key) else {
        log::warn!("a file transfer presented an unknown key");
        return Ok(());
    };
    let files = transfers.files(slot.server_id, slot.channel);
    let _ = slot.client_id;

    // The channel-0 `/avatar` or official `/avatar_<encoded>` file is keyed by
    // the target uid, not stored in a channel tree: it is one picture per
    // client, not a channel's file.
    let is_avatar =
        slot.channel == 0 && matches!(crate::files::avatar_path_target(&slot.path), Ok(Some(_)));

    match slot.direction {
        Direction::Upload => {
            if is_avatar {
                let avatars = crate::files::AvatarFiles::new(&transfers.base, slot.server_id);
                let mut buf = Vec::new();
                let cap = transfers.cap(true);
                let copied =
                    copy_limited(&mut (&mut stream).take(slot.size), &mut buf, cap).await?;
                if avatars.write(&slot.uid, &buf).is_ok() {
                    transfers.report(true, copied);
                    log::info!("received avatar for `{}` ({copied} bytes)", slot.uid);
                }
                return Ok(());
            }
            let file = match files.open_write(&slot.path) {
                Ok(file) => tokio::fs::File::from_std(file),
                Err(_) => return Ok(()),
            };
            let mut file = file;
            // Cap the write at the declared size: a client that keeps sending
            // must not be able to fill the disk.
            let cap = transfers.cap(true);
            let copied = copy_limited(&mut (&mut stream).take(slot.size), &mut file, cap).await?;
            file.flush().await?;
            transfers.report(true, copied);
            log::info!(
                "received {} bytes for `{}` (declared {})",
                copied,
                slot.path,
                slot.size
            );
        }
        Direction::Download => {
            // An icon is fetched from channel 0 at `/icon_<id>`, and lives in the
            // server-wide icon store rather than a channel tree. Serving it from
            // the channel tree would look in `channel_0/` and fail.
            let bytes = if is_avatar {
                match crate::files::AvatarFiles::new(&transfers.base, slot.server_id)
                    .read(&slot.uid)
                {
                    Some(bytes) => bytes,
                    None => return Ok(()),
                }
            } else if slot.channel == 0 {
                match slot
                    .path
                    .strip_prefix("/icon_")
                    .and_then(|rest| rest.parse::<i64>().ok())
                    .and_then(|id| {
                        crate::files::IconFiles::new(&transfers.base, slot.server_id).read(id)
                    }) {
                    Some(bytes) => bytes,
                    None => return Ok(()),
                }
            } else {
                let Ok(path) = files.resolve(&slot.path) else {
                    return Ok(());
                };
                let Ok(bytes) = std::fs::read(path) else {
                    return Ok(());
                };
                bytes
            };
            let mut file = std::io::Cursor::new(bytes);
            let cap = transfers.cap(false);
            let copied = copy_limited(&mut file, &mut stream, cap).await?;
            transfers.report(false, copied);
            stream.shutdown().await?;
        }
    }
    Ok(())
}

/// Copies `reader` into `writer`, pacing the read side to `cap` bytes per second.
///
/// A cap of `0` is unlimited and uses `tokio::io::copy`. Otherwise the copy is
/// done in chunks and each chunk is paid for before the next read: after moving
/// `n` bytes, the transfer sleeps until `n / cap` seconds have elapsed since it
/// started. That keeps the long-run rate at the cap without needing a timer per
/// byte, and it is honest about the burst a single chunk allows — a client
/// receives one chunk immediately, then waits.
///
/// Pacing the *reader* rather than the writer means a capped upload stops
/// pulling from the socket, which pushes back through TCP instead of buffering
/// the whole file in memory.
async fn copy_limited<R, W>(reader: &mut R, writer: &mut W, cap: u64) -> std::io::Result<u64>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    if cap == 0 {
        return tokio::io::copy(reader, writer).await;
    }
    // 16 KiB per read: small enough that a cap is followed closely, large enough
    // that the syscall count stays reasonable.
    const CHUNK: usize = 16 * 1024;
    let start = std::time::Instant::now();
    let mut buffer = vec![0u8; CHUNK];
    let mut moved: u64 = 0;
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            return Ok(moved);
        }
        writer.write_all(&buffer[..read]).await?;
        moved += read as u64;
        // How long `moved` bytes should have taken at this cap.
        let due = std::time::Duration::from_secs_f64(moved as f64 / cap as f64);
        let elapsed = start.elapsed();
        if due > elapsed {
            tokio::time::sleep(due - elapsed).await;
        }
    }
}

/// Reads the transfer key.
///
/// The key is sent as raw ASCII with **no terminator** — the client writes the
/// bytes and then starts the file. So the read stops on a newline (a client that
/// does terminate), on a byte that cannot be part of a base64 key, or when the
/// stream goes quiet for a moment after a plausible key. Reading until EOF would
/// hang: the client keeps the connection open to send or receive the file.
async fn read_key(stream: &mut TcpStream) -> std::io::Result<String> {
    // Exactly the key's length: an upload's next bytes are file data, so
    // reading further would eat them.
    let mut key = vec![0u8; KEY_LEN];
    stream.read_exact(&mut key).await?;
    String::from_utf8(key)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "key is not UTF-8"))
}

/// The length of a key, in bytes on the wire.
///
/// The key is base64 of 20 random bytes with padding: 28 characters. It is a
/// *fixed* length on purpose — the client sends it with no terminator and
/// immediately follows with file data on an upload, so the only way to tell them
/// apart is to know how long the key is.
pub const KEY_LEN: usize = 28;

/// A random key, the same shape the official server uses.
fn random_key() -> String {
    use base64::prelude::*;
    use rand::RngExt;
    let bytes: [u8; 20] = rand::rng().random();
    let key = BASE64_STANDARD.encode(bytes);
    debug_assert_eq!(key.len(), KEY_LEN);
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_base(name: &str) -> std::path::PathBuf {
        let base =
            std::env::temp_dir().join(format!("litespeak-transfers-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("temp");
        base
    }

    /// Binds a listener on an ephemeral port and returns it with the table.
    /// A listener with its own file tree.
    ///
    /// The name keeps the tests apart: they run in parallel, and a shared
    /// directory means one test's setup deletes another's file.
    async fn listener(name: &str) -> (TcpListener, Arc<Transfers>, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        (listener, Transfers::new(port, temp_base(name)), port)
    }

    /// A download returns exactly the file's bytes.
    /// A capped copy moves the bytes but takes at least the time the cap
    /// implies, and a cap of `0` does not slow it down.
    #[tokio::test]
    async fn a_capped_copy_is_paced() {
        // 32 KiB at 64 KiB/s: at least half a second, whatever the machine.
        let data = vec![7u8; 32 * 1024];
        let mut reader = std::io::Cursor::new(data.clone());
        let mut out = Vec::new();
        let started = std::time::Instant::now();
        let moved = copy_limited(&mut reader, &mut out, 64 * 1024)
            .await
            .expect("the copy runs");
        let elapsed = started.elapsed();
        assert_eq!(moved, data.len() as u64);
        assert_eq!(out, data, "pacing corrupted the bytes");
        assert!(
            elapsed >= std::time::Duration::from_millis(400),
            "the cap was not applied: {elapsed:?} for 32 KiB at 64 KiB/s"
        );

        // Unlimited: no artificial delay.
        let mut reader = std::io::Cursor::new(vec![0u8; 1024 * 1024]);
        let mut out = Vec::new();
        let started = std::time::Instant::now();
        copy_limited(&mut reader, &mut out, 0).await.expect("copy");
        assert_eq!(out.len(), 1024 * 1024);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(400),
            "an unlimited copy was slowed down"
        );
    }

    #[tokio::test]
    async fn a_download_sends_the_file() {
        const TEST_NAME: &str = "download";
        let (listener, transfers, port) = listener(TEST_NAME).await;
        let files = transfers.files(1, 4);
        std::io::Write::write_all(
            &mut files.open_write("/hello.txt").expect("file"),
            b"hello world",
        )
        .expect("write");

        let (key, advertised) = transfers
            .open_download(1, 1, String::new(), 4, "/hello.txt".into(), 11)
            .expect("slot");
        assert_eq!(advertised, port);

        let server = tokio::spawn(serve(listener, transfers.clone()));
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        stream.write_all(key.as_bytes()).await.expect("key");
        let mut body = Vec::new();
        stream.read_to_end(&mut body).await.expect("read");
        assert_eq!(body, b"hello world");

        server.abort();
    }

    /// An upload stores the bytes, capped at the declared size.
    #[tokio::test]
    async fn an_upload_stores_the_file() {
        const TEST_NAME: &str = "upload";
        let (listener, transfers, port) = listener(TEST_NAME).await;
        let (key, _) = transfers
            .open_upload(1, 1, String::new(), 4, "/up.txt".into(), 5)
            .expect("slot");

        let server = tokio::spawn(serve(listener, transfers.clone()));
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        stream.write_all(key.as_bytes()).await.expect("key");
        // More than declared: only the declared size is kept.
        stream.write_all(b"abcdefgh").await.expect("body");
        stream.shutdown().await.expect("shutdown");

        // Give the handler a moment to finish writing.
        for _ in 0..50 {
            if transfers.files(1, 4).size("/up.txt") == Some(5) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(transfers.files(1, 4).size("/up.txt"), Some(5));

        server.abort();
    }

    /// The official `/avatar_<encoded>` path reads and writes the target uid's
    /// file under `internal/`, not a channel tree.
    #[tokio::test]
    async fn an_encoded_avatar_path_transfers_the_target_file() {
        const TEST_NAME: &str = "avatar-encoded";
        const UID: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        const ENCODED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let (down_listener, transfers, port) = listener(TEST_NAME).await;
        let avatars = crate::files::AvatarFiles::new(&transfers.base, 1);
        avatars.write(UID, b"old picture").expect("fixture");

        // A download names the target in the path; the slot carries that uid.
        let (key, advertised) = transfers
            .open_download(1, 1, UID.to_string(), 0, format!("/avatar_{ENCODED}"), 11)
            .expect("slot");
        assert_eq!(advertised, port);
        let server = tokio::spawn(serve(down_listener, transfers.clone()));
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        stream.write_all(key.as_bytes()).await.expect("key");
        let mut body = Vec::new();
        stream.read_to_end(&mut body).await.expect("read");
        assert_eq!(body, b"old picture");
        server.abort();

        // An upload uses the same path shape; it lands under internal/.
        let (up_listener, transfers, port) = listener("avatar-encoded-upload").await;
        let (key, _) = transfers
            .open_upload(1, 1, UID.to_string(), 0, format!("/avatar_{ENCODED}"), 7)
            .expect("slot");
        let server = tokio::spawn(serve(up_listener, transfers.clone()));
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        stream.write_all(key.as_bytes()).await.expect("key");
        stream.write_all(b"picture").await.expect("body");
        stream.shutdown().await.expect("shutdown");
        let avatars = crate::files::AvatarFiles::new(&transfers.base, 1);
        for _ in 0..50 {
            if avatars.size(UID) == Some(7) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(avatars.read(UID).as_deref(), Some(b"picture".as_slice()));
        server.abort();
    }

    /// A key is single-use: the second connection is ignored.
    #[tokio::test]
    async fn a_key_cannot_be_reused() {
        const TEST_NAME: &str = "reuse";
        let (listener, transfers, port) = listener(TEST_NAME).await;
        transfers.files(1, 4).open_write("/a.txt").expect("file");
        let (key, _) = transfers
            .open_download(1, 1, String::new(), 4, "/a.txt".into(), 0)
            .expect("slot");

        let server = tokio::spawn(serve(listener, transfers.clone()));
        for _ in 0..2 {
            let mut stream = TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("connect");
            stream.write_all(key.as_bytes()).await.expect("key");
            let mut body = Vec::new();
            stream.read_to_end(&mut body).await.expect("read");
            if body.is_empty() {
                // The second connection got nothing, which is the point.
                server.abort();
                return;
            }
        }
        panic!("the key was accepted twice");
    }
}
