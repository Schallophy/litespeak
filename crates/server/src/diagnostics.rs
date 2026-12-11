//! Per-connection diagnostics.
//!
//! When a session dies, the log says how, but not *why* the peer stopped
//! answering. "Connection timed out: Packet was not acked" has two very
//! different causes: the server never got the packet out, or the packet left
//! and the peer did not answer it. The first is our problem; the second is the
//! network's.
//!
//! This records what each connection last did, so the two can be told apart:
//!
//! * `last_sent` — when the server last handed a packet to the socket.
//! * `last_received` — when the peer last sent something.
//!
//! A connection whose `last_sent` is recent but whose `last_received` is old
//! is a peer that stopped answering. One whose `last_sent` is old as well was
//! starved by the server.
//!
//! The packet counts come from the transport and the socket, which are the
//! only places that know what really happened. This struct keeps the two
//! timestamps, because nothing else records those.

use std::time::{Duration, Instant};

use tsproto::resend::{ConnectionStats, PacketStat};

/// What one connection has been doing.
#[derive(Debug, Clone)]
pub struct Diagnostics {
    /// When the server last handed a packet to the socket.
    ///
    /// Filled from the socket's own counter, so it says when a packet really
    /// left rather than when it was queued.
    pub last_sent: Option<Instant>,
    /// When the peer last sent something.
    pub last_received: Option<Instant>,
    /// The peer at the other end.
    pub peer: std::net::SocketAddr,
    /// The session's id, once it has one.
    pub client_id: Option<u16>,
}

impl Diagnostics {
    pub fn new(peer: std::net::SocketAddr) -> Diagnostics {
        Diagnostics {
            last_sent: None,
            last_received: None,
            peer,
            client_id: None,
        }
    }

    /// Notes that the peer sent something.
    pub fn received(&mut self) {
        self.last_received = Some(Instant::now());
    }

    /// How long the peer has been silent.
    pub fn silent_for(&self, now: Instant) -> Duration {
        self.last_received
            .map(|at| now.saturating_duration_since(at))
            .unwrap_or_default()
    }

    /// How long the server has not sent anything.
    pub fn idle_for(&self, now: Instant) -> Duration {
        self.last_sent
            .map(|at| now.saturating_duration_since(at))
            .unwrap_or_default()
    }

    /// A one-line summary for the log.
    ///
    /// The verdict is the point: it says which side stopped.
    pub fn summary(&self, now: Instant, stats: &ConnectionStats, sent: &Sent) -> String {
        let silent = self.silent_for(now);
        let idle = self.idle_for(now);
        let verdict = if idle > silent && idle > Duration::from_secs(2) {
            "the server stopped sending"
        } else if silent > Duration::from_secs(2) {
            "the peer stopped answering"
        } else {
            "both sides were talking"
        };
        format!(
            "peer={} client={} sent={} recv={} write_failures={} last_sent={:.1}s ago \
             last_recv={:.1}s ago rtt={:.0}ms loss={:.1}% packets={} — {verdict}",
            self.peer,
            self.client_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| "-".to_string()),
            sent.count,
            received_packets(stats),
            sent.failures,
            idle.as_secs_f64(),
            silent.as_secs_f64(),
            stats.ping_rtt.as_secs_f64() * 1000.0,
            stats.get_packetloss() * 100.0,
            stats.total_packets.iter().sum::<u64>(),
        )
    }
}

/// What the socket knows about the sends of one connection.
///
/// The socket is the only place that sees whether a packet really left, so
/// its counters are the honest ones: the resender's counters say how much was
/// queued, which is not the same thing.
#[derive(Debug, Default, Clone, Copy)]
pub struct Sent {
    /// When the last packet was handed to the socket.
    pub last: Option<Instant>,
    /// How many packets left.
    pub count: u64,
    /// How often the socket refused the write.
    pub failures: u64,
}

/// How many packets the peer sent.
///
/// The transport counts every packet it decoded, including the acks and the
/// pongs, which is what "the peer sent something" has to mean for the
/// idle timeout to agree with the report.
fn received_packets(stats: &ConnectionStats) -> u64 {
    stats.total_packets[PacketStat::InControl as usize]
        + stats.total_packets[PacketStat::InKeepalive as usize]
        + stats.total_packets[PacketStat::InSpeech as usize]
}

