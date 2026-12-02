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
        state.add_client(
            "AAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            "probe".into(),
            String::new(),
            String::new(),
        );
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
        let _ = litespeak_server::query::serve(listener, served, Arc::new(account)).await;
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
