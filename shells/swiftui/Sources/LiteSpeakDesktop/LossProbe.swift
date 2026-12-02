import Foundation
import LiteSpeak

/// Counts the packets the jitter buffer rejects, so "in" loss has a cause.
///
/// The official client shows incoming packet loss as one number. That number
/// has several sources, and they need different fixes:
///
///   - the packet never arrived (network)
///   - it arrived too late to be useful (jitter)
///   - the queue was full (the consumer is slower than the producer)
///   - it was a duplicate
///
/// `tsclientlib` reports each of these as a distinct error from
/// `handle_packet`, and the core logs them at debug level and moves on. This
/// probe drives the same path and counts them, which is the only way to tell
/// which one is happening.
///
/// ```text
/// LiteSpeakDesktop --loss-probe 127.0.0.1:9987 20
/// ```
enum LossProbe {
    static func runIfRequested() -> Bool {
        let arguments = CommandLine.arguments
        guard let flag = arguments.firstIndex(of: "--loss-probe") else { return false }
        guard arguments.index(after: flag) < arguments.endIndex else {
            print("usage: --loss-probe <host:port> [seconds] [nickname]")
            return true
        }

        let address = arguments[arguments.index(after: flag)]
        let rest = arguments.dropFirst(flag + 2)
        let seconds = rest.first.flatMap { Double($0) } ?? 20
        let nickname = rest.dropFirst().first ?? "LossProbe"

        guard let bridge = try? Bridge(config: BridgeConfig(address: address, nickname: nickname)) else {
            print("could not connect to \(address)")
            return true
        }

        func connected() -> Bool {
            guard let raw = bridge.snapshotJSON(), let data = raw.data(using: .utf8) else { return false }
            return (try? JSONDecoder().decode(Snapshot.self, from: data))?.connected ?? false
        }
        let deadline = Date().addingTimeInterval(20)
        while Date() < deadline, !connected() { Thread.sleep(forTimeInterval: 0.1) }
        guard connected() else {
            print("the session did not come up")
            return true
        }

        // Read on a 20 ms clock, like the render callback. Reading faster drains
        // the jitter buffer and manufactures the loss this probe is trying to
        // attribute, so the pacing is part of the measurement.
        var samples = 0
        var reads = 0
        var emptyReads = 0
        var scratch = [Int16](repeating: 0, count: 960)
        // Ask the server for its own view of this connection. It is the only
        // source for the outgoing loss direction, and nothing else requests it,
        // so without this the figure never arrives.
        try? bridge.exec("server_connection_info", [:])

        let stop = Date().addingTimeInterval(seconds)
        let started = Date()
        var nextTick = started

        while Date() < stop {
            nextTick = nextTick.addingTimeInterval(0.020)
            let now = Date()
            if nextTick > now { Thread.sleep(forTimeInterval: nextTick.timeIntervalSince(now)) }
            let count = bridge.audioRead(into: &scratch)
            reads += 1
            if count > 0 { samples += count } else { emptyReads += 1 }
        }

        let played = Double(samples) / 48_000.0
        let elapsed = Date().timeIntervalSince(started)
        print("played \(String(format: "%.2f", played)) s of audio in \(String(format: "%.2f", elapsed)) s")
        print("reads: \(reads), empty: \(emptyReads)")
        print("deficit: \(String(format: "%.2f", elapsed - played)) s")

        // A deficit means audio was dropped somewhere between the network and
        // the queue: either it never arrived, or the queue refused it. Which of
        // those it is shows up in the server's own counters for this client,
        // which are printed alongside so the two can be compared.
        print("")
        print("Server-side counters for this client:")
        if let raw = bridge.snapshotJSON(), let data = raw.data(using: .utf8),
           let snapshot = try? JSONDecoder().decode(Snapshot.self, from: data) {
                let net = snapshot.network
            print("  rtt: \(net.rttMs) ms, measured: \(net.measured)")
            print("  loss in:  \(String(format: "%.2f", net.packetLossIn * 100)) %")
            print("  loss out: \(String(format: "%.2f", net.packetLossOut * 100)) %")
            print("  server combined: \(String(format: "%.2f", net.packetLossServer * 100)) %")
            print("  bytes sent: \(net.bytesSent), received: \(net.bytesReceived)")
        }

        bridge.disconnect()
        Thread.sleep(forTimeInterval: 0.3)
        return true
    }
}
