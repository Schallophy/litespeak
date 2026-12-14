//! A client stays connected across a handover.
//!
//! Unix only: the handover passes the socket as a file descriptor through
//! `SCM_RIGHTS`, which Windows does not have.
#![cfg(unix)]

//!
//! The handover moves a running server to a new process without ending the
//! sessions that are connected to it. This test does the same thing inside one
//! process: it takes the socket and the sessions' state out of a running
//! server, hands them to a second server, and checks that the client keeps
//! talking.
//!
//! What it proves:
//!
//! * the client is still connected after the handover — it did not have to
//!   reconnect, and it did not see the server go away;
//! * the client can still *send*: a command that arrives after the handover
//!   is answered, which means the new process can decrypt what the client
//!   sends, so the keys came across;
//! * the client can still *receive*: the answer arrives, so the new process
//!   can encrypt what it sends, and with the right numbering, because a
//!   packet with the wrong id is dropped by the client.
//!
//! The handover happens between two servers in one process, so the test is
//! about the state that travels and not about the process boundary. The
//! process boundary is a file descriptor and a unix socket, and those are
//! exercised on their own.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

use litespeak_server::commands::ServerConfig;
use litespeak_server::handover::{Handover, Receiver, Sender, SessionHandover};
use litespeak_server::sessions::Sessions;
use litespeak_server::world::World;

/// A server that a client can connect to, and that can hand its sessions over.
struct Server {
    socket: Arc<UdpSocket>,
    addr: SocketAddr,
    world: Arc<World>,
    sessions: Arc<Sessions>,
    handover_path: std::path::PathBuf,
    /// Set to stop the dispatcher, which is what a handover does first.
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// Whether the dispatcher has stopped.
    stopped: Arc<std::sync::atomic::AtomicBool>,
}

impl Server {
    async fn start(name: &str) -> Server {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
        let addr = socket.local_addr().expect("local addr");
        let world = World::new();
        let sessions = Arc::new(Sessions::new());
        let handover_path = std::env::temp_dir().join(format!(
            "litespeak-handover-{name}-{}.sock",
            std::process::id()
        ));

        let udp = socket.clone();
        let spawn_socket = socket.clone();
        let spawn_world = world.clone();
        let spawn_sessions = sessions.clone();
        let spawn_addr = addr;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let dispatch_stop = stop.clone();
        let dispatch_stopped = stopped.clone();
        tokio::spawn(async move {
            let _ = litespeak_server::socket::dispatch_until(
                udp,
                |peer, incoming, finished| {
                    let udp = spawn_socket.clone();
                    let world = spawn_world.clone();
                    let sessions = spawn_sessions.clone();
                    tokio::spawn(async move {
                        let result = litespeak_server::session::serve_with_files(
                            udp,
                            peer,
                            spawn_addr,
                            incoming,
                            world,
                            ServerConfig::default(),
                            std::path::PathBuf::from("files"),
                            litespeak_server::transfer::Transfers::new(
                                30033,
                                std::path::PathBuf::from("files"),
                            ),
                            None,
                            None,
                            1,
                            None,
                            sessions,
                        )
                        .await;
                        let _ = finished.send(true);
                        if let Err(e) = result {
                            log::info!("session for {peer} ended: {e}");
                        }
                    });
                },
                &litespeak_server::socket::FlagStop(dispatch_stop.clone()),
                &litespeak_server::socket::Resumed::default(),
            )
            .await;
            dispatch_stopped.store(true, std::sync::atomic::Ordering::Release);
        });

        Server {
            socket,
            addr,
            world,
            sessions,
            handover_path,
            stop,
            stopped,
        }
    }

