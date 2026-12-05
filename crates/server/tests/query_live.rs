//! ServerQuery answers a real TCP client.
//!
//! The unit tests check the dispatch table; this checks the wire: the greeting a
//! client waits for, a command line ending in `\n`, and a reply followed by
//! `error id=0 msg=ok`. A script that speaks this protocol is the main consumer
//! of a TeamSpeak server, so the framing matters as much as the content.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::query::QueryAccount;
use litespeak_server::world::World;

/// Starts a query server on an ephemeral port.
async fn spawn_query(password: Option<&str>) -> (SocketAddr, Arc<Dispatcher>) {
    let world = World::new();
    world.with_state(|state| {
        let (_, database_id) = state.add_client(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            "probe".into(),
            String::new(),
            String::new(),
        );
        // The client is the Server Admin: `clientsetserverquerylogin` is an
        // administrative action, and a Guest is refused it by design.
        state.promote_to_admin(database_id);
    });
    let dispatcher = Arc::new(Dispatcher::new(world, ServerConfig::default()));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("addr");
    let account = QueryAccount {
        name: "admin".into(),
        password: password.unwrap_or("").to_string(),
    };
    let served = dispatcher.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::query::serve(
            listener,
            served,
            Arc::new(account),
            litespeak_server::query::QueryConfig::default(),
        )
        .await;
    });
    (address, dispatcher)
}

/// Sends one line and reads the reply, up to and including the `error` line.
fn ask(stream: &mut BufReader<TcpStream>, line: &str) -> String {
    stream
        .get_mut()
        .write_all(format!("{line}\n").as_bytes())
        .expect("write");
    stream.get_mut().flush().expect("flush");

    let mut reply = String::new();
    loop {
        let mut buf = String::new();
        if stream.read_line(&mut buf).expect("read") == 0 {
            break;
        }
        reply.push_str(&buf);
        if buf.contains("error id=") {
            break;
        }
    }
    reply
}

fn connect(address: SocketAddr) -> BufReader<TcpStream> {
    let stream = TcpStream::connect(address).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    BufReader::new(stream)
}

/// The greeting arrives before any command is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_greeting_is_sent_first() {
    let (address, _) = spawn_query(None).await;
    let mut stream = connect(address);
    let mut greeting = String::new();
    stream.read_line(&mut greeting).expect("greeting");
    assert!(greeting.starts_with("TS3"), "got {greeting:?}");
}

/// A read-only command works without a login.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clientlist_answers_without_a_login() {
    let (address, _) = spawn_query(Some("secret")).await;
    let mut stream = connect(address);
    // The greeting's two lines.
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, "clientlist");
    assert!(reply.contains("client_nickname=probe"), "got {reply:?}");
    assert!(reply.contains("error id=0"), "got {reply:?}");
}

/// A write without a login is refused with the permission code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_without_login_is_refused() {
    let (address, dispatcher) = spawn_query(Some("secret")).await;
    let mut stream = connect(address);
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, "channelcreate channel_name=Query");
    assert!(reply.contains("error id=2568"), "got {reply:?}");

    // Nothing was created.
    let channels = dispatcher.world.with_state(|state| state.channels.len());
    assert_eq!(channels, 1, "a refused write must not change the world");
}

/// Logging in allows the write, and the world reflects it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_then_create_works() {
    let (address, dispatcher) = spawn_query(Some("secret")).await;
    let mut stream = connect(address);
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, "login admin secret");
    assert!(reply.contains("error id=0"), "got {reply:?}");

    let reply = ask(&mut stream, "channelcreate channel_name=FromQuery");
    assert!(reply.contains("error id=0"), "got {reply:?}");

    let names = dispatcher.world.with_state(|state| {
        state
            .channels
            .values()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>()
    });
    assert!(
        names.iter().any(|n| n == "FromQuery"),
        "the channel was not created: {names:?}"
    );
}

/// A wrong password is refused and leaves the session unauthenticated.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_password_is_refused() {
    let (address, _) = spawn_query(Some("secret")).await;
    let mut stream = connect(address);
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, "login admin wrong");
    assert!(reply.contains("error id=1538"), "got {reply:?}");

    let reply = ask(&mut stream, "channelcreate channel_name=Nope");
    assert!(reply.contains("error id=2568"), "got {reply:?}");
}

