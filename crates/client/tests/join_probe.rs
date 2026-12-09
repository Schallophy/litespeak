//! Headless structural prefilter for join-packet experiments.
//!
//! Connects with this project's own client, which decrypts and parses the same
//! S2C stream, and fails when a variant loses a required event (or the server
//! rejects a packet). Only variants that pass here are worth a stock-client
//! trial.
//!
//! ```text
//! LITESPEAK_PROBE_SERVER=127.0.0.1:29487 \
//!   cargo test -p litespeak-client --test join_probe -- --ignored --nocapture
//! ```

use std::time::{Duration, Instant};

use litespeak_client::{ConnectParams, Handle};

#[test]
#[ignore]
fn join_probe() {
    let address = std::env::var("LITESPEAK_PROBE_SERVER").expect("LITESPEAK_PROBE_SERVER");
    let expect = std::env::var("LITESPEAK_PROBE_EXPECT")
        .unwrap_or_else(|_| "connected,user_joined".to_string());
    let handle = Handle::create(ConnectParams {
        address,
        identity: String::new(),
        nickname: "prefilter".to_string(),
        server_password: None,
        channel: None,
        channel_password: None,
        myts: None,
        version_profile: Default::default(),
        privilege_key: String::new(),
        start_muted: true,
        hardware_id: None,
    })
    .expect("connect");

    let started = Instant::now();
    let deadline = started + Duration::from_secs(3);
    let mut kinds = Vec::new();
    while Instant::now() < deadline {
        for event in handle.drain_events() {
            println!("EVENT {}", event.kind);
            kinds.push(event.kind.clone());
        }
        if kinds.iter().any(|kind| kind == "user_joined") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    for wanted in expect.split(',') {
        let wanted = wanted.trim();
        if !wanted.is_empty() && !kinds.iter().any(|kind| kind == wanted) {
            panic!("missing event `{wanted}`; got {kinds:?}");
        }
    }
    println!("PREFILTER ok");
}
