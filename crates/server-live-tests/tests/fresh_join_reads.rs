//! Connects the real client stack to *this* server and asks what a fresh client
//! can see.
//!
//! The point is to catch a permission gate that is correct in isolation but
//! breaks a normal join: a client sends `clientlist`, `channellist` and
//! `serverinfo` on connect, and refusing any of them leaves a shell with an
//! empty tree. The commands are driven through the same `Handle` the live tests
//! use, so the wire form is the client's, not a hand-written one.

use std::time::Duration;

use litespeak_server_live_tests::spawn_server;

/// A fresh client joins, and every read it asks for on connect is answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fresh_client_can_see_the_server() {
    let _ = env_logger::builder().is_test(true).try_init();
    let address = spawn_server().await;
    let handle = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: address.to_string(),
        identity: String::new(),
        nickname: "fresh".into(),
        ..Default::default()
    })
    .expect("the handle starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(handle.is_connected(), "the client never connected");

    // Give the connect-time reads time to be answered, collecting refusals.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut refusals = Vec::new();
    while std::time::Instant::now() < deadline {
        for event in handle.drain_events() {
            if event.kind == "command_error" {
                refusals.push(format!("{:?}", event.data));
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let snapshot = handle.snapshot();
    assert!(
        !snapshot.channels.is_empty(),
        "the channel tree is empty: {refusals:?}"
    );
    assert!(
        snapshot.users.iter().any(|c| c.nickname == "fresh"),
        "the client does not see itself: {refusals:?}"
    );
    assert!(
        refusals.is_empty(),
        "a read the client sends on connect was refused: {refusals:?}"
    );
}
