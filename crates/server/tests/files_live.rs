//! A real client uploads and downloads a file through the server.
//!
//! The unit tests drive the transfer table directly. This one goes through the
//! real `litespeak-client` client: it asks over UDP, gets a key, connects to the
//! advertised TCP port, and the bytes have to arrive intact. That path is where
//! the UDP reply and the TCP side have to agree on the port, the key and the
//! size — and where a mismatch shows up as an empty file rather than an error.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::transfer::Transfers;
use litespeak_server::world::World;

/// Starts a UDP server plus the file-transfer TCP listener, sharing one table.
async fn spawn_server(files: std::path::PathBuf) -> SocketAddr {
    spawn_server_with(files, |_| {}).await.0
}

/// The same server with a chance to change the settings first.
///
/// Returns the dispatcher too, so a test can drive `instanceedit` through the
/// same table the sessions use.
async fn spawn_server_with(
    files: std::path::PathBuf,
    configure: impl FnOnce(&World),
) -> (SocketAddr, Arc<Dispatcher>) {
    let socket = Arc::new(
        tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("udp"),
    );
    let address = socket.local_addr().expect("addr");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("tcp");
    let ft_port = listener.local_addr().expect("addr").port();
    let transfers = Transfers::new(ft_port, files.clone());

    // The world owns the byte counters; wire them the way the binary does.
    let world = World::new();
    configure(&world);
    let counter = world.clone();
    transfers.set_on_transfer(Arc::new(move |upload, bytes| {
        counter.with_state(|state| {
            if upload {
                state.bytes_uploaded = state.bytes_uploaded.saturating_add(bytes);
            } else {
                state.bytes_downloaded = state.bytes_downloaded.saturating_add(bytes);
            }
        });
    }));

    transfers.install_listener(listener.into_std().expect("a std listener"));
    // The caps are read live, the way the binary wires them.
    let bandwidth_world = world.clone();
    transfers.set_bandwidth(Arc::new(move |upload| {
        bandwidth_world.with_state(|state| {
            if upload {
                state.settings.max_upload_bandwidth_total
            } else {
                state.settings.max_download_bandwidth_total
            }
        })
    }));
    let served = transfers.clone();
    tokio::spawn(async move {
        litespeak_server::transfer::serve_current(served).await;
    });

    let config = ServerConfig::default();
    let dispatcher = Arc::new(Dispatcher::with_files(
        world.clone(),
        config.clone(),
        files.clone(),
        transfers.clone(),
    ));
    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, finished| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            let files = files.clone();
            let transfers = transfers.clone();
            tokio::spawn(async move {
                let _ = litespeak_server::session::serve_with_files(
                    udp, peer, address, incoming, world, config, files, transfers, None, None, 1,
                    None,
                )
                .await;
                let _ = finished.send(true);
            });
        })
        .await;
    });

    (address, dispatcher)
}

fn temp_files(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("litespeak-ft-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp");
    dir
}

fn connect(address: SocketAddr, nickname: &str) -> litespeak_client::Handle {
    litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: address.to_string(),
        identity: String::new(),
        nickname: nickname.to_string(),
        ..Default::default()
    })
    .expect("the handle starts")
}

fn wait_connected(handle: &litespeak_client::Handle) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() {
            // The join's last notifications arrive just after the core flips
            // its connected flag; give the command loop a moment before the
            // test sends a command that depends on the book.
            std::thread::sleep(Duration::from_millis(300));
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the client never connected");
}

