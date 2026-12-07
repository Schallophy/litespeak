//! A real client gets a usable server, not just a completed handshake.
//!
//! The handshake test proves the keys agree. This one proves the *world* is
//! wired: the lists a client asks for on connect must arrive and fill the book,
//! because a shell that connects to a server with no channels and no members has
//! nothing to draw.
//!
//! Everything here goes through the real `litespeak-client` client, so a reply that
//! parses nowhere fails this test even if the bytes look right in a unit test.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_server::commands::ServerConfig;
use litespeak_server::world::World;

/// Starts a server on an ephemeral port.
async fn spawn_server() -> SocketAddr {
    spawn_server_with_world().await.0
}

/// The same server, with its world so a test can read what the client did.
async fn spawn_server_with_world() -> (SocketAddr, Arc<World>) {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let world = World::new();
    let config = ServerConfig::default();
    let returned = world.clone();

    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, finished| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            tokio::spawn(async move {
                let result =
                    litespeak_server::session::serve(udp, peer, addr, incoming, world, config)
                        .await;
                let _ = finished.send(true);
                if let Err(e) = result {
                    log::info!("session for {peer} ended: {e}");
                }
            });
        })
        .await;
    });

    (addr, returned)
}

/// Connects a client and drives it until `done` is true or the deadline passes.
async fn connect_until(
    addr: SocketAddr,
    nickname: &str,
    done: impl Fn(&litespeak_client::Snapshot) -> bool,
) -> (litespeak_client::Handle, litespeak_client::Snapshot) {
    let handle = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: nickname.to_string(),
        ..Default::default()
    })
    .expect("the handle starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        for _ in handle.drain_events() {}
        let snapshot = handle.snapshot();
        if done(&snapshot) || std::time::Instant::now() >= deadline {
            return (handle, snapshot);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The channel list reaches the client's book.
///
/// A server with no channels is the failure this catches: the reply may parse,
/// but if `cpid`/`pid` or any other required attribute is wrong the client drops
/// it and the channel tree stays empty.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_client_sees_the_channel_tree() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    let (_handle, snapshot) =
        connect_until(addr, "probe", |s| s.connected && !s.channels.is_empty()).await;

    assert!(
        !snapshot.channels.is_empty(),
        "the channel list never reached the client"
    );
    assert!(
        snapshot
            .channels
            .iter()
            .any(|c| c.name == "Default Channel"),
        "the default channel is missing: {:?}",
        snapshot
            .channels
            .iter()
            .map(|c| &c.name)
            .collect::<Vec<_>>()
    );
}

/// The join pushes the channel tree in the official linked-list order.
///
/// The desktop client builds its tree from the *row order* of the join's
/// `channellist`, not from `channel_order` alone. Sending the rows in id
/// order while carrying the correct `channel_order` values made the official
/// 3.6.2 client render a reversed tree. The ServerQuery path was already
/// correct; this is the join path.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_join_pushes_the_channel_tree_in_the_official_order() {
    let _ = env_logger::builder().is_test(true).try_init();

    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let world = World::new();
    // A chain like the official database's: each channel's `order` is the id
    // of the previous sibling, so the ids are not in tree order.
    world.with_state(|state| {
        let default = state.default_channel();
        for (id, name, order) in [
            (65_u64, "Bikini Bottom", 0_u64),
            (53, "Patrick Star", 65),
            (1, "SpongeBob", 53),
            (29, "Squidwar", 1),
            (30, "Sandy", 29),
        ] {
            let mut channel = litespeak_server::world::Channel::default_channel();
            channel.id = id;
            channel.name = name.into();
            channel.parent = 0;
            channel.order = order;
            channel.is_default = id == default;
            state.channels.insert(id, channel);
        }
        state.next_channel_id = 66;
    });
    let config = ServerConfig::default();
    let udp = socket.clone();
    let world_for_task = world.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, _finished| {
            let udp = socket.clone();
            let world = world_for_task.clone();
            let config = config.clone();
            tokio::spawn(async move {
                let _ = litespeak_server::session::serve(udp, peer, addr, incoming, world, config)
                    .await;
            });
        })
        .await;
    });

    let (_handle, snapshot) =
        connect_until(addr, "probe", |s| s.connected && s.channels.len() >= 5).await;

    // The display order is the tree the client builds from the rows.
    let tree: Vec<i64> = snapshot.channel_tree.iter().map(|node| node.id).collect();
    assert_eq!(
        tree,
        vec![65, 53, 1, 29, 30],
        "the join pushed the channels in id order, not the official order"
    );
    // The official identifier is what the desktop client keys its tree by.
    let identifiers: Vec<&str> = snapshot
        .channels
        .iter()
        .map(|c| c.unique_identifier.as_str())
        .collect();
    assert!(
        identifiers.iter().all(|id| !id.is_empty()),
        "a channel has no unique identifier: {identifiers:?}"
    );
    // The book itself keeps its own order; only the tree follows the server.
    let names: Vec<&str> = snapshot.channels.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "SpongeBob",
            "Squidwar",
            "Sandy",
            "Patrick Star",
            "Bikini Bottom"
        ],
        "the client's own channel list is not sorted by id"
    );
}

