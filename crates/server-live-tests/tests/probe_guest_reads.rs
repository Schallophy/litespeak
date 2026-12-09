//! Probes a real TeamSpeak 3 server for what an anonymous Guest may read.
//!
//! The question this answers is whether the stock Guest group grants the list
//! commands a client sends on connect. The SQL defaults in `sql/defaults.sql`
//! give Guest 31 rows and none of them is `b_virtualserver_client_list`; the
//! running server's database gives Guest 31 rows too. If a real server refuses
//! `clientlist` to a fresh client, then granting it here would be a divergence,
//! not a fix — and the client would have to be able to connect without it.
//!
//! Run against a real server:
//!
//! ```text
//! LITESPEAK_TEST_SERVER=127.0.0.1:9987 \
//!   cargo test -p litespeak-server-live-tests --test probe_guest_reads -- --ignored --nocapture
//! ```

use std::time::{Duration, Instant};

use litespeak_client::{ConnectParams, Handle};

fn drain_for(
    handle: &Handle,
    seconds: u64,
) -> Vec<(String, Vec<(String, litespeak_client::Value)>)> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        for event in handle.drain_events() {
            seen.push((event.kind.clone(), event.data.clone()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    seen
}

#[test]
#[ignore = "needs a real server in LITESPEAK_TEST_SERVER"]
fn probe_guest_reads() {
    let address = std::env::var("LITESPEAK_TEST_SERVER").expect("LITESPEAK_TEST_SERVER is not set");
    let nickname = std::env::var("LITESPEAK_TEST_NICKNAME")
        .unwrap_or_else(|_| format!("guest-probe-{}", std::process::id()));

    let handle = Handle::create(ConnectParams {
        address: address.clone(),
        identity: String::new(),
        nickname,
        server_password: std::env::var("LITESPEAK_TEST_PASSWORD").ok(),
        ..Default::default()
    })
    .expect("the client starts");

    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !handle.is_connected() {
        println!("RESULT not-connected");
        return;
    }
    println!("RESULT connected");

    // The commands a client sends on connect, then a few reads a shell uses.
    // Each is followed by a short window; a `command_error` is the answer we
    // care about.
    for (label, json) in [
        ("client_list", r#"{}"#),
        ("channel_list", r#"{}"#),
        ("server_info", r#"{}"#),
        ("client_db_list", r#"{}"#),
        ("ban_list", r#"{}"#),
        ("complain_list", r#"{}"#),
        ("version", r#"{}"#),
        ("host_info", r#"{}"#),
        ("instance_info", r#"{}"#),
        ("channel_find", r#"{"pattern":"*"}"#),
        ("client_find", r#"{"pattern":"*"}"#),
        ("client_db_find", r#"{"pattern":"*"}"#),
        ("custom_search", r#"{"ident":"x","pattern":"*"}"#),
        ("client_db_info", r#"{"clientDbId":1}"#),
        ("server_group_client_list", r#"{"groupId":6}"#),
        ("channel_group_client_list", r#"{}"#),
        ("channel_info", r#"{"channelId":198}"#),
        ("client_info", r#"{"clientId":1}"#),
    ] {
        handle.send(litespeak_client::command::parse(label, json).expect("a valid command"));
        let events = drain_for(&handle, 2);
        let refusal = events
            .iter()
            .find(|(kind, _)| kind == "command_error")
            .map(|(_, data)| format!("{data:?}"));
        match refusal {
            Some(text) => println!("RESULT {label} refused {text}"),
            None => println!("RESULT {label} accepted"),
        }
    }
}
