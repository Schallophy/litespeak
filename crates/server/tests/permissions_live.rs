//! A client without the permission is refused, and the refusal says which.
//!
//! A permission system that is only stored and never consulted is worse than
//! none: it looks configured. These drive two real clients — one admin, one
//! guest — and check that the guest's attempt to create a channel is refused
//! while the admin's succeeds, through the real client stack.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_server::commands::ServerConfig;
use litespeak_server::world::World;

async fn spawn_server() -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("addr");
    let world = World::new();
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

fn connect(addr: SocketAddr, nickname: &str) -> litespeak_client::Handle {
    litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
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
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the client never connected");
}

/// The first client is an admin, so its create succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_client_may_create_a_channel() {
    let _ = env_logger::builder().is_test(true).try_init();
    let address = spawn_server().await;
    let handle = connect(address, "admin");
    wait_connected(&handle);

    handle.send(
        litespeak_client::command::parse("channel_create", r#"{"name":"Made by admin"}"#)
            .expect("a valid command"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for event in handle.drain_events() {
            if event.kind == "command_error" {
                panic!("the admin was refused: {:?}", event.data);
            }
        }
        if handle
            .snapshot()
            .channels
            .iter()
            .any(|c| c.name == "Made by admin")
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the admin's channel never appeared");
}

/// The second client is a guest, so an action a guest may not do is refused.
///
/// This is the check that the permission table is actually consulted. Without
/// it every client is an administrator and the whole model is decoration.
///
/// The action is *deleting* the default channel, not creating one: a stock
/// Guest holds `b_channel_create_temporary`, so a guest may make a temporary
/// channel, and a test that expected that to be refused was testing the wrong
/// thing. Deleting a permanent channel needs `b_channel_delete_permanent`,
/// which the Guest group does not have.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_may_not_delete_a_permanent_channel() {
    let _ = env_logger::builder().is_test(true).try_init();
    let address = spawn_server().await;

    // The first client claims the admin slot, so the second is a guest.
    let admin = connect(address, "admin");
    wait_connected(&admin);
    let guest = connect(address, "guest");
    wait_connected(&guest);

    // The default channel is permanent, so deleting it needs the delete
    // permission the Guest group does not hold.
    guest.send(
        litespeak_client::command::parse("channel_delete", r#"{"channelId":1}"#)
            .expect("a valid command"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for event in guest.drain_events() {
            if event.kind == "command_error" {
                // The refusal carries the permission that was missing, which is
                // what a shell shows the user.
                assert!(
                    event
                        .data
                        .iter()
                        .any(|(name, _)| name == "missing_permission"),
                    "the refusal carried no permission: {:?}",
                    event.data
                );
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the guest was neither refused nor allowed");
}