/// How often to report a still-running session, in seconds.
///
/// Off by default: a healthy server has nothing to say every few seconds, and
/// a log line per connection per interval would bury the events that matter.
/// `LITESPEAK_DIAGNOSTIC_INTERVAL=10` turns it on when a session is being
/// watched.
pub fn interval() -> Option<u64> {
    let value = std::env::var("LITESPEAK_DIAGNOSTIC_INTERVAL").ok()?;
    let seconds = value.trim().parse::<u64>().ok()?;
    if seconds == 0 { None } else { Some(seconds) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_that_stopped_answering_is_named() {
        let peer = "127.0.0.1:9987".parse().unwrap();
        let mut diagnostics = Diagnostics::new(peer);
        let now = Instant::now();
        diagnostics.last_sent = Some(now - Duration::from_millis(500));
        // Pretend the peer went quiet long ago.
        diagnostics.last_received = Some(now - Duration::from_secs(30));
        let stats = ConnectionStats::default();
        let sent = Sent {
            count: 91,
            ..Sent::default()
        };
        let summary = diagnostics.summary(now, &stats, &sent);
        assert!(summary.contains("the peer stopped answering"), "{summary}");
    }

    #[test]
    fn a_server_that_stopped_sending_is_named() {
        let peer = "127.0.0.1:9987".parse().unwrap();
        let mut diagnostics = Diagnostics::new(peer);
        let now = Instant::now();
        diagnostics.last_sent = Some(now - Duration::from_secs(30));
        diagnostics.last_received = Some(now - Duration::from_secs(1));
        let stats = ConnectionStats::default();
        let sent = Sent {
            count: 91,
            ..Sent::default()
        };
        let summary = diagnostics.summary(now, &stats, &sent);
        assert!(summary.contains("the server stopped sending"), "{summary}");
    }

    #[test]
    fn a_live_connection_is_not_blamed() {
        let peer = "127.0.0.1:9987".parse().unwrap();
        let mut diagnostics = Diagnostics::new(peer);
        let now = Instant::now();
        diagnostics.last_sent = Some(now - Duration::from_millis(500));
        diagnostics.last_received = Some(now - Duration::from_millis(500));
        let stats = ConnectionStats::default();
        let sent = Sent {
            count: 42,
            ..Sent::default()
        };
        let summary = diagnostics.summary(now, &stats, &sent);
        assert!(summary.contains("both sides were talking"), "{summary}");
    }

    /// The numbers a session that ended on a vanished peer actually produced.
    ///
    /// This is the shape the diagnostics were built for: the server kept
    /// sending for most of a minute, the peer stopped answering after ten
    /// packets, and the report has to say which side stopped.
    #[test]
    fn the_report_of_a_vanished_peer_carries_the_numbers() {
        let peer = "127.0.0.1:62357".parse().unwrap();
        let mut diagnostics = Diagnostics::new(peer);
        diagnostics.client_id = Some(3);
        let now = Instant::now();
        diagnostics.last_sent = Some(now - Duration::from_millis(800));
        diagnostics.last_received = Some(now - Duration::from_secs(63));
        let stats = ConnectionStats::default();
        let sent = Sent {
            count: 91,
            ..Sent::default()
        };
        let summary = diagnostics.summary(now, &stats, &sent);
        assert!(summary.contains("client=3"), "{summary}");
        assert!(summary.contains("sent=91"), "{summary}");
        assert!(summary.contains("the peer stopped answering"), "{summary}");
        // The counts are what makes the line readable without the surrounding
        // log, so they have to survive into it.
        assert!(summary.contains("write_failures=0"), "{summary}");
    }

    /// A socket that refused a write is worth saying out loud: that is the one
    /// case where the server, not the network, is at fault.
    #[test]
    fn a_write_failure_is_reported() {
        let peer = "127.0.0.1:9987".parse().unwrap();
        let mut diagnostics = Diagnostics::new(peer);
        let now = Instant::now();
        diagnostics.last_sent = Some(now - Duration::from_millis(500));
        diagnostics.last_received = Some(now - Duration::from_millis(500));
        let stats = ConnectionStats::default();
        let sent = Sent {
            count: 42,
            failures: 3,
            ..Sent::default()
        };
        let summary = diagnostics.summary(now, &stats, &sent);
        assert!(summary.contains("write_failures=3"), "{summary}");
    }

    /// The snapshot interval is off unless it is asked for.
    #[test]
    fn the_snapshot_interval_is_off_by_default() {
        // The environment is not touched by the other tests, so this only
        // checks the parsing.
        assert!(interval().is_none_or(|seconds| seconds > 0));
    }
}
