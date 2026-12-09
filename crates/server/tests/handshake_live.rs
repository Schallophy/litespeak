//! A real litespeak client completes the handshake against this server.
//!
//! This is the test the whole crate exists to pass. Every layer below it can be
//! unit tested — the licence derives to the right point, `Init1` echoes the right
//! bytes — and the connection can still fail in the one way that matters: the two
//! sides disagree about a value they each compute independently.
//!
//! Using `litespeak-client` rather than a hand-written client is deliberate. A
//! mock would encode the same assumptions as the server and agree with it; the
//! real client is what has to be convinced.
//!
//! What is asserted is the client's own verdict: `Handle` reports connected only
//! after `initserver` parsed and its book filled in, which cannot happen unless
//! the IV, the client id and the licence chain all agreed.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_server::commands::ServerConfig;
use litespeak_server::world::World;

/// Starts a server on an ephemeral port and returns its address.
async fn spawn_server() -> SocketAddr {
    spawn_server_with(World::new()).await
}

/// The same, on a world prepared by the test.
async fn spawn_server_with(world: Arc<World>) -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let local = addr;
    let config = ServerConfig::default();

    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, finished| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            tokio::spawn(async move {
                let result =
                    litespeak_server::session::serve(udp, peer, local, incoming, world, config)
                        .await;
                let _ = finished.send(true);
                if let Err(e) = result {
                    log::info!("session for {peer} ended: {e}");
                }
            });
        })
        .await;
    });

    addr
}

/// A server imported from an official database accepts the real password.
///
/// The stock schema stores `base64(SHA-1(base64(SHA-1(plaintext)) + keypair))`
/// while the client sends only the inner hash, so a join has to append the
/// keypair and hash once more. The old code compared the two directly, which
/// could never match: every client that typed the right password was refused
/// with `invalid server password`. This drives the real client through
/// `clientinit`, where the password travels.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_imported_server_password_accepts_the_plaintext() {
    let _ = env_logger::builder().is_test(true).try_init();

    let stored = litespeak_server::store::Stored::fresh(9987);
    let mut state = litespeak_server::world::State::from_stored(&stored);
    let inner = litespeak_server::store::password_hash("letmein");
    state.password = litespeak_server::store::salted_password_hash(&inner, &state.keypair);
    state.password_hashed = true;
    let world = World::from_stored(&state.to_stored(&stored));
    let addr = spawn_server_with(world).await;

    // The right password gets in.
    let handle = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "probe".to_string(),
        server_password: Some("letmein".to_string()),
        ..Default::default()
    })
    .expect("the handle starts");
    wait_connected(&handle).await;

    // The wrong one is refused, so the hash is actually checked and not skipped.
    let refused = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "wrong".to_string(),
        server_password: Some("not-the-password".to_string()),
        ..Default::default()
    })
    .expect("the handle starts");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        for _ in refused.drain_events() {}
        assert!(
            !refused.is_connected(),
            "a wrong password was accepted against the stored hash"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The client connects, and says so itself.
///
/// `Handle::create` starts its own thread, so the client side is driven by
/// draining its events until it reports connected or the deadline passes. The
/// assertion is on the client's own flag: a server that answered with the wrong
/// key would still produce events, just never a connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_client_completes_the_handshake() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;

    let handle = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "probe".to_string(),
        ..Default::default()
    })
    .expect("the handle starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(
        handle.is_connected(),
        "the client never reported a connection; the handshake did not complete"
    );
}

/// After connecting, the client sees itself in the member list.
///
/// This is the first check that the *world* is wired to the connection, not just
/// the handshake: the member comes from `notifycliententerview` and the snapshot's
/// book, both of which only exist once commands are being dispatched.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_client_sees_itself_in_the_world() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;

    let handle = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "probe".to_string(),
        ..Default::default()
    })
    .expect("the handle starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() && !handle.snapshot().users.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let snapshot = handle.snapshot();
    assert!(
        handle.is_connected(),
        "the client never reported a connection"
    );
    assert!(
        !snapshot.users.is_empty(),
        "the member list is empty; the server never announced the client to itself"
    );
    assert!(
        snapshot.users.iter().any(|u| u.nickname == "probe"),
        "the member list does not contain the connected client: {:?}",
        snapshot
            .users
            .iter()
            .map(|u| &u.nickname)
            .collect::<Vec<_>>()
    );
}

