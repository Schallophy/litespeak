//! A client keeps its connection when its UDP source address changes.
//!
//! A network outage can change the client's NAT mapping or local port before
//! the transport timeout. The client still holds the session keys and keeps
//! sending, so the server should follow it to the new source address instead of
//! treating it as an unknown peer and waiting for both sides to time out.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_client::{ConnectParams, Handle};
use litespeak_server::commands::ServerConfig;
use litespeak_server::world::World;

async fn spawn_server() -> (SocketAddr, Arc<World>) {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let world = World::new();
    let config = ServerConfig::default();
    let returned = world.clone();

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

    (addr, returned)
}

/// A UDP relay in front of the server whose server-facing socket can be
/// replaced. The client keeps talking to the same relay address; only the
/// source port the server sees changes, like a NAT rebind after an outage.
async fn spawn_relay(server: SocketAddr) -> (SocketAddr, tokio::sync::mpsc::UnboundedSender<()>) {
    let front = UdpSocket::bind("127.0.0.1:0").await.expect("front bind");
    let front_addr = front.local_addr().expect("front addr");
    let upstream = UdpSocket::bind("127.0.0.1:0").await.expect("upstream bind");
    let (rebind_tx, mut rebind_rx) = tokio::sync::mpsc::unbounded_channel::<()>();

    tokio::spawn(async move {
        let mut upstream = upstream;
        let mut client: Option<SocketAddr> = None;
        let mut client_buf = vec![0u8; 4096];
        let mut server_buf = vec![0u8; 4096];
        loop {
            tokio::select! {
                received = front.recv_from(&mut client_buf) => {
                    let Ok((len, from)) = received else { return };
                    client = Some(from);
                    let _ = upstream.send_to(&client_buf[..len], server).await;
                }
                received = upstream.recv_from(&mut server_buf) => {
                    let Ok((len, _)) = received else { continue };
                    if let Some(from) = client {
                        let _ = front.send_to(&server_buf[..len], from).await;
                    }
                }
                Some(()) = rebind_rx.recv() => {
                    // The old mapping is gone. Packets sent to it are lost,
                    // exactly as after a NAT rebind.
                    if let Ok(next) = UdpSocket::bind("127.0.0.1:0").await {
                        upstream = next;
                    }
                }
            }
        }
    });

    (front_addr, rebind_tx)
}

fn wait_connected(handle: &Handle) {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_established_client_roams_to_a_new_udp_source_port() {
    let _ = env_logger::builder().is_test(true).try_init();
    let (server, world) = spawn_server().await;
    let (relay, rebind) = spawn_relay(server).await;

    let handle = Handle::create(ConnectParams {
        address: relay.to_string(),
        identity: String::new(),
        nickname: "roam-probe".to_string(),
        ..Default::default()
    })
    .expect("the handle starts");
    wait_connected(&handle);
    // Let the join window finish and the session register its routing tokens.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let original_id = world.with_state(|state| {
        assert_eq!(state.clients.len(), 1);
        *state.clients.keys().next().expect("one client")
    });

    // Change the source port the server sees while the client keeps its
    // session. It pings every second, which should move the connection.
    rebind.send(()).expect("relay is running");

    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    while std::time::Instant::now() < deadline {
        for event in handle.drain_events() {
            assert_ne!(
                event.kind, "disconnected",
                "the client dropped after the UDP source changed: {:?}",
                event.data
            );
        }
        assert!(
            world.with_state(|state| state.clients.contains_key(&original_id)),
            "the server dropped the member instead of following it"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        handle.is_connected(),
        "the client never saw the server again"
    );

    // The session must still process commands after the move.
    handle.send(
        litespeak_client::command::parse("set_input_muted", r#"{"muted":true}"#)
            .expect("a valid command"),
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if world.with_state(|state| {
            state
                .clients
                .get(&original_id)
                .is_some_and(|client| client.input_muted)
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        world.with_state(|state| {
            state
                .clients
                .get(&original_id)
                .is_some_and(|client| client.input_muted)
        }),
        "the moved session stopped handling commands"
    );
    assert!(
        world.with_state(|state| state.clients.len() == 1),
        "roaming added or replaced a member"
    );
}
