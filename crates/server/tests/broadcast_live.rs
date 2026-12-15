//! A change one client makes reaches the others.
//!
//! Everything above tests a session against the world. This tests the path that
//! actually makes a server feel alive: one client acts, and another sees it. A
//! broadcast that never arrives leaves the two clients disagreeing about who is
//! where, and nothing reports it — the packets are simply absent.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_client::{ConnectParams, Handle, Snapshot};
use litespeak_server::commands::ServerConfig;
use litespeak_server::world::{Channel, World};

async fn spawn_server() -> SocketAddr {
    spawn_server_with_world(World::new()).await
}

async fn spawn_server_with_world(world: Arc<World>) -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let config = ServerConfig::default();

    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, _finished| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            tokio::spawn(async move {
                let _ = litespeak_server::session::serve(udp, peer, addr, incoming, world, config)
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

/// Waits until `done` holds for every snapshot, driving all event queues.
async fn wait_for(
    handles: &[&Handle],
    what: &str,
    done: impl Fn(&[Snapshot]) -> bool,
) -> Vec<Snapshot> {
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    loop {
        for handle in handles {
            for _ in handle.drain_events() {}
        }
        let snapshots: Vec<_> = handles.iter().map(|h| h.snapshot()).collect();
        if done(&snapshots) {
            return snapshots;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "{what} did not happen; users were {:?}",
                snapshots
                    .iter()
                    .map(|s| s
                        .users
                        .iter()
                        .map(|u| u.nickname.clone())
                        .collect::<Vec<_>>())
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A client that disconnects disappears from the other client's member list.
///
/// Without the `notifyclientleftview` broadcast the departed member stays in the
/// list forever, which looks like a server that lost a packet rather than one
/// that noticed the disconnect.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disconnect_removes_the_member_from_the_other_client() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    let first = connect(addr, "first");
    let second = connect(addr, "second");

    wait_for(&[&first, &second], "both members to appear", |s| {
        s.iter().all(|s| s.users.len() >= 2)
    })
    .await;

    // `close` sends `clientdisconnect`, which is the signal a server acts on.
    // Dropping the handle instead closes the socket silently, and the server
    // then waits for its own 30-second timeout before noticing — which is the
    // ghost this test would otherwise be measuring.
    let mut second = second;
    second.close();
    drop(second);

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        for _ in first.drain_events() {}
        let snapshot = first.snapshot();
        if snapshot.users.len() == 1 {
            assert_eq!(snapshot.users[0].nickname, "first");
            return;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "the departed member is still listed: {:?}",
                snapshot
                    .users
                    .iter()
                    .map(|u| u.nickname.clone())
                    .collect::<Vec<_>>()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A nickname change made by one client reaches the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_nickname_change_reaches_the_other_client() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    let first = connect(addr, "first");
    let second = connect(addr, "second");

    wait_for(&[&first, &second], "both members to appear", |s| {
        s.iter().all(|s| s.users.len() >= 2)
    })
    .await;

    second.send(
        litespeak_client::command::parse("set_nickname", r#"{"nickname":"renamed"}"#)
            .expect("a valid command"),
    );

    let snapshots = wait_for(
        &[&first, &second],
        "the rename to reach the first client",
        |s| s[0].users.iter().any(|u| u.nickname == "renamed"),
    )
    .await;

    assert!(
        snapshots[0].users.iter().any(|u| u.nickname == "renamed"),
        "the first client did not learn the new nickname: {:?}",
        snapshots[0]
            .users
            .iter()
            .map(|u| u.nickname.clone())
            .collect::<Vec<_>>()
    );
}

/// A `serveredit` made by one client reaches the other as `server_updated`.
///
/// The edited server broadcasts both the name change and the settings half. A
/// client that shows the host message has to learn it changed without asking;
/// the notification is what carries it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_edit_reaches_the_other_client() {
    let _ = env_logger::builder().is_test(true).try_init();

    let addr = spawn_server().await;
    // The admin has to be the *first* client: the first to ever join is the one
    // promoted to Server Admin, and `serveredit` needs that permission. Joining
    // both at once let either win the race, so the edit was sometimes refused.
    let admin = connect(addr, "admin");
    wait_for(&[&admin], "the admin to join", |s| !s[0].users.is_empty()).await;
    let other = connect(addr, "other");
    wait_for(&[&admin, &other], "both members to appear", |s| {
        s.iter().all(|s| s.users.len() >= 2)
    })
    .await;

    admin.send(
        litespeak_client::command::parse(
            "server_edit",
            r#"{"name":"Renamed","properties":{"virtualserver_hostmessage":"new rules"}}"#,
        )
        .expect("a valid command"),
    );

    // Earlier notifications exist too — joining a client changes the count and
    // emits one — so wait for the one that names the new server, not the first
    // `server_updated` in the queue.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        for event in other.drain_events() {
            if event.kind != "server_updated" {
                continue;
            }
            let field = |key: &str| {
                event
                    .data
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
            };
            if field("name") == Some(litespeak_client::Value::Str("Renamed".into())) {
                return;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the other client never heard the server was edited"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A channel switch reaches the other clients exactly once.
///
/// The move is broadcast for the channel left and the channel entered. A voice
/// client subscribes to nothing, so it receives *every* channel event — and
/// the same move arriving twice made the official client apply it twice and
/// answer "already member of channel", which dropped the connection. One
/// person's channel switch could disconnect everyone else on the server.
///
/// The count is taken from the packets the peer receives, not from a client's
/// reaction: our own client tolerates the duplicate, the official one does not.
#[test]
fn a_channel_switch_is_broadcast_once() {
    use litespeak_server::commands::Dispatcher;
    use litespeak_server::world::World;

    let world = World::new();
    let (mover, mover_db) = world.with_state(|state| {
        let (id, db) =
            state.add_client("mover".into(), "mover".into(), String::new(), String::new());
        state.database.insert(
            "mover".into(),
            litespeak_server::store::StoredClient {
                database_id: db,
                uid: "mover".into(),
                nickname: "mover".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![litespeak_server::world::GUEST_SERVER_GROUP],
                channel_group: litespeak_server::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        state.promote_to_admin(db);
        (id, db)
    });
    let watcher = world.with_state(|state| {
        let (id, db) = state.add_client(
            "watcher".into(),
            "watcher".into(),
            String::new(),
            String::new(),
        );
        state.database.insert(
            "watcher".into(),
            litespeak_server::store::StoredClient {
                database_id: db,
                uid: "watcher".into(),
                nickname: "watcher".into(),
                base_nickname: String::new(),
                description: String::new(),
                icon_id: 0,
                name_phonetic: String::new(),
                server_groups: vec![litespeak_server::world::GUEST_SERVER_GROUP],
                channel_group: litespeak_server::world::GUEST_CHANNEL_GROUP,
                first_connected: 0,
                last_connected: 0,
                total_connections: 1,
                permissions: Vec::new(),
            },
        );
        id
    });
    let _ = mover_db;

    // A voice client subscribes to nothing, so it receives every channel
    // event. That is the peer the duplicate reached.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    world.register(watcher, tx);

    let dispatcher = Dispatcher::new(world.clone(), ServerConfig::default());

    // A second channel, and a client that moves into it.
    world.with_state(|state| {
        let id = state.next_channel_id();
        let mut channel = litespeak_server::world::Channel::default_channel();
        channel.id = id;
        channel.name = "Elsewhere".into();
        channel.is_default = false;
        state.channels.insert(id, channel);
    });
    let target = world.with_state(|state| {
        state
            .channels
            .values()
            .find(|c| c.name == "Elsewhere")
            .expect("the channel exists")
            .id
    });

    dispatcher.handle(
        mover,
        format!("clientmove clid={mover} cid={target}").as_bytes(),
    );

    let mut moves = 0;
    while let Ok(packet) = rx.try_recv() {
        let body = String::from_utf8_lossy(packet.content()).into_owned();
        if body.starts_with("notifyclientmoved") {
            moves += 1;
        }
    }
    assert_eq!(
        moves, 1,
        "the channel switch was broadcast {moves} times; the official client \
         applies it twice and answers \"already member of channel\""
    );
}

/// A server-group create/delete reaches both clients' group tables.
///
/// The full list is a notification, not a private reply: the book replaces its
/// old table on it, so the deleted row disappears. Before this, the acting
/// client could drop the group locally and the other client kept drawing it
/// forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_group_delete_reaches_the_other_client() {
    let _ = env_logger::builder().is_test(true).try_init();
    let addr = spawn_server().await;
    // The first *client* is the admin slot. Connect it and let the server
    // register it before the guest joins; two simultaneous connects race for
    // that slot.
    let first = connect(addr, "first");
    wait_for(&[&first], "the admin to connect", |s| s[0].connected).await;
    let second = connect(addr, "second");

    wait_for(&[&first, &second], "both members to appear", |s| {
        s.iter().all(|s| s.users.len() >= 2)
    })
    .await;

    first.send(
        litespeak_client::command::parse("server_group_create", r#"{"name":"Doomed"}"#)
            .expect("a valid group create"),
    );

    let created = wait_for(&[&first, &second], "the group on both clients", |s| {
        s.iter()
            .all(|s| s.server_groups.iter().any(|g| g.name == "Doomed"))
    })
    .await;
    let group_id = created[0]
        .server_groups
        .iter()
        .find(|g| g.name == "Doomed")
        .expect("the created group")
        .id;

    let delete = format!(r#"{{"groupId":{group_id}}}"#);
    first.send(
        litespeak_client::command::parse("server_group_delete", &delete)
            .expect("a valid group delete"),
    );

    wait_for(&[&first, &second], "the group to disappear", |s| {
        s.iter()
            .all(|s| !s.server_groups.iter().any(|g| g.name == "Doomed"))
    })
    .await;
}

/// Switching to selective subscriptions must not clear the current room's
/// members, including the client itself, from the TeamSpeak client book.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unsubscribe_all_keeps_the_current_channel_members() {
    let world = World::new();
    let other = world.with_state(|state| {
        let id = state.next_channel_id();
        state.channels.insert(
            id,
            Channel {
                id,
                name: "Other".into(),
                ..Channel::default_channel()
            },
        );
        id as i64
    });
    let addr = spawn_server_with_world(world).await;
    let first = connect(addr, "first");
    let second = connect(addr, "second");
    let send = |name| {
        first.send(litespeak_client::command::parse(name, "").expect("valid command"));
    };
    let subscribed = |s: &Snapshot, id| {
        s.channels
            .iter()
            .find(|c| c.id == id)
            .expect("known channel")
            .subscribed
    };

    let before = wait_for(&[&first, &second], "both current members to appear", |s| {
        s.iter().all(|s| s.users.len() == 2)
    })
    .await;
    let own = before[0].own_client_id.expect("own client ID");
    let current = before[0].own_channel_id.expect("current channel");
    assert_ne!(current, other);

    for _ in 0..2 {
        send("channel_subscribe_all");
        wait_for(&[&first], "both channels to be subscribed", |s| {
            subscribed(&s[0], other)
        })
        .await;
        send("channel_unsubscribe_all");
        let after = wait_for(&[&first], "the other channel to unsubscribe", |s| {
            !subscribed(&s[0], other)
        })
        .await;
        let first = &after[0];
        assert_eq!(first.own_channel_id, Some(current));
        assert!(
            first.users.iter().any(|u| u.id == own),
            "the client lost itself"
        );
        assert!(
            first.users.iter().any(|u| u.nickname == "second"),
            "the client lost its channel peer"
        );
    }

    // A member who stayed visible must still be audible. Feed synthetic PCM
    // through the real encoder, UDP relay and receiving client's decoder.
    let tone: [i16; 960] =
        std::array::from_fn(|i| (4000.0 * (std::f32::consts::TAU * i as f32 / 96.0).sin()) as i16);
    let mut audible = false;
    let mut received = [0; 960];
    for _ in 0..100 {
        second.inner().push_capture(&tone);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let count = first.inner().read_playback(&mut received);
        if received[..count]
            .iter()
            .any(|sample| sample.unsigned_abs() > 100)
        {
            audible = true;
            break;
        }
    }
    assert!(audible, "the current channel peer was no longer audible");
}

/// The official server keeps only the current channel in selective mode.
/// Occupants of both rooms make stale visibility and missing arrivals observable.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn selective_subscriptions_follow_a_move_and_keep_manual_subscriptions() {
    let world = World::new();
    let (home, away) = world.with_state(|state| {
        let home = state.default_channel() as i64;
        let away = state.next_channel_id();
        state.channels.insert(
            away,
            Channel {
                id: away,
                name: "Away".into(),
                is_default: false,
                ..Channel::default_channel()
            },
        );
        (home, away as i64)
    });
    let addr = spawn_server_with_world(world).await;
    let traveler = connect(addr, "traveler");
    let home_peer = connect(addr, "home");
    let away_peer = connect(addr, "away");
    let send = |h: &Handle, name, args: &str| {
        h.send(litespeak_client::command::parse(name, args).expect("valid command"));
    };
    let knows = |s: &Snapshot, nick| s.users.iter().any(|m| m.nickname == nick);
    wait_for(&[&traveler, &home_peer, &away_peer], "three members", |s| {
        s.iter().all(|s| s.users.len() == 3)
    })
    .await;
    send(
        &away_peer,
        "join_channel",
        &format!(r#"{{"channelId":{away}}}"#),
    );
    wait_for(&[&traveler, &away_peer], "away resident to move", |s| {
        s[0].users
            .iter()
            .any(|m| m.nickname == "away" && m.channel_id == away)
            && s[1].own_channel_id == Some(away)
    })
    .await;
    for h in [&traveler, &home_peer, &away_peer] {
        send(h, "channel_unsubscribe_all", "");
    }
    wait_for(
        &[&traveler, &home_peer, &away_peer],
        "only current room members",
        |s| {
            s[0].users.len() == 2
                && s[1].users.len() == 2
                && s[2].users.len() == 1
                && !knows(&s[0], "away")
                && !knows(&s[2], "traveler")
        },
    )
    .await;
    send(
        &traveler,
        "join_channel",
        &format!(r#"{{"channelId":{away}}}"#),
    );
    wait_for(
        &[&traveler, &home_peer, &away_peer],
        "membership to follow the move",
        |s| {
            s[0].own_channel_id == Some(away)
                && knows(&s[0], "away")
                && !knows(&s[0], "home")
                && !knows(&s[1], "traveler")
                && knows(&s[2], "traveler")
        },
    )
    .await;

    send(
        &traveler,
        "channel_subscribe",
        &format!(r#"{{"channelId":{home},"subscribed":true}}"#),
    );
    wait_for(
        &[&traveler],
        "manual subscription shows the other resident",
        |s| knows(&s[0], "home"),
    )
    .await;
    send(
        &traveler,
        "join_channel",
        &format!(r#"{{"channelId":{home}}}"#),
    );
    wait_for(
        &[&traveler, &home_peer, &away_peer],
        "membership to follow the return move",
        |s| {
            s[0].own_channel_id == Some(home)
                && knows(&s[0], "home")
                && !knows(&s[0], "away")
                && knows(&s[1], "traveler")
                && !knows(&s[2], "traveler")
        },
    )
    .await;
    send(&traveler, "channel_subscribe_all", "");
    wait_for(
        &[&traveler],
        "full subscription restores the other room",
        |s| knows(&s[0], "away"),
    )
    .await;
    send(
        &traveler,
        "join_channel",
        &format!(r#"{{"channelId":{away}}}"#),
    );
    wait_for(&[&traveler], "full subscription retains both rooms", |s| {
        s[0].own_channel_id == Some(away) && knows(&s[0], "home") && knows(&s[0], "away")
    })
    .await;
}
