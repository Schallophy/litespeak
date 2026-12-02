//! A second virtual server can be created, listed and deleted.
//!
//! The four multi-server commands were `not implemented`. They now drive a real
//! registry: each server has its own world, and the reply to `servercreate`
//! names the id later commands address. This checks the round trip through the
//! real client — create, see it in `serverlist`, delete it, see it gone.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_core::{ConnectParams, Handle, Value};
use litespeak_server::commands::ServerConfig;
use litespeak_server::registry::Registry;
use litespeak_server::store::Stored;

async fn spawn_server() -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let registry = Registry::with_initial(Stored::fresh(9987));
    let config = ServerConfig::default();

    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming| {
            let udp = socket.clone();
            let registry = registry.clone();
            let config = config.clone();
            tokio::spawn(async move {
                let Some(server) = registry.default_server() else {
                    return;
                };
                let _ = litespeak_server::session::serve_with_files(
                    udp,
                    peer,
                    addr,
                    incoming,
                    server.world.clone(),
                    config,
                    std::path::PathBuf::from("files"),
                    litespeak_server::transfer::Transfers::new(
                        30033,
                        std::path::PathBuf::from("files"),
                    ),
                    None,
                    Some(registry),
                    server.id,
                )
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

/// Creates a server and returns the id the reply named.
fn create(handle: &Handle, name: &str) -> i64 {
    handle.send(
        litespeak_core::command::parse("server_create", &format!(r#"{{"name":"{name}"}}"#))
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
    handle.send(litespeak_core::command::parse("server_list", "").expect("valid"));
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
            if event_name == name {
                if let Some(Value::Long(id)) = field("server_id") {
                    return Some(*id);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// A created server appears in `serverlist` and can be deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_virtual_server_is_created_listed_and_deleted() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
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
        litespeak_core::command::parse("server_delete", &format!(r#"{{"serverId":{id}}}"#))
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
