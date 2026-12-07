//! The join push reaches the client in the order a stock server uses.
//!
//! This is the one thing the other live tests cannot catch. They connect the
//! real `litespeak-client` client, whose bookkeeping layer applies every message
//! it parses no matter what state the connection is in. A TeamSpeak 6 client
//! does not: it refuses a book notification that arrives before `channellist`
//! has moved it to "establishing", answers `not connected` (0x0702), stops
//! acknowledging, and drops the connection 30 s later. So a server that sends
//! `notifycliententerview` first connects fine here and fails on every real
//! client — which is exactly what shipped.
//!
//! The assertion is on the wire order the server logs, not on the client's
//! verdict: `log_outgoing` names every `S2C` command as it is sent, so the
//! sequence is what the client would have received. The logger is installed for
//! the whole test binary and this file holds one test, so nothing else competes
//! for it.
//!
//! The official order, captured from a 3.13.9 server, is:
//! `initserver`, landing `channellist`, `notifycliententerview`, the rest of the
//! tree, `channellistfinished`.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_server::commands::ServerConfig;
use litespeak_server::world::{Channel, World};

/// Records the `S2C` command names the server logs, in send order.
static SENT: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Recorder;

impl log::Log for Recorder {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let message = record.args().to_string();
        // `log_outgoing` writes `S2C <name>` (and, for a few commands, the body
        // after the name). Only the name matters here; the body logs start with
        // `S2C channellist body`, which the split below leaves as "channellist".
        let Some(rest) = message.strip_prefix("S2C ") else {
            return;
        };
        let name = rest.split_whitespace().next().unwrap_or("").to_string();
        if name.is_empty() {
            return;
        }
        SENT.lock().unwrap().push(name);
    }

    fn flush(&self) {}
}

static RECORDER: Recorder = Recorder;

/// Starts a server on an ephemeral port.
async fn spawn_server() -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let world = World::new();
    // Seed one member in a channel other than the landing channel. Their enter
    // view carries that channel id, so it must not reach the joining client
    // before the rest of the tree.
    world.with_state(|state| {
        let mut second = Channel::default_channel();
        second.id = 2;
        second.name = "Second".into();
        second.is_default = false;
        second.order = 1;
        state.channels.insert(second.id, second);
        let (other_id, _) =
            state.add_client("other".into(), "other".into(), String::new(), String::new());
        if let Some(other) = state.clients.get_mut(&other_id) {
            other.channel = 2;
        }
    });
    let config = ServerConfig::default();

    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, _finished| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            tokio::spawn(async move {
                let _ = litespeak_server::session::serve(udp, peer, addr, incoming, world, config)
                    .await;
            });
        })
        .await;
    });

    addr
}

/// The enter view follows the landing `channellist`, not the other way round.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_enter_view_follows_the_channel_list() {
    let _ = log::set_logger(&RECORDER);
    log::set_max_level(log::LevelFilter::Trace);

    let addr = spawn_server().await;
    let handle = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "order".into(),
        ..Default::default()
    })
    .expect("the handle starts");

    // Wait for the join to finish: the client is connected and has its own row.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() && !handle.snapshot().users.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(handle.is_connected(), "the client never connected");
    // The join push is queued right after the client's own row; give the last
    // packets a moment to be logged before reading the sequence.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let sent = SENT.lock().unwrap().clone();
    let position = |name: &str| sent.iter().position(|n| n == name);

    let initserver = position("initserver")
        .unwrap_or_else(|| panic!("no initserver in the join push: {sent:?}"));
    let first_list = position("channellist")
        .unwrap_or_else(|| panic!("no channellist in the join push: {sent:?}"));
    let enter = position("notifycliententerview")
        .unwrap_or_else(|| panic!("no notifycliententerview in the join push: {sent:?}"));
    let finished = position("channellistfinished")
        .unwrap_or_else(|| panic!("no channellistfinished in the join push: {sent:?}"));

    assert!(
        initserver < first_list,
        "the channel list must follow initserver: {sent:?}"
    );
    assert!(
        first_list < enter,
        "the enter view must follow the landing channellist; a real client \
         refuses it with `not connected` otherwise: {sent:?}"
    );
    assert!(
        enter < finished,
        "channellistfinished must come after the enter view: {sent:?}"
    );
    // Every member enter view, including the seeded member in channel 2, must
    // come after the whole tree. A client that has only the landing channel
    // rejects a member in another channel with invalid channelID otherwise.
    let last_list = sent
        .iter()
        .rposition(|n| n == "channellist")
        .unwrap_or_else(|| panic!("no channellist in the join push: {sent:?}"));
    let last_enter = sent
        .iter()
        .rposition(|n| n == "notifycliententerview")
        .unwrap_or_else(|| panic!("no notifycliententerview in the join push: {sent:?}"));
    assert!(
        last_list < last_enter,
        "a member enter view reached the client before the rest of the tree: {sent:?}"
    );
}