/// A ServerQuery login a client minted works on the query port.
///
/// `clientsetserverquerylogin` answers with a password. Without storing it, that
/// password authenticates nothing and the command is a lie; this checks the
/// round trip — the client creates the login, the query port accepts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_created_query_login_works() {
    let (address, dispatcher) = spawn_query(Some("secret")).await;

    // The dispatcher is the same one the query port uses, so a login written
    // through it is the login the port will check.
    let packets = dispatcher.handle(1, b"clientsetserverquerylogin client_login_name=alice");
    let password = packets
        .iter()
        .find(|packet| {
            packet
                .content()
                .starts_with(b"notifyclientserverqueryloginpassword")
        })
        .map(|packet| String::from_utf8_lossy(packet.content()).into_owned())
        .expect("a password is returned");
    let password = password
        .split("client_login_password=")
        .nth(1)
        .expect("the reply carries the password")
        .trim()
        .to_string();
    // The wire escapes the password (`\/` for `/`, `\s` for a space); the login
    // takes the raw value, so decode it the way a client would.
    let password = litespeak_server::query::to_command_body(&password);
    assert!(!password.is_empty(), "the reply carried an empty password");

    let mut stream = connect(address);
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, &format!("login alice {password}"));
    assert!(reply.contains("error id=0"), "login was refused: {reply}");
}

/// Reads whatever has arrived within `timeout`, returning an empty string if
/// nothing did.
///
/// A notification is not an answer to a line, so the test cannot use `ask`: it
/// has to wait for bytes the server sends unprompted, and "nothing arrived" is a
/// legitimate result that must not block.
fn read_for(stream: &mut BufReader<TcpStream>, timeout: Duration) -> String {
    stream
        .get_mut()
        .set_read_timeout(Some(timeout))
        .expect("timeout");
    let mut out = String::new();
    loop {
        let mut line = String::new();
        match stream.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => out.push_str(&line),
            Err(_) => break,
        }
    }
    out
}

/// `servernotifyregister event=server` delivers server changes to the query.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_query_receives_the_events_it_registers_for() {
    let (address, dispatcher) = spawn_query(Some("secret")).await;
    let mut stream = connect(address);
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, "login admin secret");
    assert!(reply.contains("error id=0"), "got {reply:?}");

    // Nothing is delivered before a registration.
    dispatcher.handle(0, b"channelcreate channel_name=BeforeRegister");
    assert!(
        read_for(&mut stream, Duration::from_millis(200)).is_empty(),
        "a query received events before registering"
    );

    let reply = ask(&mut stream, "servernotifyregister event=server");
    assert!(reply.contains("error id=0"), "got {reply:?}");

    dispatcher.handle(0, b"channelcreate channel_name=AfterRegister");
    let notifications = read_for(&mut stream, Duration::from_secs(5));
    assert!(
        notifications.contains("notifychannelcreated"),
        "the registration delivered nothing: {notifications:?}"
    );

    // `servernotifyunregister` stops the stream again.
    let reply = ask(&mut stream, "servernotifyunregister");
    assert!(reply.contains("error id=0"), "got {reply:?}");
    dispatcher.handle(0, b"channelcreate channel_name=AfterUnregister");
    assert!(
        read_for(&mut stream, Duration::from_millis(300)).is_empty(),
        "an unregistered query still received events"
    );
}

/// A registration for one channel does not deliver another channel's events,
/// and a text registration is separate from a structural one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_channel_registration_is_scoped_to_that_channel() {
    let (address, dispatcher) = spawn_query(Some("secret")).await;
    let mut stream = connect(address);
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, "login admin secret");
    assert!(reply.contains("error id=0"), "got {reply:?}");

    let reply = ask(&mut stream, "servernotifyregister event=channel id=1");
    assert!(reply.contains("error id=0"), "got {reply:?}");

    // A second channel is made and edited: neither is channel 1's business.
    dispatcher.handle(0, b"channelcreate channel_name=Other");
    dispatcher.handle(0, b"channeledit cid=2 channel_name=Renamed");
    assert!(
        read_for(&mut stream, Duration::from_millis(300)).is_empty(),
        "a channel 1 subscriber received another channel's events"
    );

    // Channel 1 is: editing it is delivered.
    dispatcher.handle(0, b"channeledit cid=1 channel_name=StillDefault");
    let notifications = read_for(&mut stream, Duration::from_secs(5));
    assert!(
        notifications.contains("notifychanneledited"),
        "the channel's own edit was dropped: {notifications:?}"
    );
}

