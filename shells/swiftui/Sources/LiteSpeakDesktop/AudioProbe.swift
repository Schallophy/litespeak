import Foundation
import LiteSpeak

/// Reports whether audio arrives from the server, without touching a device.
///
/// The GUI has an `AudioEngine` between the session and the speakers, and a
/// silent window can mean either that nothing arrived or that something between
/// the queue and the hardware dropped it. This reads the queue directly, so the
/// two are told apart: if it reports samples, the session and the network are
/// fine and the fault is in the engine.
///
/// ```
/// LiteSpeakDesktop --audio-probe 127.0.0.1:9987 15
/// ```
enum AudioProbe {
    static func runIfRequested() -> Bool {
        let arguments = CommandLine.arguments
        guard let flag = arguments.firstIndex(of: "--audio-probe") else { return false }
        guard arguments.index(after: flag) < arguments.endIndex else {
            print("usage: --audio-probe <host:port> [seconds] [nickname]")
            return true
        }

        let address = arguments[arguments.index(after: flag)]
        let rest = arguments.dropFirst(flag + 2)
        let seconds = rest.first.flatMap { Double($0) } ?? 15
        let nickname = rest.dropFirst().first ?? "SwiftProbe"

        guard let bridge = try? Bridge(config: BridgeConfig(address: address, nickname: nickname)) else {
            print("could not connect to \(address)")
            return true
        }

        // The handshake finishes on the session's own thread. The snapshot is a
        // JSON document, so it is decoded the same way the app decodes it.
        func connected() -> Bool {
            guard let raw = bridge.snapshotJSON(), let data = raw.data(using: .utf8) else {
                return false
            }
            return (try? JSONDecoder().decode(Snapshot.self, from: data))?.connected ?? false
        }

        let deadline = Date().addingTimeInterval(20)
        while Date() < deadline, !connected() {
            Thread.sleep(forTimeInterval: 0.1)
        }
        guard connected() else {
            print("the session did not come up")
            return true
        }

        print("listening for \(Int(seconds)) seconds…")
        var buffer = [Int16](repeating: 0, count: 960)  // 20 ms at 48 kHz
        let stop = Date().addingTimeInterval(seconds)
        var total = 0
        var blocks = 0
        var nonSilent = 0
        var loudest: Int16 = 0

        while Date() < stop {
            let read = bridge.audioRead(into: &buffer)
            blocks += 1
            if read > 0 {
                total += read
                let peak = buffer[0..<read].map { abs($0) }.max() ?? 0
                if peak > loudest { loudest = peak }
                if peak > 50 { nonSilent += 1 }
            }
            Thread.sleep(forTimeInterval: 0.02)
        }

        let audioSeconds = Double(total) / 48_000
        print(String(format: "samples received: %d (%.2f s of audio)", total, audioSeconds))
        print("non-silent blocks: \(nonSilent) of \(blocks)")
        print(String(format: "loudest sample:   %d (%.3f of full scale)", loudest, Double(loudest) / 32767))
        print("verdict: " + (nonSilent > 10 ? "audio arrived" : total > 0 ? "audio arrived but was silent" : "no audio arrived"))

        bridge.disconnect()
        Thread.sleep(forTimeInterval: 0.5)
        return true
    }
}
