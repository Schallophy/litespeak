//! A command sent during the join is answered as the joining client.
//!
//! A stock client sends `clientupdate` right after `initserver`. The server
//! holds the first post-init command for up to 100 ms so a book notification
//! does not overtake the reply the client is waiting for. Answering that
//! command as client 0 (the unassigned query identity) made `clientupdate`
//! return `client_invalid_id` (0x0200), which the desktop client shows as
//! "invalid clientID".
//!
//! The client here sends `set_away` as soon as it reports connected, which is
//! when it has parsed `initserver` — the same moment the server's wait window
//! is open.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;

use litespeak_server::commands::ServerConfig;
use litespeak_server::world::World;

/// The server logs every outgoing command; the error this test is about is one
/// of them (`S2C error id=512`). The core client does not surface an
/// uncorrelated error packet, and the desktop client shows it as
/// "invalid clientID", so the log is what proves the fix.
static LOGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Recorder;

impl log::Log for Recorder {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        LOGS.lock().unwrap().push(record.args().to_string());
    }
    fn flush(&self) {}
}

static RECORDER: Recorder = Recorder;

async fn spawn_server() -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let world = World::new();
    let config = ServerConfig::default();

    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, finished| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            tokio::spawn(async move {
                let result =
                    litespeak_server::session::serve(udp, peer, addr, incoming, world, config)
                        .await;
                let _ = finished.send(true);
                if let Err(e) = result {
                    log::info!("session for {peer} ended: {e}");
                }
            });
        })
        .await;
    });

    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_join_time_command_is_answered_as_the_joining_client() {
    let _ = log::set_logger(&RECORDER);
    log::set_max_level(log::LevelFilter::Debug);
    let addr = spawn_server().await;

    let handle = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "early".into(),
        ..Default::default()
    })
    .expect("the handle starts");

    let mut sent = false;
    let mut errors: Vec<(i64, String)> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        for event in handle.drain_events() {
            // The server sends an uncorrelated `error id=512` for this failure,
            // so it does not necessarily arrive as `command_error`; look at
            // every event that carries a numeric code.
            let code =
                event.data.iter().find(|(name, _)| name == "code").and_then(
                    |(_, value)| match value {
                        litespeak_client::Value::Int(code) => Some(i64::from(*code)),
                        litespeak_client::Value::Long(code) => Some(*code),
                        _ => None,
                    },
                );
            if let Some(code) = code {
                let message = event
                    .data
                    .iter()
                    .find(|(name, _)| name == "message")
                    .and_then(|(_, value)| match value {
                        litespeak_client::Value::Str(text) => Some(text.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                errors.push((code, format!("{}: {message}", event.kind)));
            }
        }
        if !sent && handle.is_connected() {
            let command = litespeak_client::command::parse(
                "set_away",
                r#"{"away":true,"message":"joined early"}"#,
            )
            .expect("set_away parses");
            handle.send(command);
            sent = true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert!(sent, "the client never reached `initserver`");
    let logs = LOGS.lock().unwrap().clone();
    let refused = logs
        .iter()
        .any(|line| line.contains("invalid clientID") || line.contains("invalid\\sclientID"));
    assert!(
        !refused,
        "the server refused a join-time command as an invalid clientID: {:?}",
        logs.iter()
            .filter(|l| l.contains("S2C error"))
            .collect::<Vec<_>>()
    );
    // 0x0200 is `client_invalid_id`; a timeout would be 0 and arrive much later
    // than the 8 s window here.
    assert!(
        !errors.iter().any(|(code, _)| *code == 0x0200),
        "a join-time command was refused as an invalid client: {errors:?}"
    );
}
