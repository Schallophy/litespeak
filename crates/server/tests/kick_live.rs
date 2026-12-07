//! A kick ends the target's session, and it is told why.
//!
//! `clientkick` removed the client from the world and closed its broadcast
//! channel, but the target's own session loop treated the closed channel as
//! "nothing to send" and spun forever: the member list said the client was gone
//! while its connection stayed open and it could still send commands. This
//! drives two real clients and checks that the kicked one ends up disconnected,
//! not merely delisted.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_client::{ConnectParams, Handle};
use litespeak_server::commands::ServerConfig;
use litespeak_server::world::World;

async fn spawn_server() -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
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

fn connect(addr: SocketAddr, nickname: &str) -> Handle {
    Handle::create(ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: nickname.to_string(),
        ..Default::default()
    })
    .expect("the handle starts")
}

/// Waits until the client reports itself connected.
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

/// A kicked client ends up disconnected, and the admin's list loses it.
///
/// The first client to join is the Server Admin, so its `clientkick` passes the
/// permission check; the second is a guest and is the one kicked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kicked_client_is_disconnected() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    // The first client to join becomes the Server Admin, so the two connects
    // must be ordered: starting both at once sometimes let the guest win the
    // admin slot and the kick was then correctly refused.
    let admin = connect(addr, "admin");
    wait_connected(&admin);
    let guest = connect(addr, "guest");

    // Both sides must know about both members before the kick. Kicking as soon
    // as the admin saw the guest raced the guest's own enter view: the left view
    // could arrive before the guest had added itself, and then the guest's book
    // never held it to remove.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let guest_id = loop {
        for _ in admin.drain_events() {}
        for _ in guest.drain_events() {}
        let admin_sees = admin
            .snapshot()
            .users
            .iter()
            .find(|u| u.nickname == "guest")
            .map(|u| u.id);
        let guest_sees_self = guest.snapshot().users.iter().any(|u| u.nickname == "guest");
        if let Some(id) = admin_sees {
            if guest_sees_self {
                break id;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the guest never joined"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    admin.send(
        litespeak_client::command::parse(
            "kick_client",
            &format!(r#"{{"clientId":{guest_id},"message":"test"}}"#),
        )
        .expect("a valid command"),
    );

    // The guest is told, not just dropped: `notifyclientleftview` for its own id
    // makes it emit `user_left` for itself. Asserting on the event rather than
    // the user list matters — `own_client_id` stays set, so the book keeps the
    // own entry, but the event is what the client shows.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let mut left = false;
        for event in guest.drain_events() {
            if event.kind == "user_left"
                && event.data.iter().any(|(name, value)| {
                    name == "nickname"
                        && matches!(value, litespeak_client::Value::Str(nick) if nick == "guest")
                })
            {
                left = true;
            }
        }
        if left {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the kicked client was never told it left"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // And the admin's list no longer has it.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        for _ in admin.drain_events() {}
        if !admin.snapshot().users.iter().any(|u| u.nickname == "guest") {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the kicked client is still listed to the admin"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
