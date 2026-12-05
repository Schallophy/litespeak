//! The server log a shell reads with `logview`.
//!
//! `env_logger` writes to the operator's terminal, which a connected client
//! cannot read. TeamSpeak's `logview` is a window on the server's own log file,
//! and the `virtualserver_log_*` settings decide which categories are recorded.
//! This module is that file's in-memory tail: a bounded ring of recent lines,
//! written by the handlers that change something, and read back by `logview`.
//!
//! # Why a ring
//!
//! A long-running server logs forever; a `logview` reply is one packet. Keeping
//! the last [`CAPACITY`] lines gives a client something useful to page through
//! without the memory growing with uptime, and without the server needing a
//! rotation policy for a file it would otherwise have to manage.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// How many lines are kept. `logview` asks for a window, so the buffer only has
/// to be larger than one page.
pub const CAPACITY: usize = 1024;

/// Which categories a server records.
///
/// These mirror the `virtualserver_log_*` settings. `server` is the catch-all the
/// protocol treats as "everything", so a server with only that one set still
/// records channel and client changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Server,
    Client,
    Query,
    Channel,
    Permissions,
    FileTransfer,
}

/// One recorded line.
#[derive(Debug, Clone)]
pub struct Line {
    /// The category, so `logview` can label the line the way the protocol does.
    pub category: Category,
    /// Unix seconds.
    pub timestamp: i64,
    pub text: String,
}

/// The shared log.
#[derive(Debug)]
pub struct Log {
    lines: Mutex<VecDeque<Line>>,
    /// Which categories are recorded, read from the live server settings.
    enabled: Mutex<Enabled>,
}

/// The six switches, copied from `ServerSettings` so this module does not depend
/// on the settings struct and the binary can update it without a rebuild.
#[derive(Debug, Clone, Copy, Default)]
pub struct Enabled {
    pub server: bool,
    pub client: bool,
    pub query: bool,
    pub channel: bool,
    pub permissions: bool,
    pub filetransfer: bool,
}

impl Enabled {
    /// Whether `category` is recorded. A channel, client or permission change is
    /// also a server change, so `server` covers them — that is what a server
    /// with only `log_server` set expects to see.
    pub fn allows(self, category: Category) -> bool {
        match category {
            Category::Server => self.server,
            Category::Client => self.client || self.server,
            Category::Query => self.query || self.server,
            Category::Channel => self.channel || self.server,
            Category::Permissions => self.permissions || self.server,
            Category::FileTransfer => self.filetransfer || self.server,
        }
    }
}

impl Log {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            lines: Mutex::new(VecDeque::with_capacity(CAPACITY)),
            enabled: Mutex::new(Enabled::default()),
        })
    }

    /// Replaces the recorded categories, called when `serveredit` changes them.
    pub fn set_enabled(&self, enabled: Enabled) {
        if let Ok(mut slot) = self.enabled.lock() {
            *slot = enabled;
        }
    }

    /// Records one line, if its category is on.
    ///
    /// The oldest line is dropped when the ring is full, so a busy server keeps
    /// the most recent history rather than the first.
    pub fn record(&self, category: Category, text: impl Into<String>) {
        let enabled = self.enabled.lock().map(|slot| *slot).unwrap_or_default();
        if !enabled.allows(category) {
            return;
        }
        let line = Line {
            category,
            timestamp: time::OffsetDateTime::now_utc().unix_timestamp(),
            text: text.into(),
        };
        if let Ok(mut lines) = self.lines.lock() {
            if lines.len() == CAPACITY {
                lines.pop_front();
            }
            lines.push_back(line);
        }
    }

    /// The recorded lines, oldest first.
    pub fn lines(&self) -> Vec<Line> {
        self.lines
            .lock()
            .map(|lines| lines.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// A window of lines for `logview`: `[start, start + count)`, clamped.
    ///
    /// A `count` of `0` means "from `start` to the end", which is how a client
    /// asks for everything newer than what it already has.
    pub fn window(&self, start: usize, count: usize) -> Vec<Line> {
        let lines = self.lines();
        let start = start.min(lines.len());
        let end = if count == 0 {
            lines.len()
        } else {
            start.saturating_add(count).min(lines.len())
        };
        lines[start..end].to_vec()
    }

    /// How many lines are recorded.
    pub fn len(&self) -> usize {
        self.lines.lock().map(|lines| lines.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for Log {
    fn default() -> Self {
        Self {
            lines: Mutex::new(VecDeque::with_capacity(CAPACITY)),
            enabled: Mutex::new(Enabled::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Enabled {
        Enabled {
            server: true,
            client: true,
            query: true,
            channel: true,
            permissions: true,
            filetransfer: true,
        }
    }

    #[test]
    fn a_disabled_category_is_not_recorded() {
        let log = Log::new();
        log.set_enabled(Enabled::default());
        log.record(Category::Channel, "should not appear");
        assert!(log.is_empty(), "a disabled category was recorded");

        log.set_enabled(Enabled {
            channel: true,
            ..Enabled::default()
        });
        log.record(Category::Channel, "a channel changed");
        log.record(Category::Client, "a client joined");
        let lines = log.lines();
        assert_eq!(lines.len(), 1, "only the enabled category is recorded");
        assert_eq!(lines[0].text, "a channel changed");
    }

    #[test]
    fn the_server_switch_covers_the_specific_categories() {
        let enabled = Enabled {
            server: true,
            ..Enabled::default()
        };
        assert!(enabled.allows(Category::Channel));
        assert!(enabled.allows(Category::Permissions));
        assert!(enabled.allows(Category::FileTransfer));
        assert!(!Enabled::default().allows(Category::Server));
    }

    #[test]
    fn the_ring_drops_the_oldest_line() {
        let log = Log::new();
        log.set_enabled(all());
        for i in 0..CAPACITY + 5 {
            log.record(Category::Server, format!("line {i}"));
        }
        assert_eq!(log.len(), CAPACITY);
        let lines = log.lines();
        assert_eq!(lines.first().expect("a line").text, "line 5");
        assert_eq!(
            lines.last().expect("a line").text,
            format!("line {}", CAPACITY + 4)
        );
    }

    #[test]
    fn a_window_is_clamped() {
        let log = Log::new();
        log.set_enabled(all());
        for i in 0..10 {
            log.record(Category::Server, format!("line {i}"));
        }
        assert_eq!(log.window(8, 5).len(), 2, "the end is clamped");
        assert_eq!(log.window(0, 3).len(), 3);
        assert_eq!(log.window(3, 0).len(), 7, "zero means to the end");
        assert!(
            log.window(99, 5).is_empty(),
            "a start past the end is empty"
        );
    }
}
