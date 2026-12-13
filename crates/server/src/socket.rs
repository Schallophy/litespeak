//! Giving each connection its own view of one shared UDP socket.
//!
//! [`tsproto::connection::Connection`] owns a socket and polls it for packets
//! itself. A server, though, has *one* port and many peers: the operating system
//! delivers every datagram to the same socket, so something has to look at the
//! source address and hand each packet to the connection it belongs to.
//!
//! That "something" is [`dispatch`]. It reads from the shared socket once and
//! pushes the bytes into a per-peer queue; each connection then gets a
//! [`ClientSocket`] that drains its own queue and reports the peer as the sender.
//! Sending needs no routing at all — `send_to` takes the address — so the write
//! side goes straight to the shared socket.
//!
//! The alternative, one bound socket per client, needs `SO_REUSEPORT` and does
//! not behave the same on every platform. A queue per peer is portable and keeps
//! the kernel's routing as the only authority on which packet belongs where.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use tokio::io::ReadBuf;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use tsproto::connection::Socket;

use crate::diagnostics::Sent;

/// The largest UDP payload a connection can receive.
///
/// `tsproto` sizes its own buffer the same way; a datagram longer than this is
/// not a TeamSpeak packet and is dropped by the dispatcher.
const MAX_PACKET: usize = 4096;

/// One connection's end of the shared socket.
pub struct ClientSocket {
    /// The server's socket, used for every send.
    udp: Arc<UdpSocket>,
    /// The peer this connection belongs to, reported as the sender of everything
    /// that arrives on `incoming`.
    peer: SocketAddr,
    /// Packets the dispatcher routed to this peer.
    incoming: Mutex<mpsc::UnboundedReceiver<Vec<u8>>>,
    /// The address the socket is bound to, for `Connection`'s span.
    local: SocketAddr,
    /// When the last packet left for this peer, and how many have.
    ///
    /// Every send goes through this one place, so it is the only honest place
    /// to learn whether the server actually managed to write.
    sent: Arc<Mutex<Sent>>,
}

impl ClientSocket {
    /// Wraps the shared socket for one peer.
    pub fn new(
        udp: Arc<UdpSocket>,
        peer: SocketAddr,
        incoming: mpsc::UnboundedReceiver<Vec<u8>>,
        local: SocketAddr,
    ) -> Self {
        Self::with_sent(
            udp,
            peer,
            incoming,
            local,
            Arc::new(Mutex::new(Sent::default())),
        )
    }

    /// Wraps the shared socket for one peer, with a shared view of its sends.
    pub fn with_sent(
        udp: Arc<UdpSocket>,
        peer: SocketAddr,
        incoming: mpsc::UnboundedReceiver<Vec<u8>>,
        local: SocketAddr,
        sent: Arc<Mutex<Sent>>,
    ) -> Self {
        Self {
            udp,
            peer,
            incoming: Mutex::new(incoming),
            local,
            sent,
        }
    }
}

impl Socket for ClientSocket {
    fn poll_recv_from(&self, cx: &mut Context, buf: &mut ReadBuf) -> Poll<io::Result<SocketAddr>> {
        // The mutex is only ever held for the length of a `poll_recv`, and no
        // other task touches this receiver, so a poisoned lock cannot happen
        // here; `into_inner` keeps the signature total anyway.
        let mut incoming = match self.incoming.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match incoming.poll_recv(cx) {
            Poll::Ready(Some(data)) => {
                // A datagram larger than the buffer would be truncated; drop it
                // rather than hand the codec a half packet it would misparse.
                if data.len() > buf.remaining() {
                    log::warn!("dropping a {} byte packet: buffer is full", data.len());
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                buf.put_slice(&data);
                Poll::Ready(Ok(self.peer))
            }
            // The dispatcher is gone: the server is shutting down.
            Poll::Ready(None) => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the server stopped dispatching packets",
            ))),
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_send_to(
        &self,
        cx: &mut Context,
        buf: &[u8],
        target: SocketAddr,
    ) -> Poll<io::Result<usize>> {
        let result = self.udp.poll_send_to(cx, buf, target);
        // Only a settled answer says anything, so the counter is not touched
        // for a pending write: this runs on every poll of every connection.
        match &result {
            Poll::Ready(Ok(_)) => {
                let mut sent = self.sent.lock().unwrap_or_else(|error| error.into_inner());
                sent.last = Some(std::time::Instant::now());
                sent.count += 1;
            }
            Poll::Ready(Err(_)) => {
                let mut sent = self.sent.lock().unwrap_or_else(|error| error.into_inner());
                sent.failures += 1;
            }
            Poll::Pending => {}
        }
        result
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }
}

