//! Probes a real TeamSpeak 3 server for how it treats `talk_power_request`.
//!
//! This is not a test of *this* server; it is the evidence behind a claim in
//! `docs/testing.md`. The client library sends a talk-power request as
//! `clientupdate` with `client_talk_request@clientupdate`, and the question the
//! docs used to leave open is whether a stock 3.13.9 server accepts that field.
//!
//! Run it against a server whose address is in `LITESPEAK_TEST_SERVER`:
//!
//! ```text
//! LITESPEAK_TEST_SERVER=127.0.0.1:9987 \
//!   cargo test -p litespeak-server-live-tests --test probe_talk_power -- --ignored --nocapture
//! ```
//!
//! It connects as an anonymous client, sends the request, and prints whatever
//! the server answers. A `command_error` naming the field is a refusal; silence
//! (the command is accepted and produces no event) is acceptance.

use std::time::{Duration, Instant};

use litespeak_client::{ConnectParams, Handle};

#[test]
#[ignore = "needs a real server in LITESPEAK_TEST_SERVER"]
fn probe_talk_power_request() {
    let address = std::env::var("LITESPEAK_TEST_SERVER").expect("LITESPEAK_TEST_SERVER is not set");
    let nickname = std::env::var("LITESPEAK_TEST_NICKNAME").unwrap_or_else(|_| "probe".to_string());

    let handle = Handle::create(ConnectParams {
        address: address.clone(),
        identity: String::new(),
        nickname,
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
        println!("RESULT not-connected: the server did not accept the handshake");
        return;
    }
    println!("RESULT connected to {address}");

    handle.send(
        litespeak_client::command::parse("talk_power_request", r#"{"message":"probe"}"#)
            .expect("a valid command"),
    );

    // A refusal arrives as `command_error`; acceptance is silent, so the window
    // is the only way to tell them apart.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut outcome = "accepted (no error within 3s)".to_string();
    while Instant::now() < deadline {
        for event in handle.drain_events() {
            if event.kind == "command_error" {
                outcome = format!("refused: {:?}", event.data);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("RESULT talk_power_request {outcome}");

    // A control: the same `clientupdate` path with a field the server does
    // accept. If this is accepted, the refusal above is the talk-power field and
    // not the command or the connection.
    handle.send(
        litespeak_client::command::parse("client_update", r#"{"recording":true}"#)
            .expect("a valid command"),
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut control = "accepted (no error within 3s)".to_string();
    while Instant::now() < deadline {
        for event in handle.drain_events() {
            if event.kind == "command_error" {
                control = format!("refused: {:?}", event.data);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("RESULT client_update recording {control}");
}
