//! Fixtures shared by the end-to-end tests.
//!
//! Each test used to carry its own copy of `spawn_server` and `connect`: twelve
//! copies of the former and eleven of the latter, drifting apart. The server
//! fixture here is the shape the binary wires, so a test exercises the same
//! dispatch and session code the real process runs.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use litespeak_client::{ConnectParams, Handle, Snapshot};
use litespeak_server::commands::{Dispatcher, ServerConfig};
use litespeak_server::transfer::Transfers;
use litespeak_server::world::World;
use tokio::net::UdpSocket;

/// How long a wait may take before it is a failure.
const WAIT: Duration = Duration::from_secs(25);

/// A voice server on an ephemeral port, with its world so a test can read what
/// the client did.
pub async fn spawn_server_with_world() -> (SocketAddr, Arc<World>) {
    spawn_configured(World::new(), |_| {}).await
}

/// A voice server whose world the test may change before the first client
/// arrives.
pub async fn spawn_server_with(configure: impl FnOnce(&World)) -> (SocketAddr, Arc<World>) {
    spawn_configured(World::new(), configure).await
}

/// The common case: a server nobody needs to inspect.
pub async fn spawn_server() -> SocketAddr {
    spawn_server_with_world().await.0
}

/// A server backed by a registry, so `servercreate`/`serverlist` see more than
/// one virtual server.
///
/// Mirrors the binary: a client lands on the first server that accepts joins,
/// and is described *that* server.
pub async fn spawn_registry_server() -> SocketAddr {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    let registry = litespeak_server::registry::Registry::with_initial(
        litespeak_server::store::Stored::fresh(9987),
    );

    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, finished| {
            let udp = socket.clone();
            let registry = registry.clone();
            tokio::spawn(async move {
                let Some(server) = registry.first_running() else {
                    return;
                };
                let config = server.config(addr.port());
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
                    None,
                )
                .await;
                let _ = finished.send(true);
            });
        })
        .await;
    });

    addr
}

/// A server with a world the caller owns, plus the dispatcher and the file
/// transfer table, for the tests that drive `instanceedit` or move files.
pub async fn spawn_server_with_files(
    files: std::path::PathBuf,
    configure: impl FnOnce(&World),
) -> (SocketAddr, Arc<Dispatcher>) {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("udp"));
    let address = socket.local_addr().expect("addr");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("tcp");
    let ft_port = listener.local_addr().expect("addr").port();
    let transfers = Transfers::new(ft_port, files.clone());

    // The world owns the byte counters; wire them the way the binary does.
    let world = World::new();
    configure(&world);
    let counter = world.clone();
    transfers.set_on_transfer(Arc::new(move |upload, bytes| {
        counter.with_state(|state| {
            if upload {
                state.bytes_uploaded = state.bytes_uploaded.saturating_add(bytes);
            } else {
                state.bytes_downloaded = state.bytes_downloaded.saturating_add(bytes);
            }
        });
    }));

    transfers.install_listener(listener.into_std().expect("a std listener"));
    // The caps are read live, the way the binary wires them.
    let bandwidth_world = world.clone();
    transfers.set_bandwidth(Arc::new(move |upload| {
        bandwidth_world.with_state(|state| {
            if upload {
                state.settings.max_upload_bandwidth_total
            } else {
                state.settings.max_download_bandwidth_total
            }
        })
    }));
    let served = transfers.clone();
    tokio::spawn(async move {
        litespeak_server::transfer::serve_current(served).await;
    });

    let config = ServerConfig::default();
    let dispatcher = Arc::new(Dispatcher::with_files(
        world.clone(),
        config.clone(),
        files.clone(),
        transfers.clone(),
    ));
    let udp = socket.clone();
    tokio::spawn(async move {
        let _ = litespeak_server::socket::dispatch(udp, |peer, incoming, finished| {
            let udp = socket.clone();
            let world = world.clone();
            let config = config.clone();
            let files = files.clone();
            let transfers = transfers.clone();
            tokio::spawn(async move {
                let _ = litespeak_server::session::serve_with_files(
                    udp, peer, address, incoming, world, config, files, transfers, None, None, 1,
                    None,
                )
                .await;
                let _ = finished.send(true);
            });
        })
        .await;
    });

    (address, dispatcher)
}

async fn spawn_configured(
    world: Arc<World>,
    configure: impl FnOnce(&World),
) -> (SocketAddr, Arc<World>) {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
    let addr = socket.local_addr().expect("local addr");
    configure(&world);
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

/// A client that starts connecting; call [`wait_connected`] before using it.
pub fn connect(addr: SocketAddr, nickname: &str) -> Handle {
    Handle::create(ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: nickname.to_string(),
        ..Default::default()
    })
    .expect("the handle starts")
}

/// Drives the client until it reports connected.
pub fn wait_connected(handle: &Handle) {
    wait_until(handle, "connected", |snapshot| snapshot.connected);
}

/// Drives the client until `done` holds, returning the snapshot that matched.
///
/// Panics with `what` in the message when the deadline passes, so a failed test
/// names the state it was waiting for instead of only the assertion.
pub fn wait_until(handle: &Handle, what: &str, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let deadline = Instant::now() + WAIT;
    loop {
        for _ in handle.drain_events() {}
        let snapshot = handle.snapshot();
        if done(&snapshot) {
            return snapshot;
        }
        if Instant::now() >= deadline {
            panic!("the client never reached `{what}`");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The same wait across several clients, returning every snapshot.
///
/// The event queues are drained after the check, so a test that looks at the
/// events afterwards still sees them.
pub async fn wait_for(
    handles: &[&Handle],
    what: &str,
    done: impl Fn(&[Snapshot]) -> bool,
) -> Vec<Snapshot> {
    let deadline = Instant::now() + WAIT;
    loop {
        let snapshots: Vec<_> = handles.iter().map(|h| h.snapshot()).collect();
        if done(&snapshots) {
            return snapshots;
        }
        for handle in handles {
            for _ in handle.drain_events() {}
        }
        if Instant::now() >= deadline {
            panic!("the clients never reached `{what}`");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Connects and drives the client until `done` holds, returning both.
pub async fn connect_until(
    addr: SocketAddr,
    nickname: &str,
    done: impl Fn(&Snapshot) -> bool,
) -> (Handle, Snapshot) {
    let handle = connect(addr, nickname);
    let deadline = Instant::now() + WAIT;
    loop {
        for _ in handle.drain_events() {}
        let snapshot = handle.snapshot();
        if done(&snapshot) {
            return (handle, snapshot);
        }
        if Instant::now() >= deadline {
            return (handle, snapshot);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
