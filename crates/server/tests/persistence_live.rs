//! A restart is the same server.
//!
//! Without persistence every restart is a different server: the channels someone
//! built are gone, the client database is empty, and the identity — the UID a
//! client pins — changes. This test starts a real server process, connects a real
//! client, makes a change, restarts the process on the same state file, and
//! checks the change and the identity survived.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use litespeak_core::{ConnectParams, Handle, Snapshot};

/// A temporary directory for one test's state file.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("litespeak-persist-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// A running server process, killed on drop.
struct Server {
    child: Child,
    address: SocketAddr,
}

impl Server {
    /// Starts the built binary on an ephemeral port.
    fn start(state: &PathBuf) -> Self {
        // Pick a free port by binding and dropping; the server rebinds it.
        let probe = std::net::UdpSocket::bind("127.0.0.1:0").expect("probe");
        let port = probe.local_addr().expect("addr").port();
        drop(probe);

        // The file-transfer port has to be free too, and two tests running in
        // parallel must not fight over the default one.
        let probe_ft = std::net::TcpListener::bind("127.0.0.1:0").expect("probe ft");
        let ft_port = probe_ft.local_addr().expect("addr").port();
        drop(probe_ft);

        let child = Command::new(env!("CARGO_BIN_EXE_litespeak-server"))
            .arg(format!("127.0.0.1:{port}"))
            .env("LITESPEAK_SERVER_STATE", state)
            .env("LITESPEAK_FT_PORT", ft_port.to_string())
            .env(
                "LITESPEAK_FILES_DIR",
                state
                    .parent()
                    .unwrap_or(std::path::Path::new("."))
                    .join("files"),
            )
            .env("RUST_LOG", "warn")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the server binary starts");
        let address: SocketAddr = format!("127.0.0.1:{port}").parse().expect("addr");
        Server { child, address }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Both tests start a real process; running them at once is what made the
/// UID check flaky, because a port taken by the sibling looks like a server that
/// never answered. One at a time is the honest fix.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn connect(address: SocketAddr, nickname: &str) -> Handle {
    Handle::create(ConnectParams {
        address: address.to_string(),
        identity: String::new(),
        nickname: nickname.to_string(),
        ..Default::default()
    })
    .expect("the handle starts")
}

/// Waits until `done` holds, draining the client's events.
fn wait_for(handle: &Handle, what: &str, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    loop {
        for _ in handle.drain_events() {}
        let snapshot = handle.snapshot();
        if done(&snapshot) {
            return snapshot;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "{what} did not happen; server name `{}`, {} channels",
                snapshot.server.name,
                snapshot.channels.len()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A channel created before the restart is there after it.
#[test]
fn a_channel_survives_a_restart() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp_dir("channel");
    let state = dir.join("server.json");

    let server = Server::start(&state);
    let handle = connect(server.address, "probe");
    wait_for(&handle, "connect", |s| {
        s.connected && !s.channels.is_empty()
    });

    handle.send(
        litespeak_core::command::parse(
            "channel_create",
            r#"{"name":"Persisted","permanent":true}"#,
        )
        .expect("a valid command"),
    );
    wait_for(&handle, "the channel to appear", |s| {
        s.channels.iter().any(|c| c.name == "Persisted")
    });

    // The state file is written on a timer, so the process has to stay alive
    // until it fires. Killing it first is what made this test measure nothing.
    std::thread::sleep(Duration::from_secs(7));
    let saved = std::fs::read_to_string(&state).unwrap_or_default();
    assert!(
        saved.contains("Persisted"),
        "the created channel never reached the state file"
    );
    drop(handle);
    drop(server);

    let server = Server::start(&state);
    let handle = connect(server.address, "probe");
    let snapshot = wait_for(&handle, "reconnect", |s| {
        s.connected && s.channels.iter().any(|c| c.name == "Persisted")
    });

    assert!(
        snapshot.channels.iter().any(|c| c.name == "Persisted"),
        "the created channel did not survive the restart: {:?}",
        snapshot
            .channels
            .iter()
            .map(|c| &c.name)
            .collect::<Vec<_>>()
    );
}

/// The identity is stable across a restart, which is what a client pins.
#[test]
fn the_identity_survives_a_restart() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp_dir("identity");
    let state = dir.join("server.json");

    let server = Server::start(&state);
    let handle = connect(server.address, "probe");
    wait_for(&handle, "connect", |s| s.connected);
    let before = server_uid(&handle);
    drop(handle);
    drop(server);
    std::thread::sleep(Duration::from_secs(1));

    let server = Server::start(&state);
    let handle = connect(server.address, "probe");
    wait_for(&handle, "reconnect", |s| s.connected);
    let after = server_uid(&handle);

    assert!(!before.is_empty(), "the first run reported no UID");
    assert_eq!(before, after, "the server UID changed across the restart");
}

/// The UID the client learned, from a fresh `server_info` answer.
///
/// The UID is not on the `connected` event, and `server_info` is a nameless reply
/// the client pairs by `return_code`, so the answer arrives as a `server_info`
/// event. Asking again here is safe: a second request gets its own reply.
fn server_uid(handle: &Handle) -> String {
    handle.send(litespeak_core::command::parse("server_info", "").expect("valid"));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        for event in handle.drain_events() {
            if event.kind != "server_info" {
                continue;
            }
            if let Some((_, litespeak_core::Value::Str(uid))) =
                event.data.iter().find(|(name, _)| name == "uid")
            {
                if !uid.is_empty() {
                    return uid.clone();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    String::new()
}