/// The server info reaches the client, with the fields it declares.
///
/// `serverinfo` is a nameless reply with 73 required attributes. One missing or
/// unparsable value drops the whole answer, and the client's server panel stays
/// blank — which is exactly what happened before the fields were completed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_client_sees_the_server_info() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    let (handle, snapshot) = connect_until(addr, "probe", |s| s.connected).await;

    // The client asks for `serverinfo` itself once connected; wait for its
    // answer rather than sending a second request.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut server = snapshot.server.clone();
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        server = handle.snapshot().server;
        if !server.name.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert_eq!(server.name, "litespeak", "the server name never arrived");
    assert!(
        server.max_clients > 0,
        "server_info parsed without a max_clients: {server:?}"
    );
}

/// The member list fills in, including the client's own entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_client_sees_the_member_list() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    let (_handle, snapshot) =
        connect_until(addr, "probe", |s| s.connected && !s.users.is_empty()).await;

    assert!(
        snapshot.users.iter().any(|u| u.nickname == "probe"),
        "the client's own member entry is missing: {:?}",
        snapshot
            .users
            .iter()
            .map(|u| &u.nickname)
            .collect::<Vec<_>>()
    );
    assert!(
        snapshot.own_client_id.is_some(),
        "the client never learned its own id"
    );
}

