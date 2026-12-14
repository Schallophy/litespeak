//! A direct message reaches its recipient and nobody else.
//!
//! Channel chat and server chat were relayed, but a `targetmode=1` message was
//! dropped on the floor: the sender got its own echo and the target never saw
//! anything. A shell renders the echo, so it looked delivered. This drives two
//! real clients and checks the target receives it — and a third client in the
//! same channel does not.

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

/// Finds a client id in `handle`'s member list.
fn client_id_of(handle: &Handle, nickname: &str) -> Option<i32> {
    handle
        .snapshot()
        .users
        .iter()
        .find(|u| u.nickname == nickname)
        .map(|u| u.id)
}

/// Waits until both members are known to both clients.
fn wait_for_members(handles: &[&Handle]) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        for handle in handles {
            for _ in handle.drain_events() {}
        }
        let ready = handles
            .iter()
            .all(|h| h.snapshot().users.len() == handles.len());
        if ready {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the members never appeared"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_direct_message_reaches_only_its_target() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    // Connect one at a time: the first client becomes the admin, and the ids
    // must be predictable for the assertion.
    let sender = connect(addr, "sender");
    wait_connected(&sender);
    let target = connect(addr, "target");
    wait_connected(&target);
    let bystander = connect(addr, "bystander");
    wait_connected(&bystander);

    let all = [&sender, &target, &bystander];
    wait_for_members(&all);

    let target_id = client_id_of(&sender, "target").expect("the target is known");
    sender.send(
        litespeak_client::command::parse(
            "send_text",
            &format!(r#"{{"target":"client","clientId":{target_id},"message":"psst"}}"#),
        )
        .expect("a valid command"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut delivered = false;
    let mut accepted = false;
    let mut leaked = false;
    loop {
        accepted |= sender
            .drain_events()
            .iter()
            .any(|event| is_text_receipt(event, "command_ok"));
        leaked |= bystander
            .drain_events()
            .iter()
            .any(|event| event.kind == "text_message");
        for event in target.drain_events() {
            if event.kind == "text_message"
                && event.data.iter().any(
                    |(name, value)| matches!(value, litespeak_client::Value::Str(text) if name == "message" && text == "psst"),
                )
            {
                delivered = true;
            }
        }
        if delivered && accepted {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the direct message was not both acknowledged and delivered"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // The bystander, in the same channel, must not have received it. Collect
    // what it saw before the drain so a late copy is caught.
    leaked |= bystander.drain_events().into_iter().any(|event| {
        event.kind == "text_message"
            && event.data.iter().any(
                |(name, value)| matches!(value, litespeak_client::Value::Str(text) if name == "message" && text == "psst"),
            )
    });
    assert!(!leaked, "the direct message leaked to a bystander");
}

fn is_text_receipt(event: &litespeak_client::QueuedEvent, kind: &str) -> bool {
    event.kind == kind
        && event.data.iter().any(|(name, value)| {
            matches!(value, litespeak_client::Value::Str(command) if name == "command" && command == "send_text")
        })
        && event.data.iter().any(|(name, _)| name == "command_id")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_direct_message_has_a_text_command_error() {
    let addr = spawn_server().await;
    let sender = connect(addr, "Alice");
    wait_connected(&sender);
    sender.send(
        litespeak_client::command::parse(
            "send_text",
            r#"{"target":"client","clientId":65535,"message":"hello"}"#,
        )
        .expect("valid command for an absent client"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if sender
            .drain_events()
            .iter()
            .any(|event| is_text_receipt(event, "command_error"))
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "missing send_text error receipt"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
