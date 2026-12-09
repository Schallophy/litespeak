//! One live server connection and its polled snapshot.

use litespeak_client::{Session, SessionConfig, Snapshot};

pub(crate) struct Connection {
    pub(crate) id: u64,
    pub(crate) address: String,
    pub(crate) session: Session,
    pub(crate) snapshot: Snapshot,
}

impl Connection {
    pub(crate) fn connect(id: u64, config: SessionConfig, address: String) -> Result<Self, String> {
        let session = Session::connect(config)?;
        Ok(Self {
            id,
            address,
            session,
            snapshot: Snapshot::default(),
        })
    }

    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = !self.session.drain_events().is_empty();
        let snapshot = self.session.snapshot();
        if snapshot.rev != self.snapshot.rev {
            self.snapshot = snapshot;
            changed = true;
        }
        changed
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.session.is_connected()
    }

    pub(crate) fn label(&self) -> String {
        if self.snapshot.server.name.is_empty() {
            self.address.clone()
        } else {
            format!("{} — {}", self.snapshot.server.name, self.address)
        }
    }

    pub(crate) fn disconnect(&self) {
        self.session.disconnect();
    }
}
