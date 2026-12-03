//! Probes a real TeamSpeak 3 server for the needed-power comparison.
//!
//! This is the evidence behind `State::can_act_on`. The server's own
//! `doc/permissiondoc.txt` says the rule is "equal or greater", but a single
//! ambiguous sentence is worth confirming: this connects two clients to a real
//! 3.13.9 and asks it to kick, poke, message and complain, printing the answer.
//!
//! What it established: an admin (kick power 75) kicks another admin whose
//! needed kick power is also 75, so the comparison is `>=`, not `>`. An earlier
//! version of this server used `>`, which would have refused that kick. The
//! probe also shows that a stock Guest holds `i_client_needed_kick_*` = 25,
//! which is what keeps it from kicking a peer rather than a strict comparison.
//!
//! Note: it runs against whatever server `LITESPEAK_TEST_SERVER` names, and the
//! local one sets its default group to Server Admin, so the clients here are
//! admins. That is why the kick succeeds — the point is the equal-power case.
//!
//! ```text
//! LITESPEAK_TEST_SERVER=127.0.0.1:9987 \
//!   cargo test -p litespeak-server --test probe_power_rules -- --ignored --nocapture
//! ```

use std::time::{Duration, Instant};

use litespeak_core::{ConnectParams, Handle};

fn connect(address: &str, nickname: &str) -> Handle {
    let handle = Handle::create(ConnectParams {
        address: address.to_string(),
        identity: String::new(),
        nickname: nickname.to_string(),
        ..Default::default()
    })
    .expect("the client starts");
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() {
            return handle;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{nickname} never connected");
}

/// Sends a command and returns the `command_error` it produced, if any.
fn ask(handle: &Handle, name: &str, json: &str) -> Option<String> {
    handle.send(litespeak_core::command::parse(name, json).expect("a valid command"));
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut refusal = None;
    let mut kinds: Vec<String> = Vec::new();
    while Instant::now() < deadline {
        for event in handle.drain_events() {
            kinds.push(format!("{}={:?}", event.kind, event.data));
            if event.kind == "command_error" {
                refusal = Some(format!("{:?}", event.data));
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("RESULT events[{name}] {kinds:?}");
    refusal
}

#[test]
#[ignore = "needs a real server in LITESPEAK_TEST_SERVER"]
fn probe_power_rules() {
    let address = std::env::var("LITESPEAK_TEST_SERVER").expect("LITESPEAK_TEST_SERVER is not set");
    let tag = std::process::id();
    let a = connect(&address, &format!("pw-a-{tag}"));
    let b = connect(&address, &format!("pw-b-{tag}"));

    // The id the server gave each client, from its own member list.
    let deadline = Instant::now() + Duration::from_secs(10);
    let (a_id, b_id) = loop {
        let snapshot = a.snapshot();
        let find = |name: &str| {
            snapshot
                .users
                .iter()
                .find(|u| u.nickname == name)
                .map(|u| u.id)
        };
        if let (Some(a_id), Some(b_id)) =
            (find(&format!("pw-a-{tag}")), find(&format!("pw-b-{tag}")))
        {
            break (a_id, b_id);
        }
        assert!(Instant::now() < deadline, "the two clients never appeared");
        std::thread::sleep(Duration::from_millis(100));
    };
    println!("RESULT ids a={a_id} b={b_id}");

    // Direct message between two anonymous clients: both powers are 0, so a
    // strict `>` would refuse it. If the real server accepts, the rule is
    // `>=` (or "a needed power of 0 is no floor").
    let dm = ask(
        &a,
        "send_text",
        &format!(r#"{{"target":"client","clientId":{b_id},"message":"probe"}}"#),
    );
    println!("RESULT direct_message guest->guest {dm:?}");

    // A channel message: the permission is a boolean, not a power.
    let channel = ask(
        &a,
        "send_text",
        r#"{"target":"channel","message":"probe"}"#,
    );
    println!("RESULT channel_message guest {channel:?}");

    // Poking a peer: both powers 0, needed poke power unset on both.
    let poke = ask(
        &a,
        "poke",
        &format!(r#"{{"clientId":{b_id},"message":"probe"}}"#),
    );
    println!("RESULT poke guest->guest {poke:?}");

    // Kicking a peer: a guest's kick power is 0 and a guest's needed kick power
    // is 25, so this must be refused either way.
    let kick = ask(
        &a,
        "kick_client",
        &format!(r#"{{"clientId":{b_id},"reason":5,"message":"probe"}}"#),
    );
    println!("RESULT kick guest->guest {kick:?}");

    // Complaining about a peer: both powers 0 on a stock server.
    let b_db = b
        .snapshot()
        .users
        .iter()
        .find(|u| u.id == b_id)
        .map(|u| u.database_id)
        .unwrap_or(0);
    let complain = ask(
        &a,
        "complain_add",
        &format!(r#"{{"clientDbId":{b_db},"message":"probe"}}"#),
    );
    println!("RESULT complain guest->guest {complain:?}");
}