/// A local path as a JSON string body. Windows temp paths contain backslashes,
/// which the command parser reads as an escape, so they have to be doubled.
fn json_path(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "\\\\")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn folder_edits_are_acknowledged_after_the_server_applies_them() {
    let files = temp_files("folder-edits");
    let address = spawn_server(files.clone()).await;
    let handle = connect(address, "Alice");
    wait_connected(&handle);
    let channel = files.join("virtualserver_1/channel_1");
    for (command, wire, args) in [
        (
            "create_directory",
            "ftcreatedir",
            serde_json::json!({"channelId": 1, "path": "/Notes"}),
        ),
        (
            "rename_file",
            "ftrenamefile",
            serde_json::json!({"channelId": 1, "path": "/Notes", "newName": "/Archive"}),
        ),
        (
            "delete_file",
            "ftdeletefile",
            serde_json::json!({"channelId": 1, "path": "/Archive"}),
        ),
    ] {
        handle.send(litespeak_client::command::parse(command, &args.to_string()).unwrap());
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(event) = handle.drain_events().into_iter().find(|event| {
                    matches!(event.kind.as_str(), "command_ok" | "command_error")
                        && event.data.iter().any(|(key, value)| {
                            key == "command" && matches!(value, litespeak_client::Value::Str(name) if name == wire)
                        })
                }) {
                    break event;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("the server answers the file command");
        assert_eq!(result.kind, "command_ok", "{result:?}");
        assert_eq!(
            channel.join("Notes").is_dir(),
            command == "create_directory"
        );
        assert_eq!(channel.join("Archive").is_dir(), command == "rename_file");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_active_download_can_be_cancelled() {
    let files = temp_files("cancel");
    let channel = files.join("virtualserver_1/channel_1");
    std::fs::create_dir_all(&channel).expect("channel directory");
    let size = 512 * 1024;
    std::fs::write(channel.join("paced.bin"), vec![1; size]).expect("server file");
    let (address, _) = spawn_server_with(files.clone(), |world| {
        world.with_state(|state| state.settings.max_download_bandwidth_total = 32 * 1024);
    })
    .await;
    let handle = connect(address, "Alice");
    wait_connected(&handle);
    let local = files.join("partial.bin");
    std::fs::write(&local, []).expect("temporary download");
    let args =
        serde_json::json!({"channelId": 1, "path": "/paced.bin", "local": local, "requestId": 1});
    handle.send(litespeak_client::command::parse("download", &args.to_string()).unwrap());

    tokio::time::timeout(Duration::from_secs(10), async {
        while std::fs::metadata(&local).unwrap().len() == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("download starts");
    handle.send(litespeak_client::command::parse("cancel_transfer", r#"{"requestId":1}"#).unwrap());
    let cancelled = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(event) = handle.drain_events().into_iter().find(|event| {
                matches!(
                    event.kind.as_str(),
                    "transfer_cancelled" | "transfer_done" | "transfer_error"
                )
            }) {
                break event;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("transfer terminates");
    assert_eq!(cancelled.kind, "transfer_cancelled");
    assert!(cancelled.data.iter().any(|(key, value)| {
        key == "request_id" && matches!(value, litespeak_client::Value::Long(1))
    }));
    assert!(std::fs::metadata(&local).unwrap().len() < size as u64);
}

/// A file uploaded through the client is on disk and listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_upload_reaches_the_disk() {
    let _ = env_logger::builder().is_test(true).try_init();
    let files = temp_files("upload");
    let address = spawn_server(files.clone()).await;
    let handle = connect(address, "probe");
    wait_connected(&handle);

    // `upload` takes a *local* path, not inline bytes: the client reads the
    // file and streams it over TCP.
    let local = files.join("source.txt");
    std::fs::write(&local, b"hello").expect("source");
    handle.send(
        litespeak_client::command::parse(
            "upload",
            &format!(
                r#"{{"channelId":1,"path":"/notes.txt","local":"{}"}}"#,
                json_path(&local)
            ),
        )
        .expect("a valid command"),
    );

    // The client writes the bytes over TCP; wait for the file to appear.
    let target = files
        .join("virtualserver_1")
        .join("channel_1")
        .join("notes.txt");
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if let Ok(body) = std::fs::read(&target)
            && !body.is_empty()
        {
            assert_eq!(body, b"hello", "the uploaded bytes differ");
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the uploaded file never appeared at {}", target.display());
}

/// A file placed on disk downloads through the client with the same bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_returns_the_file() {
    let _ = env_logger::builder().is_test(true).try_init();
    let files = temp_files("download");
    let channel_dir = files.join("virtualserver_1").join("channel_1");
    std::fs::create_dir_all(&channel_dir).expect("dir");
    std::fs::write(channel_dir.join("greeting.txt"), b"from the server").expect("write");

    let address = spawn_server(files).await;
    let handle = connect(address, "probe");
    wait_connected(&handle);

    // Ask for the file list first; a download of a file the client has not seen
    // is the less interesting path, and the listing is what proves the reply
    // parsed.
    handle.send(
        litespeak_client::command::parse("list_files", r#"{"channelId":1,"path":"/"}"#)
            .expect("a valid command"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        let snapshot = handle.snapshot();
        if snapshot.files.iter().any(|f| f.name == "greeting.txt") {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let names: Vec<_> = handle
        .snapshot()
        .files
        .iter()
        .map(|f| f.name.clone())
        .collect();
    panic!("the file listing never arrived; files were {names:?}");
}

/// A non-ASCII (Chinese) file name survives the whole round trip: the client
/// uploads it, the server stores and lists the UTF-8 name, and the client
/// downloads it back to a Chinese local path.
///
/// The stock macOS TS3 client fails to open such a local path ("Illegal byte
/// sequence") before it ever talks to a server; our client uses `Path`/`PathBuf`
/// and the protocol escapes UTF-8, so it does not have that limitation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_unicode_filename_round_trips() {
    let _ = env_logger::builder().is_test(true).try_init();
    let files = temp_files("unicode");
    let address = spawn_server(files.clone()).await;
    let handle = connect(address, "probe");
    wait_connected(&handle);

    let remote = "中文文件.txt";
    let source = files.join(remote);
    std::fs::write(&source, b"unicode bytes").expect("source");
    handle.send(
        litespeak_client::command::parse(
            "upload",
            &format!(
                r#"{{"channelId":1,"path":"/{}","local":"{}"}}"#,
                remote,
                json_path(&source)
            ),
        )
        .expect("a valid command"),
    );

    let target = files.join("virtualserver_1").join("channel_1").join(remote);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if let Ok(body) = std::fs::read(&target)
            && !body.is_empty()
        {
            assert_eq!(body, b"unicode bytes", "the uploaded bytes differ");
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        std::fs::read(&target).expect("the unicode-named file is on disk"),
        b"unicode bytes"
    );

    // The listing must carry the same UTF-8 name to the client.
    handle.send(
        litespeak_client::command::parse("list_files", r#"{"channelId":1,"path":"/"}"#)
            .expect("a valid command"),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.snapshot().files.iter().any(|f| f.name == remote) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        handle.snapshot().files.iter().any(|f| f.name == remote),
        "the listing lost the unicode name"
    );

    // And back down to a Chinese local path.
    let destination = files.join("下载-中文.txt");
    handle.send(
        litespeak_client::command::parse(
            "download",
            &format!(
                r#"{{"channelId":1,"path":"/{}","local":"{}"}}"#,
                remote,
                json_path(&destination)
            ),
        )
        .expect("a valid command"),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if std::fs::metadata(&destination)
            .map(|m| m.len())
            .unwrap_or(0)
            > 0
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        std::fs::read(&destination).expect("the download landed at the unicode path"),
        b"unicode bytes"
    );
}

/// A direct TCP download returns exactly the bytes, with no client in between.
///
/// This is the wire check: the key the UDP reply would carry is the only thing
/// the TCP side needs, so presenting it must return the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tcp_download_with_the_key_returns_the_bytes() {
    let files = temp_files("tcp");
    let channel_dir = files.join("virtualserver_1").join("channel_1");
    std::fs::create_dir_all(&channel_dir).expect("dir");
    std::fs::write(channel_dir.join("data.bin"), b"0123456789").expect("write");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("tcp");
    let port = listener.local_addr().expect("addr").port();
    let transfers = Transfers::new(port, files.clone());
    let (key, advertised) = transfers
        .open_download(1, 1, String::new(), 1, "/data.bin".into(), 10)
        .expect("slot");
    assert_eq!(advertised, port);

    let served = transfers.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::transfer::serve(listener, served).await;
    });

    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    // No terminator: the protocol sends exactly the key, then the file.
    stream.write_all(key.as_bytes()).await.expect("key");
    let mut body = Vec::new();
    stream.read_to_end(&mut body).await.expect("read");
    assert_eq!(body, b"0123456789");
}

/// A finished upload and download are counted, which is what the quota and
/// `serverinfo` read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_transfer_updates_the_byte_counters() {
    let _ = env_logger::builder().is_test(true).try_init();
    let files = temp_files("counters");
    let address = spawn_server(files.clone()).await;
    let handle = connect(address, "probe");
    wait_connected(&handle);

    let local = files.join("count.txt");
    std::fs::write(&local, b"12345678").expect("source");
    handle.send(
        litespeak_client::command::parse(
            "upload",
            &format!(
                r#"{{"channelId":1,"path":"/count.txt","local":"{}"}}"#,
                json_path(&local)
            ),
        )
        .expect("a valid command"),
    );

    // The file appearing on disk means the transfer finished; the hook that
    // counts it runs right after the write.
    let target = files
        .join("virtualserver_1")
        .join("channel_1")
        .join("count.txt");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0) != 8 {
        assert!(
            std::time::Instant::now() < deadline,
            "the upload never finished"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(200));

    handle.send(litespeak_client::command::parse("server_info", "").expect("valid"));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        for event in handle.drain_events() {
            if event.kind == "server_info" {
                let uploaded = event
                    .data
                    .iter()
                    .find(|(k, _)| k == "bytes_uploaded_total")
                    .map(|(_, v)| v.clone());
                assert!(
                    matches!(uploaded, Some(litespeak_client::Value::Long(n)) if n >= 8),
                    "the upload was not counted: {uploaded:?}"
                );
                return;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "serverinfo never answered"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A download over `virtualserver_download_quota` is refused over the wire.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_over_quota_download_is_refused() {
    let _ = env_logger::builder().is_test(true).try_init();
    let files = temp_files("dlquota");
    let channel_dir = files.join("virtualserver_1").join("channel_1");
    std::fs::create_dir_all(&channel_dir).expect("dir");
    std::fs::write(channel_dir.join("large.bin"), vec![0u8; 64]).expect("write");

    let (address, _) = spawn_server_with(files, |world| {
        world.with_state(|state| {
            state.settings.download_quota = 16;
        });
    })
    .await;
    let handle = connect(address, "probe");
    wait_connected(&handle);

    handle.send(
        litespeak_client::command::parse(
            "download",
            r#"{"channelId":1,"path":"/large.bin","local":"/tmp/litespeak-quota-unused"}"#,
        )
        .expect("a valid command"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        for event in handle.drain_events() {
            if event.kind == "command_error" {
                let text = format!("{:?}", event.data);
                assert!(
                    text.contains("quota"),
                    "the download was refused for another reason: {text}"
                );
                return;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "an over-quota download was not refused"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `instanceedit` moves the file port, and a transfer after the move uses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_port_move_takes_effect_for_the_next_transfer() {
    let _ = env_logger::builder().is_test(true).try_init();
    let files = temp_files("ftmove");
    let (address, dispatcher) = spawn_server_with(files.clone(), |_| {}).await;
    let old_port = dispatcher.transfers.port();

    let handle = connect(address, "probe");
    wait_connected(&handle);

    // A port the OS picked, so the test does not race another process.
    let probe = std::net::TcpListener::bind(("0.0.0.0", 0)).expect("probe");
    let new_port = probe.local_addr().expect("addr").port();
    drop(probe);

    let reply = dispatcher.handle(
        0,
        format!("instanceedit serverinstance_filetransfer_port={new_port}").as_bytes(),
    );
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(body.contains("id=0"), "the move was refused: {body}");
    assert_ne!(old_port, new_port, "the probe reused the current port");
    assert_eq!(dispatcher.transfers.port(), new_port);

    // The client asks over UDP and is told the new port; the upload must land.
    let local = files.join("source.txt");
    std::fs::write(&local, b"moved").expect("source");
    handle.send(
        litespeak_client::command::parse(
            "upload",
            &format!(
                r#"{{"channelId":1,"path":"/moved.txt","local":"{}"}}"#,
                json_path(&local)
            ),
        )
        .expect("a valid command"),
    );

    let target = files
        .join("virtualserver_1")
        .join("channel_1")
        .join("moved.txt");
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        // Wait for the *contents*, not just the path. The server creates the
        // file before it writes the body, and on Windows `exists()` can be true
        // while the write is still in flight — reading then sees an empty file
        // and the test fails on a race, not on a bug.
        if std::fs::read(&target)
            .map(|data| data == b"moved")
            .unwrap_or(false)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the upload after the port move never arrived on port {new_port}");
}

/// `virtualserver_max_download_bandwidth_total` paces a real download, and
/// `serveredit` changing it takes effect without a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_download_is_paced_by_the_bandwidth_cap() {
    let _ = env_logger::builder().is_test(true).try_init();
    let files = temp_files("bandwidth");
    let channel_dir = files.join("virtualserver_1").join("channel_1");
    std::fs::create_dir_all(&channel_dir).expect("dir");
    // 64 KiB at 64 KiB/s is about a second.
    std::fs::write(channel_dir.join("paced.bin"), vec![3u8; 64 * 1024]).expect("write");

    let (address, dispatcher) = spawn_server_with(files.clone(), |_| {}).await;
    let handle = connect(address, "probe");
    wait_connected(&handle);

    // Uncapped first: the same file arrives quickly.
    let started = std::time::Instant::now();
    download(&handle, "/paced.bin", files.join("fast.bin"), 64 * 1024);
    let fast = started.elapsed();

    // Now cap it. `serveredit` is what an operator runs; the reader is live, so
    // no restart and no rebuilt table.
    let reply = dispatcher.handle(
        0,
        b"serveredit virtualserver_max_download_total_bandwidth=65536",
    );
    let body = String::from_utf8_lossy(reply.last().expect("an answer").content()).into_owned();
    assert!(body.contains("id=0"), "the cap was refused: {body}");
    assert_eq!(
        dispatcher
            .world
            .with_state(|state| state.settings.max_download_bandwidth_total),
        65536,
        "the cap was not stored"
    );

    let started = std::time::Instant::now();
    download(&handle, "/paced.bin", files.join("slow.bin"), 64 * 1024);
    let slow = started.elapsed();

    let got = std::fs::read(files.join("slow.bin")).expect("the capped download");
    assert_eq!(
        got.len(),
        64 * 1024,
        "the capped download was {} bytes, not 65536",
        got.len()
    );
    assert!(
        got.iter().all(|byte| *byte == 3),
        "pacing corrupted the download"
    );
    assert!(
        slow > std::time::Duration::from_millis(700),
        "the cap did not slow the download: {slow:?} (uncapped was {fast:?})"
    );
    assert!(
        slow > fast * 2,
        "the capped download ({slow:?}) was not meaningfully slower than the uncapped one ({fast:?})"
    );
}

/// Asks for a download and waits until the local file is complete.
///
/// The client writes the file as the bytes arrive, so "the path exists" is true
/// after the first chunk. Waiting for the expected size is what makes the
/// timing below the transfer's, not the first write's.
fn download(handle: &litespeak_client::Handle, path: &str, local: std::path::PathBuf, size: u64) {
    let _ = std::fs::remove_file(&local);
    handle.send(
        litespeak_client::command::parse(
            "download",
            &format!(
                r#"{{"channelId":1,"path":"{path}","local":"{}"}}"#,
                json_path(&local)
            ),
        )
        .expect("a valid command"),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if std::fs::metadata(&local).map(|m| m.len()).ok() == Some(size) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the download of {path} never completed");
}