/// Two clients see each other.
///
/// A one-client test cannot tell "the world works" from "the world echoes my own
/// packet back", so the second client is what proves the broadcast path: the
/// first one must learn about the second through `notifycliententerview`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_clients_see_each_other() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;

    let mut handles = Vec::new();
    for nickname in ["first", "second"] {
        handles.push(
            litespeak_client::Handle::create(litespeak_client::ConnectParams {
                address: addr.to_string(),
                identity: String::new(),
                nickname: nickname.to_string(),
                ..Default::default()
            })
            .expect("the handle starts"),
        );
    }

    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    let mut both_see_two = false;
    while std::time::Instant::now() < deadline {
        let mut counts = Vec::new();
        for handle in &handles {
            for _ in handle.drain_events() {}
            counts.push(handle.snapshot().users.len());
        }
        if counts.iter().all(|&n| n >= 2) {
            both_see_two = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    for (i, handle) in handles.iter().enumerate() {
        let names: Vec<String> = handle
            .snapshot()
            .users
            .iter()
            .map(|u| u.nickname.clone())
            .collect();
        assert!(
            both_see_two,
            "client {i} sees {names:?}, expected both members"
        );
    }
}

/// A client whose nickname is taken reconnects under a suffixed name.
///
/// The server finishes the handshake and `clientek`, then refuses only
/// `clientinit` — so the refusal arrives as a *stream* error after `connect()`
/// already returned success, not from the connect call. Two bugs lived there:
/// the refusal packet was queued but never written (the session returned
/// before the connection was polled), so the client saw a timeout and never
/// learned the name was taken; and the retry only wrapped `connect()`, so even
/// a received refusal ended the session. Either one leaves the second client
/// dead, which is what this asserts against.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_with_a_taken_nickname_reconnects_under_another() {
    let _ = env_logger::builder().is_test(true).try_init();
    let addr = spawn_server().await;

    let first = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "holder".to_string(),
        ..Default::default()
    })
    .expect("the first client starts");
    wait_connected(&first).await;

    // The second asks for the same name. It must not simply fail: the client
    // retries with a numeric suffix, the way the desktop client does.
    let second = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "holder".to_string(),
        ..Default::default()
    })
    .expect("the second client starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in second.drain_events() {}
        if second.is_connected() {
            let snapshot = second.snapshot();
            // The transport is connected at `initserver`; the client's own row
            // arrives with its enter view. Wait for that before judging the
            // retry, or a fast connection looks like a missing user.
            if snapshot.own_client_id.is_none()
                || !snapshot
                    .users
                    .iter()
                    .any(|u| Some(u.id) == snapshot.own_client_id)
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
            let nickname = snapshot
                .users
                .iter()
                .find(|u| Some(u.id) == snapshot.own_client_id)
                .map(|u| u.nickname.clone());
            assert!(
                nickname.as_deref().is_some_and(|n| n != "holder"),
                "the retry kept the taken name: {nickname:?}"
            );
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("a client whose nickname was taken never reconnected under another");
}

/// A fast reconnect from the same machine replaces the stale session.
///
/// The old UDP peer is still registered when the client reconnects, so the
/// server sees two live connections for the same uid and base name. The same
/// non-empty hwid makes the new one a reconnect, not a clone: it keeps
/// `holder`, and the member list has no `holder1`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_same_hwid_reconnect_keeps_the_base_name() {
    let _ = env_logger::builder().is_test(true).try_init();
    let addr = spawn_server().await;
    let identity = litespeak_client::identity_to_ts_str(&litespeak_client::Identity::create());

    let first = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: identity.clone(),
        nickname: "holder".to_string(),
        hardware_id: Some("machine-a".to_string()),
        ..Default::default()
    })
    .expect("the first client starts");
    wait_connected(&first).await;
    // Give the server time to register the first member before reconnecting.
    tokio::time::sleep(Duration::from_millis(100)).await;

    let second = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity,
        nickname: "holder".to_string(),
        hardware_id: Some("machine-a".to_string()),
        ..Default::default()
    })
    .expect("the reconnect starts");
    wait_connected(&second).await;

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in second.drain_events() {}
        let snapshot = second.snapshot();
        let own = snapshot
            .users
            .iter()
            .find(|u| Some(u.id) == snapshot.own_client_id)
            .map(|u| u.nickname.clone());
        let holders = snapshot
            .users
            .iter()
            .filter(|u| u.nickname == "holder")
            .count();
        if own.as_deref() == Some("holder") && holders == 1 {
            assert!(
                !snapshot.users.iter().any(|u| u.nickname == "holder1"),
                "the fast reconnect was suffixed: {:?}",
                snapshot.users
            );
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the same-hwid reconnect did not keep the base name");
}

