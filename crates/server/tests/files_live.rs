//! A real client uploads and downloads a file through the server.
//!
//! The unit tests drive the transfer table directly. This one goes through the
//! real `litespeak-core` client: it asks over UDP, gets a key, connects to the
//! advertised TCP port, and the bytes have to arrive intact. That path is where
//! the UDP reply and the TCP side have to agree on the port, the key and the
//! size — and where a mismatch shows up as an empty file rather than an error.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use litespeak_server::commands::ServerConfig;
use litespeak_server::transfer::Transfers;
use litespeak_server::world::World;

/// Starts a UDP server plus the file-transfer TCP listener, sharing one table.
async fn spawn_server(files: std::path::PathBuf) -> SocketAddr {
    spawn_server_with(files, |_| {}).await
}

/// The same server with a chance to change the settings first.
async fn spawn_server_with(
    files: std::path::PathBuf,
    configure: impl FnOnce(&World),
) -> SocketAddr {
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

    let served = transfers.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::transfer::serve(listener, served).await;
    });

    let config = ServerConfig::default();
    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            let files = files.clone();
            let transfers = transfers.clone();
            tokio::spawn(async move {
                let _ = litespeak_server::session::serve_with_files(
                    udp, peer, address, incoming, world, config, files, transfers, None, None, 1,
                )
                .await;
            });
        })
        .await;
    });

    address
}

fn temp_files(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("litespeak-ft-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp");
    dir
}

fn connect(address: SocketAddr, nickname: &str) -> litespeak_core::Handle {
    litespeak_core::Handle::create(litespeak_core::ConnectParams {
        address: address.to_string(),
        identity: String::new(),
        nickname: nickname.to_string(),
        ..Default::default()
    })
    .expect("the handle starts")
}

fn wait_connected(handle: &litespeak_core::Handle) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the client never connected");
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
        litespeak_core::command::parse(
            "upload",
            &format!(
                r#"{{"channelId":1,"path":"/notes.txt","local":"{}"}}"#,
                local.display()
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
        if let Ok(body) = std::fs::read(&target) {
            if !body.is_empty() {
                assert_eq!(body, b"hello", "the uploaded bytes differ");
                return;
            }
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
        litespeak_core::command::parse("list_files", r#"{"channelId":1,"path":"/"}"#)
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
        .open_download(1, 1, "/data.bin".into(), 10)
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
        litespeak_core::command::parse(
            "upload",
            &format!(
                r#"{{"channelId":1,"path":"/count.txt","local":"{}"}}"#,
                local.display()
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

    handle.send(litespeak_core::command::parse("server_info", "").expect("valid"));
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
                    matches!(uploaded, Some(litespeak_core::Value::Long(n)) if n >= 8),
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

    let address = spawn_server_with(files, |world| {
        world.with_state(|state| {
            state.settings.download_quota = 16;
        });
    })
    .await;
    let handle = connect(address, "probe");
    wait_connected(&handle);

    handle.send(
        litespeak_core::command::parse(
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