/// A peer's live session, and the signal that it has ended.
///
/// The signal matters: a session can end without its queue being closed, because
/// the receiver lives inside the session future and a refusal returns from that
/// future while the dispatcher still holds the sender. Without the signal the
/// peer's retries would be routed into a queue nobody reads, which looks exactly
/// like a server that stopped answering.
struct Route {
    packets: mpsc::UnboundedSender<Vec<u8>>,
    finished: tokio::sync::watch::Receiver<bool>,
}

/// Something the dispatcher can be asked to stop for.
///
/// The handover needs the dispatcher to stop reading the socket, so this is a
/// trait rather than a flag: a handover's stop is a signal, and an ordinary
/// server's is the absence of one.
pub trait Stop: Send + Sync {
    /// Whether the dispatcher should stop reading.
    fn stopped(&self) -> bool;
}

/// A dispatcher that never stops.
pub struct Never;

impl Stop for Never {
    fn stopped(&self) -> bool {
        false
    }
}

/// A dispatcher that stops when a flag is set.
pub struct FlagStop(pub Arc<std::sync::atomic::AtomicBool>);

impl Stop for FlagStop {
    fn stopped(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl Route {
    /// Whether the session that reads this queue has ended.
    fn ended(&self) -> bool {
        *self.finished.borrow()
    }
}

/// Routes datagrams from the shared socket to the connection that owns the peer.
///
/// A peer that has not been seen before is handed to `spawn`, which is expected
/// to start a session and return the queue that session reads from. The first
/// packet is delivered through that queue like any other, so a session sees
/// `Init0` and nothing is lost between "unknown peer" and "session running".
///
/// `spawn` also gets a sender to report that its session ended. A refusal (a
/// nickname already in use, a wrong password) ends the session while the client
/// immediately retries from the same UDP port; the next packet has to start a
/// fresh session, not vanish into the finished one's queue.
pub async fn dispatch<F>(udp: Arc<UdpSocket>, spawn: F) -> io::Result<()>
where
    F: FnMut(SocketAddr, mpsc::UnboundedReceiver<Vec<u8>>, tokio::sync::watch::Sender<bool>),
{
    dispatch_until(udp, spawn, &Never, &Resumed::default()).await
}

/// The peers whose sessions were handed over from another process.
///
/// A client that was connected when the handover happened does not send an
/// init packet again: it believes it is still connected and keeps sending
/// ordinary commands. The dispatcher would drop them, because only an init
/// packet opens a session. So the dispatcher has to know these peers and give
/// them a session again.
#[derive(Clone, Debug, Default)]
pub struct Resumed {
    peers: Arc<Mutex<HashSet<SocketAddr>>>,
}

impl Resumed {
    pub fn new(peers: impl IntoIterator<Item = SocketAddr>) -> Resumed {
        Resumed {
            peers: Arc::new(Mutex::new(peers.into_iter().collect())),
        }
    }

    /// Whether this peer has a session that was handed over.
    pub fn contains(&self, peer: &SocketAddr) -> bool {
        self.peers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(peer)
    }

    /// Claims a handed-over session, so it is created once and only once.
    ///
    /// A handed-over peer sends ordinary commands, and a session that ended
    /// must not be created again for the next one: it is not a reconnect, the
    /// client believes it is still connected, and a session per packet would
    /// spawn forever. The peer is removed from the set when it is claimed.
    pub fn take(&self, peer: &SocketAddr) -> bool {
        self.peers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(peer)
    }

    /// Takes every peer, for the sessions the dispatcher starts up front.
    pub fn take_all(&self) -> Vec<SocketAddr> {
        self.peers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .drain()
            .collect()
    }
}

/// Runs the dispatcher until `stop` is set.
///
/// The dispatcher has to stop reading the socket before another process can
/// take it over: a descriptor passed over `SCM_RIGHTS` is shared, not moved,
/// so whichever process reads first gets the datagram. Once the old process
/// stops reading, the datagrams that arrive in the meantime wait in the
/// kernel's receive buffer and the new process reads them when it takes over.
pub async fn dispatch_until<F>(
    udp: Arc<UdpSocket>,
    mut spawn: F,
    stop: &(dyn Stop + Send + Sync),
    resumed: &Resumed,
) -> io::Result<()>
where
    F: FnMut(SocketAddr, mpsc::UnboundedReceiver<Vec<u8>>, tokio::sync::watch::Sender<bool>),
{
    let mut routes: HashMap<SocketAddr, Route> = HashMap::new();
    let mut buf = vec![0u8; MAX_PACKET];

    // A session that was handed over is running already: its client is
    // connected and may be idle. Creating it on its first packet would leave
    // it without a session until the client speaks, and the next handover
    // would have nothing to carry.
    for peer in resumed.take_all() {
        let (tx, rx) = mpsc::unbounded_channel();
        let (finished_tx, finished_rx) = tokio::sync::watch::channel(false);
        routes.insert(
            peer,
            Route {
                packets: tx,
                finished: finished_rx,
            },
        );
        spawn(peer, rx, finished_tx);
    }

    loop {
        if stop.stopped() {
            log::info!("the dispatcher stopped reading the socket");
            return Ok(());
        }
        let (len, peer) = match udp.recv_from(&mut buf).await {
            Ok(r) => r,
            Err(e) => {
                // A connected UDP socket reports an ICMP error for the *previous*
                // send on the next receive. That is one peer's problem, not the
                // server's, so the loop keeps going.
                log::warn!("receiving a datagram failed: {e}");
                continue;
            }
        };

        let packet = buf[..len].to_vec();
        let mut packet = Some(packet);
        if let Some(route) = routes.get(&peer) {
            let data = packet.take().expect("just set");
            // A finished session must not swallow the retry. A client that
            // reconnects from the same port sends `Init0` again, and that packet
            // is the one in hand — so it starts a new session instead of being
            // queued for a task that has returned.
            if !route.ended() {
                match route.packets.send(data) {
                    Ok(()) => continue,
                    Err(returned) => packet = Some(returned.0),
                }
            } else {
                packet = Some(data);
            }
            routes.remove(&peer);
        }

        // Only an init packet can open a session. A peer whose session ended
        // while it still believes it is connected keeps sending commands and
        // pings; those cannot be decrypted (the keys went with the session) and
        // would start a session that immediately fails with a wrong MAC for
        // every datagram — a stale client could flood the log that way. Dropping
        // them is correct: the client learns the session is gone from the server
        // re-answering its next `Init0`.
        let Some(data) = packet else {
            continue;
        };
        // Claimed: a handed-over session that has since ended must not be
        // created again from the client's next command.
        let handed = resumed.take(&peer);
        // A peer whose session was handed over is the exception: it is still
        // connected and sends ordinary commands, and the new process has the
        // keys for them.
        let handed_over = handed;
        if !handed_over && !data.starts_with(b"TS3INIT1") {
            continue;
        }

        let (tx, rx) = mpsc::unbounded_channel();
        let (finished_tx, finished_rx) = tokio::sync::watch::channel(false);
        // A send on this queue cannot fail before the receiver is moved into the
        // session: it exists right here.
        let _ = tx.send(data);
        routes.insert(
            peer,
            Route {
                packets: tx,
                finished: finished_rx,
            },
        );
        spawn(peer, rx, finished_tx);
    }
}

/// Runs the dispatcher for a server that took over sessions from another
/// process.
///
/// The peers whose sessions were handed over are known up front, so the
/// dispatcher gives them their session back when their first packet arrives —
/// which is an ordinary command, not an init packet.
pub async fn dispatch_resumed<F>(udp: Arc<UdpSocket>, spawn: F, resumed: Resumed) -> io::Result<()>
where
    F: FnMut(SocketAddr, mpsc::UnboundedReceiver<Vec<u8>>, tokio::sync::watch::Sender<bool>),
{
    dispatch_until(udp, spawn, &Never, &resumed).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;

    /// A peer whose session has ended gets a fresh session on its next packet.
    ///
    /// This is the retry-after-refusal path: the session returns (a taken
    /// nickname, a wrong password), the client immediately sends `Init0` again
    /// from the same port, and the dispatcher must not hand it to the finished
    /// session's queue. Before this, the retry was routed into a queue nobody
    /// read and the client failed with a MAC error, which looks like a broken key.
    #[tokio::test]
    async fn a_finished_session_does_not_swallow_the_next_packet() {
        let server = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
        let addr = server.local_addr().expect("addr");
        let client = UdpSocket::bind("127.0.0.1:0").await.expect("client");
        let client_addr = client.local_addr().expect("client addr");

        let spawns = Arc::new(Mutex::new(Vec::<(
            SocketAddr,
            tokio::sync::watch::Sender<bool>,
        )>::new()));
        let recorded = spawns.clone();
        let dispatch = tokio::spawn(async move {
            dispatch(server, move |peer, _incoming, finished| {
                recorded.lock().expect("lock").push((peer, finished));
            })
            .await
        });

        client.send_to(b"TS3INIT1\x00", addr).await.expect("send");
        wait_for(|| spawns.lock().expect("lock").len() == 1).await;
        assert_eq!(
            spawns.lock().expect("lock")[0].0,
            client_addr,
            "the session was started for the wrong peer"
        );

        // The session ends, as a refusal does.
        spawns.lock().expect("lock")[0]
            .1
            .send(true)
            .expect("the session is still listening");
        // Give the dispatcher a moment to observe the change before the retry.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        client.send_to(b"TS3INIT1\x01", addr).await.expect("send");
        wait_for(|| spawns.lock().expect("lock").len() == 2).await;
        assert_eq!(
            spawns.lock().expect("lock")[1].0,
            client_addr,
            "the retry started a session for the wrong peer"
        );

        dispatch.abort();
    }

    /// A stale peer's command does not start a session.
    ///
    /// After a client reconnects from a new port it may keep sending commands
    /// and pings on the old one. Their keys are gone with the old session, so
    /// starting a session for them only produces a wrong-MAC error per datagram;
    /// a broken client could flood the log. Only a fresh `Init0` may start one.
    #[tokio::test]
    async fn a_non_init_packet_does_not_start_a_session() {
        let server = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
        let addr = server.local_addr().expect("addr");
        let client = UdpSocket::bind("127.0.0.1:0").await.expect("client");

        let spawns = Arc::new(Mutex::new(Vec::<SocketAddr>::new()));
        let recorded = spawns.clone();
        let dispatch = tokio::spawn(async move {
            dispatch(server, move |peer, _incoming, _finished| {
                recorded.lock().expect("lock").push(peer);
            })
            .await
        });

        client
            .send_to(b"a stale command", addr)
            .await
            .expect("send");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            spawns.lock().expect("lock").is_empty(),
            "a non-init packet started a session"
        );

        client.send_to(b"TS3INIT1\x00", addr).await.expect("send");
        wait_for(|| spawns.lock().expect("lock").len() == 1).await;

        dispatch.abort();
    }

    /// Waits for `done`, with a bound so a broken dispatcher fails instead of
    /// hanging the suite.
    async fn wait_for(done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !done() {
            assert!(
                std::time::Instant::now() < deadline,
                "the dispatcher never started the expected session"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// Packets reach the peer they were sent from, and only that peer.
    ///
    /// This is the one property the whole server depends on: a packet delivered
    /// to the wrong connection fails its MAC and looks like a broken key.
    #[tokio::test]
    async fn each_peer_sees_only_its_own_packets() {
        let server = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind"));
        let addr = server.local_addr().expect("addr");

        let (tx_a, rx_a) = mpsc::unbounded_channel();
        let (tx_b, rx_b) = mpsc::unbounded_channel();
        let a = ClientSocket::new(server.clone(), "127.0.0.1:1".parse().unwrap(), rx_a, addr);
        let b = ClientSocket::new(server.clone(), "127.0.0.1:2".parse().unwrap(), rx_b, addr);

        tx_a.send(vec![1, 2, 3]).expect("queue is open");
        tx_b.send(vec![9]).expect("queue is open");

        let mut buf = [0u8; 16];
        let mut read_buf = ReadBuf::new(&mut buf);
        let peer = poll_fn(|cx| a.poll_recv_from(cx, &mut read_buf))
            .await
            .expect("a receives");
        assert_eq!(peer, "127.0.0.1:1".parse().unwrap());
        assert_eq!(read_buf.filled(), &[1, 2, 3]);

        let mut buf = [0u8; 16];
        let mut read_buf = ReadBuf::new(&mut buf);
        poll_fn(|cx| b.poll_recv_from(cx, &mut read_buf))
            .await
            .expect("b receives");
        assert_eq!(read_buf.filled(), &[9]);
    }
}