/// Two machines signed in as the same account must coexist.
///
/// The two connections send different hardware ids, so the second is a real
/// clone rather than the stale session a fast reconnect replaces. The server
/// admits it as `name1` and leaves the first connection online, unlike the
/// older behaviour where the second join replaced it. The assigned nickname
/// comes back in `initserver`, so the client does not need to retry for the
/// same identity.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_clients_with_the_same_identity_get_suffixed_names() {
    let _ = env_logger::builder().is_test(true).try_init();
    let addr = spawn_server().await;
    let identity = litespeak_client::identity_to_ts_str(&litespeak_client::Identity::create());

    let first = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: identity.clone(),
        nickname: "holder".to_string(),
        hardware_id: Some("machine-a".to_string()),
        ..Default::default()
    })
    .expect("the first client starts");
    wait_connected(&first).await;

    let second = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity,
        nickname: "holder".to_string(),
        hardware_id: Some("machine-b".to_string()),
        ..Default::default()
    })
    .expect("the second client starts");
    wait_connected(&second).await;

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in first.drain_events() {}
        for _ in second.drain_events() {}
        let first_snapshot = first.snapshot();
        let second_snapshot = second.snapshot();
        let second_own = second_snapshot
            .users
            .iter()
            .find(|u| Some(u.id) == second_snapshot.own_client_id)
            .map(|u| u.nickname.clone());
        let both_visible = first_snapshot.users.iter().any(|u| u.nickname == "holder")
            && first_snapshot.users.iter().any(|u| u.nickname != "holder");
        if first.is_connected()
            && second.is_connected()
            && both_visible
            && second_own.as_deref().is_some_and(|name| name != "holder")
        {
            assert_eq!(
                second_own.as_deref(),
                Some("holder1"),
                "the second connection should take the first free suffix"
            );
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the two same-identity connections did not both stay online");
}

/// Drives a handle until it reports connected.
async fn wait_connected(handle: &litespeak_client::Handle) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if handle.is_connected() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the client never connected");
}

