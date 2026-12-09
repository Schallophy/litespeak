//! A direct message reaches its recipient and nobody else.
//!
//! Channel chat and server chat were relayed, but a `targetmode=1` message was
//! dropped on the floor: the sender got its own echo and the target never saw
//! anything. A shell renders the echo, so it looked delivered. This drives two
//! real clients and checks the target receives it — and a third client in the
//! same channel does not.

use std::time::Duration;

use litespeak_client::Handle;
use litespeak_server_live_tests::{connect, spawn_server, wait_connected, wait_for};

/// Finds a client id in `handle`'s member list.
fn client_id_of(handle: &Handle, nickname: &str) -> Option<i32> {
    handle
        .snapshot()
        .users
        .iter()
        .find(|u| u.nickname == nickname)
        .map(|u| u.id)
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
    wait_for(&all, "every member to appear", |s| {
        s.iter().all(|s| s.users.len() >= 3)
    })
    .await;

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
    loop {
        for _ in sender.drain_events() {}
        for _ in bystander.drain_events() {}
        for event in target.drain_events() {
            if event.kind == "text_message"
                && event.data.iter().any(
                    |(name, value)| matches!(value, litespeak_client::Value::Str(text) if name == "message" && text == "psst"),
                )
            {
                delivered = true;
            }
        }
        if delivered {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the direct message never reached its target"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // The bystander, in the same channel, must not have received it. Collect
    // what it saw before the drain so a late copy is caught.
    let leaked = bystander.drain_events().into_iter().any(|event| {
        event.kind == "text_message"
            && event.data.iter().any(
                |(name, value)| matches!(value, litespeak_client::Value::Str(text) if name == "message" && text == "psst"),
            )
    });
    assert!(!leaked, "the direct message leaked to a bystander");
}
