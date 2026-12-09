//! A second virtual server can be created, listed and deleted.
//!
//! The four multi-server commands were `not implemented`. They now drive a real
//! registry: each server has its own world, and the reply to `servercreate`
//! names the id later commands address. This checks the round trip through the
//! real client — create, see it in `serverlist`, delete it, see it gone.

use std::time::Duration;

use litespeak_client::{Handle, Value};
use litespeak_server_live_tests::*;

/// Creates a server and returns the id the reply named.
fn create(handle: &Handle, name: &str) -> i64 {
    handle.send(
        litespeak_client::command::parse("server_create", &format!(r#"{{"name":"{name}"}}"#))
            .expect("a valid command"),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        for event in handle.drain_events() {
            // The client turns the reply into `command_ok`; the id is on the
            // `sid` field of the raw reply, which the core surfaces as a
            // `server_created` event when it parses. Either way, the server list
            // is the authority, so this only waits for the command to settle.
            let _ = event;
        }
        // The new server shows up in `serverlist`; read the id from there.
        if let Some(id) = listed_id(handle, name) {
            return id;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the server `{name}` never appeared in serverlist");
}

/// Asks for `serverlist` and returns the id of the server with `name`.
fn listed_id(handle: &Handle, name: &str) -> Option<i64> {
    handle.send(litespeak_client::command::parse("server_list", "").expect("valid"));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        for event in handle.drain_events() {
            if event.kind != "virtual_server_listed" {
                continue;
            }
            let field = |key: &str| event.data.iter().find(|(k, _)| k == key).map(|(_, v)| v);
            let event_name = match field("name") {
                Some(Value::Str(text)) => text.clone(),
                _ => continue,
            };
            if event_name == name
                && let Some(Value::Long(id)) = field("server_id")
            {
                return Some(*id);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Asks for `serverlist` and returns the name of the server with `id`.
fn listed_name(handle: &Handle, id: i64) -> Option<String> {
    handle.send(litespeak_client::command::parse("server_list", "").expect("valid"));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        for event in handle.drain_events() {
            if event.kind != "virtual_server_listed" {
                continue;
            }
            let field = |key: &str| event.data.iter().find(|(k, _)| k == key).map(|(_, v)| v);
            if let Some(Value::Long(listed)) = field("server_id")
                && *listed == id
                && let Some(Value::Str(name)) = field("name")
            {
                return Some(name.clone());
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// `serveredit sid=…` renames the named server and leaves the others alone.
///
/// Without `sid` the command edits the server the caller is on. With it, the
/// target is another server in the registry — and the point of the test is that
/// editing one does not touch the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_server_can_be_edited_without_touching_the_first() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_registry_server().await;
    let admin = connect(addr, "admin");
    wait_connected(&admin);
    std::thread::sleep(Duration::from_millis(400));
    for _ in admin.drain_events() {}

    let first_name = listed_name(&admin, 1).expect("the first server is listed");
    let id = create(&admin, "Second");

    // Edit the second server by sid.
    admin.send(
        litespeak_client::command::parse(
            "server_edit",
            &format!(r#"{{"serverId":{id},"name":"Renamed"}}"#),
        )
        .expect("a valid command"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        for _ in admin.drain_events() {}
        if listed_name(&admin, id).as_deref() == Some("Renamed") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the second server was never renamed"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // The first server is untouched.
    assert_eq!(
        listed_name(&admin, 1).as_deref(),
        Some(first_name.as_str()),
        "editing the second server changed the first"
    );
}

/// A stopped server stops taking new clients, and the next one lands on the
/// server that is still running — with *its* name, not the stopped one's.
///
/// This covers two things at once: `serverstop` skipping the server when a
/// client lands, and the session describing the server it actually joined.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_lands_on_a_running_server_and_sees_its_name() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_registry_server().await;
    let admin = connect(addr, "admin");
    wait_connected(&admin);
    std::thread::sleep(Duration::from_millis(400));
    for _ in admin.drain_events() {}

    let second = create(&admin, "Second");
    admin.send(
        litespeak_client::command::parse(
            "server_edit",
            &format!(r#"{{"serverId":{second},"name":"Second Renamed"}}"#),
        )
        .expect("a valid command"),
    );
    // Stop the first server, so the next client has to land on the second.
    admin.send(
        litespeak_client::command::parse("server_stop", r#"{"serverId":1}"#)
            .expect("a valid command"),
    );
    std::thread::sleep(Duration::from_millis(400));
    for _ in admin.drain_events() {}

    let guest = connect(addr, "guest");
    wait_connected(&guest);
    std::thread::sleep(Duration::from_millis(400));

    // `whoami` names the server the client actually joined.
    guest.send(litespeak_client::command::parse("who_am_i", "").expect("valid"));
    let mut joined = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline && joined.is_none() {
        for event in guest.drain_events() {
            if event.kind == "who_am_i"
                && let Some((_, Value::Long(id))) =
                    event.data.iter().find(|(k, _)| k == "server_id")
            {
                joined = Some(*id);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        joined,
        Some(second),
        "the client landed on the stopped server instead of the running one"
    );

    // And the name it is told is the running server's live name.
    guest.send(litespeak_client::command::parse("server_info", "").expect("valid"));
    let mut name = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline && name.is_none() {
        for event in guest.drain_events() {
            if event.kind == "server_info"
                && let Some((_, Value::Str(text))) = event.data.iter().find(|(k, _)| k == "name")
            {
                name = Some(text.clone());
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        name.as_deref(),
        Some("Second Renamed"),
        "the client was told the wrong server's name"
    );
}

/// `serveredit`'s non-name properties are stored, not dropped.
///
/// The command accepts about forty fields; before this, only name, welcome
/// message, limit and password survived, so a shell that set the host message
/// got `ok` and then saw the stock value in `serverinfo` forever. This drives a
/// few of them through the real client and reads them back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_settings_round_trip_through_serverinfo() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_registry_server().await;
    let admin = connect(addr, "admin");
    wait_connected(&admin);
    std::thread::sleep(Duration::from_millis(400));
    for _ in admin.drain_events() {}

    admin.send(
        litespeak_client::command::parse(
            "server_edit",
            r#"{"properties":{
                "virtualserver_hostmessage":"Be nice",
                "virtualserver_hostmessage_mode":2,
                "virtualserver_reserved_slots":7,
                "virtualserver_complain_autoban_count":9,
                "virtualserver_antiflood_points_needed_command_block":200,
                "virtualserver_hostbanner_url":"https://example.test/banner.png",
                "virtualserver_log_server":1
            }}"#,
        )
        .expect("a valid command"),
    );
    std::thread::sleep(Duration::from_millis(400));
    for _ in admin.drain_events() {}

    admin.send(litespeak_client::command::parse("server_info", "").expect("valid"));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut info = None;
    while std::time::Instant::now() < deadline && info.is_none() {
        for event in admin.drain_events() {
            if event.kind == "server_info" {
                info = Some(event.data.clone());
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let info = info.expect("serverinfo answered");
    let field = |key: &str| info.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    assert_eq!(
        field("hostmessage"),
        Some(Value::Str("Be nice".into())),
        "the host message was not stored"
    );
    assert_eq!(field("hostmessage_mode"), Some(Value::Int(2)));
    assert_eq!(field("reserved_slots"), Some(Value::Int(7)));
    assert_eq!(
        field("hostbanner_url"),
        Some(Value::Str("https://example.test/banner.png".into()))
    );
}

/// A created server appears in `serverlist` and can be deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_virtual_server_is_created_listed_and_deleted() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_registry_server().await;
    // The first client is the admin, so the commands pass the permission check.
    let admin = connect(addr, "admin");
    wait_connected(&admin);
    // Let the book settle so the admin is known to the world.
    std::thread::sleep(Duration::from_millis(400));
    for _ in admin.drain_events() {}

    let id = create(&admin, "Second");
    assert!(id > 1, "the created server got id {id}");

    // Delete it, and it is gone from the list.
    admin.send(
        litespeak_client::command::parse("server_delete", &format!(r#"{{"serverId":{id}}}"#))
            .expect("a valid command"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        for _ in admin.drain_events() {}
        if listed_id(&admin, "Second").is_none() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the deleted server is still listed"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
