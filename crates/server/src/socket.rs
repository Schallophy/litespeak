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

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use tokio::io::ReadBuf;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use tsproto::connection::Socket;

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
}

impl ClientSocket {
    /// Wraps the shared socket for one peer.
    pub fn new(
        udp: Arc<UdpSocket>,
        peer: SocketAddr,
        incoming: mpsc::UnboundedReceiver<Vec<u8>>,
        local: SocketAddr,
    ) -> Self {
        Self {
            udp,
            peer,
            incoming: Mutex::new(incoming),
            local,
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
        self.udp.poll_send_to(cx, buf, target)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }
}

/// Routes datagrams from the shared socket to the connection that owns the peer.
///
/// A peer that has not been seen before is handed to `spawn`, which is expected
/// to start a session and return the queue that session reads from. The first
/// packet is delivered through that queue like any other, so a session sees
/// `Init0` and nothing is lost between "unknown peer" and "session running".
pub async fn dispatch<F>(udp: Arc<UdpSocket>, mut spawn: F) -> io::Result<()>
where
    F: FnMut(SocketAddr, mpsc::UnboundedReceiver<Vec<u8>>),
{
    let mut routes: HashMap<SocketAddr, mpsc::UnboundedSender<Vec<u8>>> = HashMap::new();
    let mut buf = vec![0u8; MAX_PACKET];

    loop {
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
        if let Some(tx) = routes.get(&peer) {
            let data = packet.take().expect("just set");
            match tx.send(data) {
                Ok(()) => continue,
                // The session for this peer has ended. A client that reconnects
                // from the same port sends `Init0` again, and that packet is the
                // one in hand — so it starts the new session instead of being
                // dropped, which would cost a retransmit.
                Err(returned) => {
                    routes.remove(&peer);
                    packet = Some(returned.0);
                }
            }
        }

        let (tx, rx) = mpsc::unbounded_channel();
        // A send on this queue cannot fail before the receiver is moved into the
        // session: it exists right here.
        let _ = tx.send(packet.expect("only taken when a route existed"));
        routes.insert(peer, tx);
        spawn(peer, rx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;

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
