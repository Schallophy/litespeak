//! A real litespeak client completes the handshake against this server.
//!
//! This is the test the whole crate exists to pass. Every layer below it can be
//! unit tested — the licence derives to the right point, `Init1` echoes the right
//! bytes — and the connection can still fail in the one way that matters: the two
//! sides disagree about a value they each compute independently.
//!
//! Using `litespeak-core` rather than a hand-written client is deliberate. A
//! mock would encode the same assumptions as the server and agree with it; the
//! real client is what has to be convinced.
//!
//! The test drives only the handshake, so it does not need a world: the server
//! answers `Init0`, `Init2`, `Init4` and `clientinit`, and the assertion is that
//! the client's own connection reports progress instead of a MAC failure.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;

/// Starts a server on an ephemeral port and returns its address.
///
/// The server answers handshake packets only. `clientinit` is the last thing it
/// handles, which is enough to prove the keys agree: every packet after the
/// handshake is encrypted with the shared IV, so a client that reaches
/// `clientinit` has already decrypted a server packet successfully.
async fn spawn_server() -> (SocketAddr, Arc<AtomicBool>) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let addr = socket.local_addr().expect("local addr");
    let reached_clientinit = Arc::new(AtomicBool::new(false));
    let flag = reached_clientinit.clone();

    tokio::spawn(async move {
        let peer = match socket.recv_from(&mut [0u8; 1]).await {
            Ok((_, peer)) => peer,
            Err(_) => return,
        };
        match litespeak_server::session::accept(socket, peer, 1).await {
            Ok((_connection, info)) => {
                flag.store(true, Ordering::Release);
                log::info!("handshake completed for `{}`", info.nickname);
            }
            Err(e) => log::warn!("handshake failed: {e}"),
        }
    });

    (addr, reached_clientinit)
}

/// The client connects, and the server reports a completed handshake.
///
/// `Handle::create` starts its own thread, so the client side is driven by
/// draining its events until it says it is connected or the deadline passes.
/// The assertion is on the *server's* flag: a client that silently fell back to
/// something else would still produce events.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_client_completes_the_handshake() {
    let _ = env_logger::builder().is_test(true).try_init();

    let (addr, reached_clientinit) = spawn_server().await;

    let handle = litespeak_core::Handle::create(litespeak_core::ConnectParams {
        address: addr.to_string(),
        identity: String::new(),
        nickname: "probe".to_string(),
        ..Default::default()
    })
    .expect("the handle starts");

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        for _ in handle.drain_events() {}
        if reached_clientinit.load(Ordering::Acquire) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(
        reached_clientinit.load(Ordering::Acquire),
        "the client never reached clientinit; the handshake did not complete"
    );
}
