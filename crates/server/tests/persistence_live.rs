//! A restart is the same server.
//!
//! Without persistence every restart is a different server: the channels someone
//! built are gone, the client database is empty, and the identity — the UID a
//! client pins — changes. This test starts a real server process, connects a real
//! client, makes a change, restarts the process on the same state file, and
//! checks the change and the identity survived.

use std::io::BufRead;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use litespeak_client::{ConnectParams, Handle, Snapshot};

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
    /// Starts the built binary and reads back the ports it bound.
    ///
    /// Binding port `0` and letting the server report what it got is the only
    /// race-free way to start it in parallel: probing for a free port and then
    /// dropping the probe lets any other process take it before the server binds,
    /// which showed up as a server that never answered.
    fn start(state: &PathBuf) -> Self {
        Self::start_on(state, 0)
    }

    /// Starts on an explicit port, for the reconnect case where the client
    /// already holds the old address.
    fn start_on(state: &PathBuf, port: u16) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_litespeak-server"))
            .arg(format!("127.0.0.1:{port}"))
            .env("LITESPEAK_SERVER_STATE", state)
            .env("LITESPEAK_FT_PORT", "0")
            .env("LITESPEAK_QUERY_PORT", "0")
            .env(
                "LITESPEAK_FILES_DIR",
                state
                    .parent()
                    .unwrap_or(std::path::Path::new("."))
                    .join("files"),
            )
            .env("RUST_LOG", "warn")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the server binary starts");

        let stdout = child.stdout.take().expect("stdout");
        let mut lines = std::io::BufReader::new(stdout).lines();
        let port = loop {
            let line = lines
                .next()
                .expect("the server reported its ports")
                .expect("a port line");
            if let Some(port) = line.strip_prefix("litespeak-port ") {
                break port.parse::<u16>().expect("a port");
            }
        };
        let address: SocketAddr = format!("127.0.0.1:{port}").parse().expect("addr");
        // Keep draining stdout so the child never blocks on a full pipe.
        std::thread::spawn(move || for _ in lines {});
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
        litespeak_client::command::parse(
            "channel_create",
            // `permanent` is not a command field; the wire flag rides in
            // `properties`. A temporary channel is deleted when empty and is
            // not saved, so it could not test a restart.
            r#"{"name":"Persisted","properties":{"channel_flag_permanent":"1"}}"#,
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

/// A user who moved out of the default channel is put back there after a
/// reconnect.
///
/// The client stores the channel **name** for `clientinit`, not the `/id`
/// shorthand: the server resolves only names from that field. Without the
/// name, a server restart silently drops everyone into the default channel.
#[test]
fn a_reconnect_keeps_the_moved_channel() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp_dir("reconnect-channel");
    let state = dir.join("server.json");

    let server = Server::start(&state);
    let handle = connect(server.address, "probe");
    wait_for(&handle, "connect", |s| {
        s.connected && !s.channels.is_empty()
    });

    handle.send(
        litespeak_client::command::parse(
            "channel_create",
            r#"{"name":"Moved","properties":{"channel_flag_permanent":"1"}}"#,
        )
        .expect("a valid channel create"),
    );
    let snapshot = wait_for(&handle, "the channel to appear", |s| {
        s.channels.iter().any(|c| c.name == "Moved")
    });
    let channel_id = snapshot
        .channels
        .iter()
        .find(|c| c.name == "Moved")
        .expect("the moved channel")
        .id;

    let join = format!(r#"{{"channelId":{channel_id}}}"#);
    handle.send(
        litespeak_client::command::parse("join_channel", &join).expect("a valid channel join"),
    );
    wait_for(&handle, "the move into Moved", |s| {
        s.own_channel_id == Some(channel_id)
    });

    // The state file is saved on a timer; wait for the channel and the client
    // row to reach it before killing the process.
    std::thread::sleep(Duration::from_secs(8));
    let port = server.address.port();
    drop(server);

    let _server = Server::start_on(&state, port);
    let snapshot = wait_for(&handle, "reconnect into Moved", |s| {
        s.connected && s.own_channel_id == Some(channel_id)
    });
    assert_eq!(
        snapshot.own_channel_id,
        Some(channel_id),
        "the reconnect landed in the default channel"
    );
}

/// The identity is stable across a restart, which is what a client pins.
///
/// The client's UID *is* the public half of this key, so comparing the stored
/// key is the same claim as comparing the UID — and it does not depend on a
/// `server_info` round trip that can race the join. Asking the server for its
/// UID made this test flaky: under the load of the whole suite the request was
/// sometimes sent before the client's connection was ready, and the answer was
/// lost.
#[test]
fn the_identity_survives_a_restart() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp_dir("identity");
    let state = dir.join("server.json");

    let server = Server::start(&state);
    let handle = connect(server.address, "probe");
    wait_for(&handle, "connect", |s| s.connected);
    drop(handle);
    drop(server);

    // The identity is written at startup, so the file already has it.
    let before = stored_identity(&state);
    assert!(!before.is_empty(), "the first run wrote no identity");

    let server = Server::start(&state);
    let handle = connect(server.address, "probe");
    wait_for(&handle, "reconnect", |s| s.connected);
    let after = stored_identity(&state);

    assert_eq!(
        before, after,
        "the server identity changed across the restart"
    );
}

/// A `serveredit` property survives a restart, not just the four that predate
/// the settings block.
#[test]
fn server_settings_survive_a_restart() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp_dir("settings");
    let state = dir.join("server.json");

    let server = Server::start(&state);
    let handle = connect(server.address, "probe");
    wait_for(&handle, "connect", |s| s.connected);

    handle.send(
        litespeak_client::command::parse(
            "server_edit",
            r#"{"properties":{"virtualserver_hostmessage":"Persisted rules"}}"#,
        )
        .expect("a valid command"),
    );
    // The state file is written on a timer; keep the process alive until it has
    // flushed.
    std::thread::sleep(Duration::from_secs(7));
    let saved = std::fs::read_to_string(&state).unwrap_or_default();
    assert!(
        saved.contains("Persisted rules"),
        "the host message never reached the state file"
    );
    drop(handle);
    drop(server);

    // The server writes the file once at startup, from the world it built out
    // of the file it read. Reading it back is deterministic, where asking over
    // the wire raced the reconnect and was flaky.
    let server = Server::start(&state);
    let handle = connect(server.address, "probe");
    wait_for(&handle, "reconnect", |s| s.connected);
    let reloaded = std::fs::read_to_string(&state).unwrap_or_default();
    assert!(
        reloaded.contains("Persisted rules"),
        "the host message was lost when the state was reloaded"
    );
}

/// The `identity` field of the state file.
fn stored_identity(state: &PathBuf) -> String {
    let text = std::fs::read_to_string(state).expect("the state file");
    let value: serde_json::Value = serde_json::from_str(&text).expect("valid json");
    value
        .get("identity")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}