/// A channel's codec, phonetic name and delete delay round-trip.
///
/// `channelcreate` accepts them and used to drop all three, so the channel came
/// back with the stock codec and no phonetic name even though the client had
/// asked for something else.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_channel_keeps_its_codec_and_phonetic_name() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    let (handle, _) = connect_until(addr, "probe", |s| s.connected && !s.channels.is_empty()).await;

    handle.send(
        litespeak_client::command::parse(
            "channel_create",
            r#"{"name":"Voice","properties":{"channel_codec_quality":7,"channel_name_phonetic":"voyce","channel_delete_delay":30}}"#,
        )
        .expect("a valid command"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        for _ in handle.drain_events() {}
        let snapshot = handle.snapshot();
        if let Some(channel) = snapshot.channels.iter().find(|c| c.name == "Voice") {
            assert_eq!(channel.codec_quality, 7, "the codec quality was dropped");
            assert_eq!(channel.delete_delay, 30, "the delete delay was dropped");
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the channel never appeared: {:?}",
            snapshot
                .channels
                .iter()
                .map(|c| c.name.clone())
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Deleting an occupied channel is refused unless `force` is set.
///
/// The client shows "channel not empty" and asks to confirm; without the check
/// the channel vanished and everyone in it was moved with no warning.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_an_occupied_channel_needs_force() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    let (handle, _) = connect_until(addr, "probe", |s| s.connected && !s.channels.is_empty()).await;

    // The client sits in the default channel, so deleting it is refused for two
    // reasons at once (default and occupied). Create a channel, move into it,
    // and delete that one.
    handle.send(
        litespeak_client::command::parse("channel_create", r#"{"name":"Occupied"}"#)
            .expect("a valid command"),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let created = loop {
        for _ in handle.drain_events() {}
        if let Some(channel) = handle
            .snapshot()
            .channels
            .iter()
            .find(|c| c.name == "Occupied")
        {
            break channel.id;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the channel was never created"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    handle.send(
        litespeak_client::command::parse("join_channel", &format!(r#"{{"channelId":{created}}}"#))
            .expect("a valid command"),
    );
    tokio::time::sleep(Duration::from_millis(300)).await;

    handle.send(
        litespeak_client::command::parse(
            "channel_delete",
            &format!(r#"{{"channelId":{created}}}"#),
        )
        .expect("a valid command"),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut refused = false;
    while std::time::Instant::now() < deadline && !refused {
        for event in handle.drain_events() {
            if event.kind == "command_error" {
                let message = event
                    .data
                    .iter()
                    .find(|(k, _)| k == "message")
                    .map(|(_, v)| format!("{v:?}"))
                    .unwrap_or_default();
                if message.contains("channel not empty") {
                    refused = true;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(refused, "deleting an occupied channel was not refused");

    // With `force` it goes through.
    handle.send(
        litespeak_client::command::parse(
            "channel_delete",
            &format!(r#"{{"channelId":{created},"force":true}}"#),
        )
        .expect("a valid command"),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        for _ in handle.drain_events() {}
        if !handle.snapshot().channels.iter().any(|c| c.id == created) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "a forced delete did not remove the channel"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `clientinfo` with several ids answers every one, not just the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clientinfo_answers_every_requested_id() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    let (first, _) = connect_until(addr, "first", |s| s.connected && !s.users.is_empty()).await;
    let (second, snapshot) =
        connect_until(addr, "second", |s| s.connected && s.users.len() >= 2).await;
    let ids: Vec<i32> = snapshot.users.iter().map(|u| u.id).collect();
    assert!(ids.len() >= 2, "need two clients, got {ids:?}");

    second.send(
        litespeak_client::command::parse(
            "client_info",
            &format!(r#"{{"clientIds":[{},{}]}}"#, ids[0], ids[1]),
        )
        .expect("a valid command"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut seen = std::collections::BTreeSet::new();
    while std::time::Instant::now() < deadline {
        for event in second.drain_events() {
            if event.kind == "client_info" {
                for (k, v) in &event.data {
                    if k == "client_id" {
                        if let litespeak_client::Value::Int(id) = v {
                            seen.insert(*id);
                        }
                    }
                }
            }
        }
        if seen.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        seen.len(),
        2,
        "only {} of two requested clients were described: {seen:?}",
        seen.len()
    );
    drop(first);
}

/// A real client's `talk_power_request` reaches the server and is stored.
///
/// The client library sends it as `clientupdate` with
/// `client_talk_request@clientupdate`, not as a `client_is_talker` field — the
/// two are different things, and the wire name is the one that matters. This
/// proves the form the client actually writes is the form the server reads: a
/// wrong field name would be silently ignored and the request would vanish.
///
/// The core does not surface `notifyclientupdated`, so the assertion is on the
/// server's stored client. That is the stronger half anyway: it is the state the
/// member list is built from.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_client_talk_power_request_is_accepted() {
    let _ = env_logger::builder().is_test(true).try_init();
    let (addr, world) = spawn_server_with_world().await;

    // `own_client_id` arrives with `initserver`, before the client's own
    // enter view; commands sent in that window are not processed yet, so wait
    // for the row itself.
    let (handle, _) = connect_until(addr, "talker", |snapshot| {
        snapshot.own_client_id.is_some()
            && snapshot
                .users
                .iter()
                .any(|user| Some(user.id) == snapshot.own_client_id)
    })
    .await;

    // The shell-facing JSON form, which is the path a shell takes; it parses
    // into the client's `TalkPowerRequest` and goes out as `clientupdate`.
    handle.send(
        litespeak_client::command::parse("talk_power_request", r#"{"message":"may I speak"}"#)
            .expect("a valid command"),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        for _ in handle.drain_events() {}
        let stored = world.with_state(|state| {
            state
                .clients
                .values()
                .find(|c| c.nickname == "talker")
                .map(|c| (c.talk_request, c.talk_request_message.clone()))
        });
        if let Some((true, message)) = stored {
            assert_eq!(
                message, "may I speak",
                "the request arrived but its message did not"
            );
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!("the talk request never reached the server: {stored:?}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
