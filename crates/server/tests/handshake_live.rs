//! A real litespeak client completes the handshake against this server.
//!
//! This is the test the whole crate exists to pass. Every layer below it can be
//! unit tested — the licence derives to the right point, `Init1` echoes the right
//! bytes — and the connection can still fail in the one way that matters: the two
//! sides disagree about a value they each compute independently.
//!
//! Using `litespeak-core` rather than a hand-written client is deliberate. A
//! mock would encode the same assumptions as the server and agree with it; the
//! real client is what has to be convinced.
//!
//! What is asserted is the client's own verdict: `Handle` reports connected only
//! after `initserver` parsed and its book filled in, which cannot happen unless
//! the IV, the client id and the licence chain all agreed.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_server::commands::ServerConfig;
use litespeak_server::world::World;

/// Starts a server on an ephemeral port and returns its address.
async fn spawn_server() -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let local = addr;
    let world = World::new();
    let config = ServerConfig::default();

    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            tokio::spawn(async move {
                if let Err(e) =
                    litespeak_server::session::serve(udp, peer, local, incoming, world, config)
                        .await
                {
                    log::info!("session for {peer} ended: {e}");
                }
            });
        })
        .await;
    });

    addr
}

/// The client connects, and says so itself.
///
/// `Handle::create` starts its own thread, so the client side is driven by
/// draining its events until it reports connected or the deadline passes. The
/// assertion is on the client's own flag: a server that answered with the wrong
/// key would still produce events, just never a connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_client_completes_the_handshake() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;

    let handle = litespeak_core::Handle::create(litespeak_core::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "probe".to_string(),
        ..Default::default()
    })
    .expect("the handle starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(
        handle.is_connected(),
        "the client never reported a connection; the handshake did not complete"
    );
}

/// After connecting, the client sees itself in the member list.
///
/// This is the first check that the *world* is wired to the connection, not just
/// the handshake: the member comes from `notifycliententerview` and the snapshot's
/// book, both of which only exist once commands are being dispatched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_client_sees_itself_in_the_world() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;

    let handle = litespeak_core::Handle::create(litespeak_core::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "probe".to_string(),
        ..Default::default()
    })
    .expect("the handle starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() && !handle.snapshot().users.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let snapshot = handle.snapshot();
    assert!(
        handle.is_connected(),
        "the client never reported a connection"
    );
    assert!(
        !snapshot.users.is_empty(),
        "the member list is empty; the server never announced the client to itself"
    );
    assert!(
        snapshot.users.iter().any(|u| u.nickname == "probe"),
        "the member list does not contain the connected client: {:?}",
        snapshot
            .users
            .iter()
            .map(|u| &u.nickname)
            .collect::<Vec<_>>()
    );
}

/// Two clients see each other.
///
/// A one-client test cannot tell "the world works" from "the world echoes my own
/// packet back", so the second client is what proves the broadcast path: the
/// first one must learn about the second through `notifycliententerview`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_clients_see_each_other() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;

    let mut handles = Vec::new();
    for nickname in ["first", "second"] {
        handles.push(
            litespeak_core::Handle::create(litespeak_core::ConnectParams {
                address: addr.to_string(),
                identity: String::new(),
                nickname: nickname.to_string(),
                ..Default::default()
            })
            .expect("the handle starts"),
        );
    }

    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    let mut both_see_two = false;
    while std::time::Instant::now() < deadline {
        let mut counts = Vec::new();
        for handle in &handles {
            for _ in handle.drain_events() {}
            counts.push(handle.snapshot().users.len());
        }
        if counts.iter().all(|&n| n >= 2) {
            both_see_two = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    for (i, handle) in handles.iter().enumerate() {
        let names: Vec<String> = handle
            .snapshot()
            .users
            .iter()
            .map(|u| u.nickname.clone())
            .collect();
        assert!(
            both_see_two,
            "client {i} sees {names:?}, expected both members"
        );
    }
}