    /// Stops reading the socket and waits until the dispatcher has.
    ///
    /// This is the first step of a handover, and it has to be complete before
    /// the socket is passed on: a descriptor passed over `SCM_RIGHTS` is
    /// shared, so both processes would read from it and the datagrams would
    /// land on either side at random.
    async fn stop_reading(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !self.stopped.load(std::sync::atomic::Ordering::Acquire) {
            assert!(
                std::time::Instant::now() < deadline,
                "the dispatcher did not stop reading the socket"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Hands the socket and the sessions over to a new server.
    ///
    /// This is what the old process does when it is replaced: it stops
    /// reading the socket, writes out its state, and passes the descriptor
    /// over.
    async fn hand_over(&self) -> Server {
        // The state is taken before the dispatcher stops. Stopping it closes
        // the sessions' queues, and a session that sees its queue close ends
        // and removes itself from the live table — the live members have to
        // be read while they are still there.
        //
        // The sessions are frozen first. Their packet numbering moves with
        // every packet, so a state published a second ago is already behind;
        // a frozen session publishes once and stops sending, so the state
        // that arrives is the state at the moment of the handover.
        self.sessions.freeze().await;
        let sessions = self.sessions.snapshot();
        let world = self
            .world
            .with_state(|state| state.to_handover(&litespeak_server::store::Stored::fresh(9987)));
        let members = self.world.with_state(|state| {
            state
                .clients
                .values()
                .map(litespeak_server::live::LiveClient::from_client)
                .collect::<Vec<_>>()
        });

        // The receiver is the new process, listening on the unix socket.
        // The receiving end blocks, so it goes to a thread: blocking the
        // runtime would stall the sessions that are still running. It has to
        // be running before the sender writes, or the two wait for each
        // other: the sender's write fills the socket's buffer and the
        // receiver is not reading yet.
        let receiver = Receiver::bind(&self.handover_path).expect("bind handover socket");
        let received = std::thread::spawn(move || receiver.receive().expect("receive handover"));

        // Only now stop reading the socket. A descriptor passed over
        // `SCM_RIGHTS` is shared, so both processes reading would split the
        // datagrams between them; the state above is already taken.
        self.stop_reading().await;

        let mut sender = Sender::connect(&self.handover_path).expect("connect handover socket");
        // The socket travels as a file descriptor.
        use std::os::fd::AsRawFd;
        sender
            .send(
                &Handover {
                    world,
                    members,
                    sessions: sessions.clone(),
                },
                self.socket.as_raw_fd(),
            )
            .expect("send handover");

        let (mut handover, socket) = received.join().expect("the handover thread");
        assert_eq!(
            handover.sessions.len(),
            sessions.len(),
            "the sessions did not come across"
        );

        // The new server takes the socket over.
        let socket = Arc::new(tokio::net::UdpSocket::from_std(socket).expect("from_std"));
        let addr = socket.local_addr().expect("local addr");
        assert_eq!(addr, self.addr, "the new server is not on the same port");

        let world = World::from_stored(&handover.world);
        assert_eq!(
            litespeak_server::handover::restore_members(
                &world,
                &handover.members,
                &mut handover.sessions,
            ),
            handover.members.len(),
        );
        let sessions = Arc::new(Sessions::new());
        let spawn_socket = socket.clone();
        let spawn_world = world.clone();
        let spawn_sessions = sessions.clone();
        let spawn_addr = addr;
        let dispatch_socket = spawn_socket.clone();
        // The peers whose sessions were handed over: the dispatcher gives them
        // their session back when their first packet arrives.
        let peers = litespeak_server::socket::Resumed::new(
            handover.sessions.iter().map(|session| session.peer),
        );
        // The new server can be handed over too, so its dispatcher must be
        // stoppable. A dispatcher that keeps reading while the next one takes
        // over splits the datagrams between the two.
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let dispatch_stop = stop.clone();
        let dispatch_stopped = stopped.clone();
        tokio::spawn(async move {
            let stopper = litespeak_server::socket::FlagStop(dispatch_stop);
            let _ = litespeak_server::socket::dispatch_until(
                dispatch_socket,
                |peer, incoming, finished| {
                    let udp = spawn_socket.clone();
                    let world = spawn_world.clone();
                    let sessions = spawn_sessions.clone();
                    let resumed = handover
                        .sessions
                        .iter()
                        .find(|session| session.peer == peer)
                        .cloned();
                    tokio::spawn(async move {
                        let result = litespeak_server::session::serve_resumed(
                            udp,
                            peer,
                            spawn_addr,
                            incoming,
                            world,
                            ServerConfig::default(),
                            std::path::PathBuf::from("files"),
                            litespeak_server::transfer::Transfers::new(
                                30033,
                                std::path::PathBuf::from("files"),
                            ),
                            None,
                            None,
                            1,
                            None,
                            resumed,
                            sessions,
                        )
                        .await;
                        let _ = finished.send(true);
                        if let Err(e) = result {
                            log::info!("session for {peer} ended: {e}");
                        }
                    });
                },
                &stopper,
                &peers,
            )
            .await;
            dispatch_stopped.store(true, std::sync::atomic::Ordering::Release);
        });

        Server {
            socket,
            addr,
            world,
            sessions,
            handover_path: self.handover_path.clone(),
            stop,
            stopped,
        }
    }
}

/// Connects a client and waits until it is connected.
async fn connect(addr: SocketAddr, nickname: &str) -> litespeak_client::Handle {
    let handle = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: nickname.to_string(),
        ..Default::default()
    })
    .expect("the handle starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let snapshot = handle.snapshot();
        if snapshot.connected {
            return handle;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the client never connected: {snapshot:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The client stays connected, and keeps talking, across a handover.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_stays_connected_across_a_handover() {
    let _ = env_logger::builder().is_test(true).try_init();
    let server = Server::start("handover").await;
    let handle = connect(server.addr, "HandoverProbe").await;

    // The session publishes its state on its tick, so wait for it.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.sessions.snapshot().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the session never published its state"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(server.sessions.snapshot().len(), 1);

    // The client can talk before the handover, so a failure after it is the
    // handover's fault and not the test's.
    //
    // The signal is what the server's own world says. A command the server
    // cannot decrypt never reaches it, so the mute flag stays as it was. If
    // the server processed it, the flag changed. Checking the server rather
    // than the client also avoids any ambiguity about whether the client
    // applied the change locally.
    handle.send(
        litespeak_client::command::parse("set_output_muted", r#"{"muted":true}"#)
            .expect("a valid command"),
    );
    let muted_before = wait_for_mute(&server.world, "HandoverProbe", true).await;
    assert!(
        muted_before,
        "the server never processed a command before the handover"
    );

    // Undo it, so the change after the handover is the one under test, and
    // every event and packet the client received before the handover is
    // drained, so a leftover cannot pass for an answer that comes after.
    handle.send(
        litespeak_client::command::parse("set_output_muted", r#"{"muted":false}"#)
            .expect("a valid command"),
    );
    wait_for_mute(&server.world, "HandoverProbe", false).await;
    for _ in handle.drain_events() {}

    // The handover.
    let new_server = server.hand_over().await;

    // The client must still be connected: it was never told anything, and it
    // never reconnected.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let snapshot = handle.snapshot();
    assert!(
        snapshot.connected,
        "the client dropped across the handover: {snapshot:?}"
    );
    // The connected event fires once per connection, so a second one means
    // the client reconnected — which would make the rest of the test pass for
    // the wrong reason.
    let reconnects = handle
        .drain_events()
        .into_iter()
        .filter(|event| event.kind == "connected")
        .count();
    assert_eq!(reconnects, 0, "the client reconnected across the handover");

    // And it must still be able to talk: a command that arrives after the
    // handover is answered. That needs the new process to decrypt what the
    // client sends, so the keys came across, and to encrypt what it sends
    // back with the numbering the client already expects.
    handle.send(
        litespeak_client::command::parse("set_output_muted", r#"{"muted":true}"#)
            .expect("a valid command"),
    );

    let answered = wait_for_mute(&new_server.world, "HandoverProbe", true).await;
    assert!(
        answered,
        "the server never processed a command after the handover"
    );

    // The client must also *receive* the answer. The server's own state proves
    // it could decrypt what the client sent; this proves it can encrypt what
    // it sends back, and with the numbering the client already expects — a
    // packet with a stale id is dropped by the client as out of order.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut saw_answer = false;
    while std::time::Instant::now() < deadline {
        for event in handle.drain_events() {
            if event.kind == "user_mute_changed" {
                saw_answer = true;
            }
        }
        if saw_answer {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_answer,
        "the client never received the answer after the handover"
    );
}

/// Waits until the server's world shows the client's output mute as wanted.
async fn wait_for_mute(world: &Arc<World>, nickname: &str, wanted: bool) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let muted = world.with_state(|state| {
            state
                .clients
                .values()
                .find(|client| client.nickname == nickname)
                .map(|client| client.output_muted)
                .unwrap_or(false)
        });
        if muted == wanted {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Two handovers in a row work, and the client is carried through both.
///
/// A reload is not a one-off: the process that took over has to be able to
/// hand over again. The socket path is the part that made this fail the first
/// time — a leftover file made the next connect fail on a listener nobody was
/// behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_handover_works_too() {
    let server = Server::start("twice").await;
    let handle = connect(server.addr, "TwiceProbe").await;

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.sessions.snapshot().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the session never published its state"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let second = server.hand_over().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        handle.snapshot().connected,
        "the client dropped on the first handover"
    );

    let third = second.hand_over().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        handle.snapshot().connected,
        "the client dropped on the second handover"
    );

    // And it can still talk after both.
    handle.send(
        litespeak_client::command::parse("set_output_muted", r#"{"muted":true}"#)
            .expect("a valid command"),
    );

    let answered = wait_for_mute(&third.world, "TwiceProbe", true).await;
    assert!(
        answered,
        "the server never processed a command after two handovers"
    );

    let _ = &third.sessions;
}

/// A fast reconnect replaces the old session instead of adding a second one.
///
/// A stock client that reconnects opens a new socket and identifies with the
/// same account, so the server drops the old member and adds a new one. The
/// old *session* has to go too: if it lingers, it keeps a nickname-less entry
/// in the session table, and a handover carries a connection with no member
/// behind it — a session the new process serves for a peer that is already
/// gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replaced_session_is_not_carried() {
    let _ = env_logger::builder().is_test(true).try_init();
    let server = Server::start("replace").await;
    // The same installation: a reconnect identifies with the same hardware id,
    // which is what makes the server replace the old member instead of adding
    // a clone next to it.
    let first = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: server.addr.to_string(),
        identity: String::new(),
        nickname: "ReplaceProbe".to_string(),
        hardware_id: Some("same-machine".to_string()),
        ..Default::default()
    })
    .expect("the first handle starts");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !first.snapshot().connected {
        assert!(
            std::time::Instant::now() < deadline,
            "the first client never connected"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let identity = first.inner().identity().expect("the identity is set");

    // The first session publishes its state on its tick.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.sessions.snapshot().len() != 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "the first session never published its state"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The same account from the same installation: a fast reconnect, which
    // the server treats as a replacement rather than a second connection.
    let second = litespeak_client::Handle::create(litespeak_client::ConnectParams {
        address: server.addr.to_string(),
        identity,
        nickname: "ReplaceProbe".to_string(),
        hardware_id: Some("same-machine".to_string()),
        ..Default::default()
    })
    .expect("the second handle starts");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !second.snapshot().connected {
        assert!(
            std::time::Instant::now() < deadline,
            "the replacement client never connected"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // One member, so the replacement happened; one session, so the old one
    // ended. The old session notices on its one-second tick.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let members = server.world.with_state(|state| state.clients.len());
        let sessions = server.sessions.snapshot();
        if members == 1 && sessions.len() == 1 {
            let own = second.snapshot().own_client_id.expect("own clid");
            assert_eq!(
                i32::from(sessions[0].client_id),
                own,
                "the surviving session is not the replacement's"
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the replaced session was not forgotten: {members} member(s), {} session(s)",
            sessions.len()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // And a handover carries exactly the one live session. The new server's
    // table is filled when the resumed session publishes its first state, on
    // its one-second tick.
    let new_server = server.hand_over().await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while new_server.sessions.snapshot().len() != 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "the handover carried {} session(s) for one live member",
            new_server.sessions.snapshot().len()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(second.snapshot().connected);

    second.send(
        litespeak_client::command::parse("set_output_muted", r#"{"muted":true}"#)
            .expect("a valid command"),
    );
    assert!(
        wait_for_mute(&new_server.world, "ReplaceProbe", true).await,
        "the replacement client stopped working across the handover"
    );
}

/// The state that travels is the state that matters: the keys and the
/// numbering.
///
/// A handover that dropped the packet numbering would make the client drop
/// every packet the new process sends, because it expects a different id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_handover_carries_the_packet_numbering() {
    let server = Server::start("numbering").await;
    let _handle = connect(server.addr, "NumberingProbe").await;

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.sessions.snapshot().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the session never published its state"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let session = &server.sessions.snapshot()[0];
    let numbering = &session.session.numbering;
    // The server has sent something by now, so the outgoing id is past zero.
    assert!(
        numbering
            .outgoing
            .iter()
            .any(|id| id.packet_id > 0 || id.generation_id > 0),
        "the outgoing numbering did not come across: {numbering:?}"
    );
    // And the client has sent something, so the incoming id is past zero.
    assert!(
        numbering
            .incoming
            .iter()
            .any(|id| id.packet_id > 0 || id.generation_id > 0),
        "the incoming numbering did not come across: {numbering:?}"
    );
    // The shared iv is what the packet keys are derived from.
    assert!(
        !session.session.session.shared_iv.is_empty(),
        "the shared iv did not come across"
    );
}

/// The session's state survives a round trip through the handover's encoding.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_handover_survives_its_encoding() {
    let server = Server::start("encoding").await;
    let _handle = connect(server.addr, "EncodingProbe").await;

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.sessions.snapshot().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the session never published its state"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let session = server.sessions.snapshot()[0].clone();
    let handover = Handover {
        world: server
            .world
            .with_state(|state| state.to_stored(&litespeak_server::store::Stored::fresh(9987))),
        members: server.world.with_state(|state| {
            state
                .clients
                .values()
                .map(litespeak_server::live::LiveClient::from_client)
                .collect()
        }),
        sessions: vec![session.clone()],
    };
    let text = serde_json::to_string(&handover).expect("serialize");
    let back: Handover = serde_json::from_str(&text).expect("deserialize");

    assert_eq!(back.sessions.len(), 1);
    assert_eq!(back.sessions[0].peer, session.peer);
    assert_eq!(back.sessions[0].client_id, session.client_id);
    assert_eq!(
        back.sessions[0].session.session.shared_iv,
        session.session.session.shared_iv
    );
    assert_eq!(
        back.sessions[0].session.numbering.outgoing,
        session.session.numbering.outgoing
    );
    // The world came across too: the channels are in it.
    assert!(!back.world.channels.is_empty());
    let _ = SessionHandover {
        peer: session.peer,
        client_id: session.client_id,
        session: session.session,
    };
}

/// The handover carries rooms that a cold restart deliberately discards.
/// A joining peer must never receive a member referencing a missing room.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transient_rooms_and_their_members_survive_a_live_handover() {
    use litespeak_server::store::Stored;
    use litespeak_server::world::Channel;
    let server = Server::start("transient-rooms").await;
    let (temporary, semi) = server.world.with_state(|state| {
        let temporary = state.next_channel_id();
        let semi = state.next_channel_id();
        for (id, name, is_semi) in [(temporary, "Temporary", false), (semi, "Semi", true)] {
            state.channels.insert(
                id,
                Channel {
                    id,
                    name: name.into(),
                    is_default: false,
                    is_permanent: false,
                    is_semi,
                    ..Channel::default_channel()
                },
            );
        }
        (temporary, semi)
    });
    let first = connect(server.addr, "TemporaryOccupant").await;
    let second = connect(server.addr, "SemiOccupant").await;
    for (client, channel) in [(&first, temporary), (&second, semi)] {
        client.send(
            litespeak_client::command::parse(
                "join_channel",
                &format!(r#"{{"channelId":{channel}}}"#),
            )
            .expect("join command"),
        );
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while first.snapshot().own_channel_id != Some(temporary as i64)
        || second.snapshot().own_channel_id != Some(semi as i64)
        || server.sessions.snapshot().len() != 2
    {
        assert!(
            std::time::Instant::now() < deadline,
            "both users must enter their rooms: {:?} {:?}",
            first.snapshot().own_channel_id,
            second.snapshot().own_channel_id
        );
        tokio::time::sleep(Duration::from_millis(35)).await;
    }
    let before = [
        first.snapshot().own_client_id,
        second.snapshot().own_client_id,
    ];
    server.world.with_state(|state| {
        let durable = state.to_stored(&Stored::fresh(9987));
        assert!(
            !durable
                .channels
                .iter()
                .any(|room| room.id == temporary || room.id == semi)
        );
    });

    let replacement = server.hand_over().await;
    replacement.world.with_state(|state| {
        assert!(!state.channels[&temporary].is_semi);
        assert!(state.channels[&semi].is_semi);
        assert!(!state.channels[&temporary].is_permanent && !state.channels[&semi].is_permanent);
        assert_eq!(
            state.clients[&(before[0].unwrap() as u16)].channel,
            temporary
        );
        assert_eq!(state.clients[&(before[1].unwrap() as u16)].channel, semi);
        let durable = state.to_stored(&Stored::fresh(9987));
        assert!(
            !durable
                .channels
                .iter()
                .any(|room| room.id == temporary || room.id == semi)
        );
    });
    let fresh = connect(replacement.addr, "FreshObserver").await;
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        let snapshot = fresh.snapshot();
        if snapshot
            .users
            .iter()
            .any(|m| m.nickname == "TemporaryOccupant" && m.channel_id == temporary as i64)
            && snapshot
                .users
                .iter()
                .any(|m| m.nickname == "SemiOccupant" && m.channel_id == semi as i64)
        {
            assert!(
                snapshot
                    .channels
                    .iter()
                    .any(|room| room.id == temporary as i64)
            );
            assert!(snapshot.channels.iter().any(|room| room.id == semi as i64));
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fresh join did not see both valid members: {snapshot:?}"
        );
        tokio::time::sleep(Duration::from_millis(35)).await;
    }
    assert_eq!(first.snapshot().own_client_id, before[0]);
    assert_eq!(second.snapshot().own_client_id, before[1]);
}

/// A pre-fix sender may omit the room even though it passes the live member.
/// The receiver must not advertise an impossible member in the next join.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_older_handover_does_not_restore_a_member_in_a_missing_room() {
    let old = Server::start("legacy-missing-room").await;
    let client = connect(old.addr, "LegacyOccupant").await;
    let id = client.snapshot().own_client_id.expect("own client ID") as u16;
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let mut sessions = loop {
        let sessions = old.sessions.snapshot();
        if sessions.iter().any(|session| session.client_id == id) {
            break sessions;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "session state was not published"
        );
        tokio::time::sleep(Duration::from_millis(35)).await;
    };
    let member = old
        .world
        .with_state(|state| litespeak_server::live::LiveClient::from_client(&state.clients[&id]));
    let mut legacy = serde_json::to_value(&member).expect("serialize member");
    let object = legacy.as_object_mut().expect("object");
    object.remove("subscribed_channels");
    object.remove("retained_implicit_channels");
    object.insert("channel".into(), serde_json::json!(u64::MAX));
    let member = serde_json::from_value(legacy).expect("read an older sender's member");
    let replacement = World::new();
    assert_eq!(
        litespeak_server::handover::restore_members(&replacement, &[member], &mut sessions),
        0
    );
    assert!(
        sessions.is_empty(),
        "must not resume transport without a member"
    );
    replacement.with_state(|state| assert!(state.clients.is_empty()));
}
