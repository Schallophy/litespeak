//! The sessions a handover can pick up.
//!
//! A handover needs the state of every connected session, and the sessions
//! are the ones that hold it: their negotiated keys and their packet
//! numbering live in the connection, not in the world. So the sessions
//! publish their state into a shared table, and the handover reads the table.
//!
//! # Why a published state can be stale
//!
//! The packet numbering changes with every packet sent or received, so a
//! state published a second ago is already behind. A new process that started
//! from it would send packets with ids the client has already seen, and the
//! client would drop them as out of order — which looks exactly like a server
//! that stopped answering.
//!
//! So the handover does not just read the table. It *asks* the sessions to
//! publish and then stop, and waits until they have. A stopped session does
//! not send, so its numbering does not move, and the state that arrives is
//! the state at the moment of the handover.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

use crate::handover::SessionHandover;

/// The state of the connected sessions.
///
/// The key is the peer's address: it is what the dispatcher routes by, so it
/// is what the new process needs to put the session back in the right place.
#[derive(Clone)]
pub struct Sessions {
    entries: Arc<Mutex<HashMap<std::net::SocketAddr, SessionHandover>>>,
    /// Wakes the sessions when a handover starts.
    handover: Arc<Notify>,
    /// Whether a handover was asked for.
    requested: Arc<AtomicBool>,
    /// The number of sessions that have stopped for the handover.
    stopped: Arc<AtomicU64>,
    /// The number of sessions that were running when the handover started.
    expected: Arc<AtomicU64>,
}

impl Default for Sessions {
    fn default() -> Self {
        Sessions {
            entries: Arc::new(Mutex::new(HashMap::new())),
            handover: Arc::new(Notify::new()),
            requested: Arc::new(AtomicBool::new(false)),
            stopped: Arc::new(AtomicU64::new(0)),
            expected: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl Sessions {
    pub fn new() -> Sessions {
        Sessions::default()
    }

    /// Publishes a session's state, for the ordinary tick.
    pub fn publish(&self, handover: SessionHandover) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        entries.insert(handover.peer, handover);
    }

    /// Forgets a session that ended.
    pub fn forget(&self, peer: std::net::SocketAddr) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        entries.remove(&peer);
    }

    /// Every session that is currently connected.
    pub fn snapshot(&self) -> Vec<SessionHandover> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        entries.values().cloned().collect()
    }

    /// The current handover generation.
    pub fn generation(&self) -> u64 {
        self.expected.load(Ordering::Acquire)
    }

    /// Whether a handover was asked for.
    pub fn requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }

    /// Waits until a handover starts.
    pub async fn handover_started(&self) {
        loop {
            if self.requested() {
                return;
            }
            self.handover.notified().await;
        }
    }

    /// Publishes a session's final state and stops it for the handover.
    ///
    /// The session is parked here: it must not send anything more, or the
    /// numbering it just published would be stale by the time the new process
    /// reads it.
    pub async fn park(&self, handover: SessionHandover) -> std::convert::Infallible {
        {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            entries.insert(handover.peer, handover);
        }
        self.stopped.fetch_add(1, Ordering::AcqRel);
        // The process is about to be replaced; this session has no more work.
        std::future::pending::<std::convert::Infallible>().await
    }

    /// Asks the sessions to publish their final state and stop.
    ///
    /// Returns once every session that was running has stopped, so the state
    /// that is read afterwards is the state at the moment of the handover.
    pub async fn freeze(&self) {
        {
            let entries = self
                .entries
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            self.expected.store(entries.len() as u64, Ordering::Release);
        }
        self.requested.store(true, Ordering::Release);
        self.handover.notify_waiters();
        while self.stopped.load(Ordering::Acquire) < self.expected.load(Ordering::Acquire) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
}