/// A requested disconnect is a clean goodbye, not a stream error.
///
/// A stock client ends the teardown only when it sees its own `clid` in a
/// `notifyclientleftview`. If the server just goes silent, the client waits out
/// its five-second disconnect timeout and reports "connection lost" for a
/// disconnect the user asked for. The server has to send the left view back to
/// the leaving session before it ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_requested_disconnect_is_a_clean_goodbye() {
    let _ = env_logger::builder().is_test(true).try_init();
    let addr = spawn_server().await;
    let session = litespeak_client::Session::connect(litespeak_client::SessionConfig {
        address: addr.to_string(),
        nickname: "goodbye-probe".to_string(),
        ..Default::default()
    })
    .expect("the session starts");
    wait_session_connected(&session).await;
    // `is_connected` flips on `initserver`, while the server is still inside
    // its 100 ms join window. Let the join finish so the command loop, not the
    // join replay, is what handles the goodbye.
    tokio::time::sleep(Duration::from_millis(300)).await;

    session.disconnect();
    // The server's teardown timeout for a client that stops answering is five
    // seconds. This has to finish well before that, on the left view alone.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut disconnected = false;
    while std::time::Instant::now() < deadline {
        for event in session.drain_events() {
            if event.kind == "disconnected" {
                disconnected = true;
            }
            if event.kind == "error" {
                let kind = event
                    .data
                    .iter()
                    .find(|(key, _)| key == "kind")
                    .and_then(|(_, value)| match value {
                        litespeak_client::Value::Str(kind) => Some(kind.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                assert!(
                    kind != "stream" && kind != "poll",
                    "a requested goodbye was reported as a stream error: {:?}",
                    event.data
                );
            }
        }
        if disconnected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the requested disconnect produced no disconnected event");
}

/// The client-info event carries the official avatar file name.
///
/// `client_base64HashClientUID` is the `a..p` nibble encoding of the UID and
/// the name of the `/avatar_<encoded>` file. The protocol type had it, but the
/// client event dropped it, so a shell could not construct the avatar path.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_info_exposes_the_avatar_file_name() {
    let _ = env_logger::builder().is_test(true).try_init();
    let addr = spawn_server().await;
    let handle = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "avatar-probe".to_string(),
        ..Default::default()
    })
    .expect("the handle starts");
    wait_connected(&handle).await;

    let own_id = handle.snapshot().own_client_id.expect("the own client id");
    let command = format!(r#"{{"clientId":{own_id}}}"#);
    handle.send(
        litespeak_client::command::parse("client_info", &command).expect("a valid client info"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        for event in handle.drain_events() {
            if event.kind == "client_info" {
                let encoded = event
                    .data
                    .iter()
                    .find(|(key, _)| key == "base64_hash_client_uid")
                    .and_then(|(_, value)| match value {
                        litespeak_client::Value::Str(text) => Some(text.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                assert!(
                    !encoded.is_empty(),
                    "client_info did not carry the avatar file name: {:?}",
                    event.data
                );
                let snapshot_deadline = std::time::Instant::now() + Duration::from_secs(5);
                loop {
                    for _ in handle.drain_events() {}
                    let snapshot = handle.snapshot();
                    if snapshot
                        .users
                        .iter()
                        .find(|user| user.id == own_id)
                        .is_some_and(|user| user.avatar_encoded_uid == encoded)
                    {
                        return;
                    }
                    if std::time::Instant::now() >= snapshot_deadline {
                        panic!(
                            "the snapshot did not receive the encoded avatar name: {:?}",
                            snapshot
                                .users
                                .iter()
                                .find(|user| user.id == own_id)
                                .map(|user| &user.avatar_encoded_uid)
                        );
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("client_info never answered");
}

/// Drives a `Session` until it reports connected.
async fn wait_session_connected(session: &litespeak_client::Session) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for _ in session.drain_events() {}
        if session.is_connected() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the session never connected");
}

/// The public `SessionConfig` path must not send the stock constant hwid.
///
/// Two independent connections of the same account with the default config
/// are two installations. The server may only replace a stale session when a
/// non-empty hwid proves it is the same machine; the default is empty, so the
/// second one is a clone (`holder1`) and the first stays online.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_session_config_connections_are_clones() {
    let _ = env_logger::builder().is_test(true).try_init();
    let addr = spawn_server().await;
    let identity = litespeak_client::identity_to_ts_str(&litespeak_client::Identity::create());

    let first = litespeak_client::Session::connect(litespeak_client::SessionConfig {
        address: addr.to_string(),
        identity: identity.clone(),
        nickname: "holder".to_string(),
        ..Default::default()
    })
    .expect("the first session starts");
    wait_session_connected(&first).await;

    let second = litespeak_client::Session::connect(litespeak_client::SessionConfig {
        address: addr.to_string(),
        identity,
        nickname: "holder".to_string(),
        ..Default::default()
    })
    .expect("the second session starts");
    wait_session_connected(&second).await;

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        for _ in first.drain_events() {}
        for _ in second.drain_events() {}
        let first_snapshot = first.snapshot();
        let second_snapshot = second.snapshot();
        let second_own = second_snapshot
            .users
            .iter()
            .find(|u| Some(u.id) == second_snapshot.own_client_id)
            .map(|u| u.nickname.clone());
        if first.is_connected()
            && second.is_connected()
            && first_snapshot.users.len() == 2
            && second_own.as_deref() == Some("holder1")
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the default hwid replaced the first session instead of cloning it");
}

/// The join permission table is a positive effective-permission table, not a
/// list of missing permissions. The shell must see `permission_table_done`
/// and no `missing_permission` from a successful join.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_join_permission_table_is_not_a_missing_permission() {
    let _ = env_logger::builder().is_test(true).try_init();
    let addr = spawn_server().await;

    let session = litespeak_client::Session::connect(litespeak_client::SessionConfig {
        address: addr.to_string(),
        nickname: "permission-probe".to_string(),
        ..Default::default()
    })
    .expect("the session starts");
    wait_session_connected(&session).await;

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut saw_table = false;
    let mut saw_missing = false;
    while std::time::Instant::now() < deadline {
        for event in session.drain_events() {
            if event.kind == "permission_table_done" {
                saw_table = true;
            }
            if event.kind == "missing_permission" {
                saw_missing = true;
            }
        }
        if saw_table {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_table,
        "the join permission table produced no done event"
    );
    assert!(
        !saw_missing,
        "a positive permission table was reported as missing permissions"
    );
}