/// An unknown event name is refused instead of silently registering nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_event_name_is_refused() {
    let (address, _) = spawn_query(Some("secret")).await;
    let mut stream = connect(address);
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, "login admin secret");
    assert!(reply.contains("error id=0"), "got {reply:?}");

    let reply = ask(&mut stream, "servernotifyregister event=nonsense");
    assert!(reply.contains("error id=1538"), "got {reply:?}");

    let reply = ask(&mut stream, "servernotifyregister");
    assert!(reply.contains("error id=1538"), "got {reply:?}");

    let reply = ask(&mut stream, "servernotifyregister event=textchannel");
    assert!(reply.contains("error id=1538"), "got {reply:?}");
}

/// A query connection cannot register before logging in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unauthenticated_registration_is_refused() {
    let (address, _) = spawn_query(Some("secret")).await;
    let mut stream = connect(address);
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, "servernotifyregister event=server");
    assert!(reply.contains("error id=2568"), "got {reply:?}");
}

/// Registrations accumulate, and a channel that does not exist is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registrations_accumulate_and_unknown_channels_are_refused() {
    let (address, dispatcher) = spawn_query(Some("secret")).await;
    let mut stream = connect(address);
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, "login admin secret");
    assert!(reply.contains("error id=0"), "got {reply:?}");

    let reply = ask(&mut stream, "servernotifyregister event=server");
    assert!(reply.contains("error id=0"), "got {reply:?}");
    let reply = ask(&mut stream, "servernotifyregister event=textserver");
    assert!(reply.contains("error id=0"), "got {reply:?}");

    // A structural change still arrives after the second registration: the
    // second one added a category rather than replacing the first.
    dispatcher.handle(0, b"channelcreate channel_name=StillWatched");
    let notifications = read_for(&mut stream, Duration::from_secs(5));
    assert!(
        notifications.contains("notifychannelcreated"),
        "the second registration replaced the first: {notifications:?}"
    );

    let reply = ask(&mut stream, "servernotifyregister event=channel id=999");
    assert!(reply.contains("error id=768"), "got {reply:?}");
}

/// `serversnapshotcreate` then `serversnapshotdeploy` restores the layout over
/// the real query transport, keeping channel ids so a client holding `cid=1`
/// still points at the default channel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_snapshot_round_trips_over_the_query_port() {
    let (address, dispatcher) = spawn_query(Some("secret")).await;
    let mut stream = connect(address);
    let mut line = String::new();
    stream.read_line(&mut line).expect("greeting");
    stream.read_line(&mut line).expect("greeting");

    let reply = ask(&mut stream, "login admin secret");
    assert!(reply.contains("error id=0"), "got {reply:?}");
    let reply = ask(&mut stream, "channelcreate channel_name=Alpha");
    assert!(reply.contains("error id=0"), "got {reply:?}");

    // The snapshot is one escaped value; the reply's `data=` is exactly what a
    // deploy reads back.
    let reply = ask(&mut stream, "serversnapshotcreate");
    let data = reply
        .split("data=")
        .nth(1)
        .expect("the snapshot is in the reply")
        .trim()
        .to_string();
    assert!(!data.is_empty(), "the snapshot was empty");

    // Delete the channel, then deploy: it comes back.
    let reply = ask(&mut stream, "channeldelete cid=2 force=1");
    assert!(reply.contains("error id=0"), "got {reply:?}");
    let channels = dispatcher.world.with_state(|state| state.channels.len());
    assert_eq!(channels, 1, "the delete did not take");

    let reply = ask(&mut stream, &format!("serversnapshotdeploy data={data}"));
    assert!(
        reply.contains("error id=0"),
        "the deploy was refused: {reply:?}"
    );

    let names = dispatcher.world.with_state(|state| {
        state
            .channels
            .values()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>()
    });
    assert!(
        names.iter().any(|n| n == "Alpha"),
        "Alpha did not return: {names:?}"
    );
    // The default channel kept its id, so a client holding `cid=1` is intact.
    let default_id = dispatcher
        .world
        .with_state(|state| state.channels.values().find(|c| c.is_default).map(|c| c.id));
    assert_eq!(default_id, Some(1), "the default channel was renumbered");
}
