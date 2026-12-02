import Foundation
import LiteSpeak

/// Records what arrives from the server, so it can be compared with the source.
///
/// "It sounds bad" has several causes that look the same from the listener's
/// chair: the encoder discarding detail, packets arriving late and being
/// dropped, or the source itself being what was heard. Writing the received
/// audio to a file turns the question into a measurement.
///
/// ```text
/// LiteSpeakDesktop --record-probe 127.0.0.1:9987 20 /tmp/received.wav
/// ```
///
/// The output is 48 kHz mono 16-bit, which is what the core hands out. That is
/// the same audio `AudioEngine` renders, minus the device.
enum RecordProbe {
    static func runIfRequested() -> Bool {
        let arguments = CommandLine.arguments
        guard let flag = arguments.firstIndex(of: "--record-probe") else { return false }
        guard arguments.index(after: flag) < arguments.endIndex else {
            print("usage: --record-probe <host:port> <seconds> <out.wav> [nickname]")
            return true
        }

        let address = arguments[arguments.index(after: flag)]
        let rest = arguments.dropFirst(flag + 2)
        let seconds = rest.first.flatMap { Double($0) } ?? 20
        let path = rest.dropFirst().first ?? "/tmp/received.wav"
        let nickname = rest.dropFirst(2).first ?? "RecordProbe"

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

        // Read on a 20 ms clock, the same cadence the render callback uses.
        //
        // Pacing matters more than it looks: reading in a tight loop drains the
        // jitter buffer faster than the network fills it, the buffer starves,
        // and `tsclientlib` conceals the "loss" with PLC — synthetic audio that
        // is broadband noise. A probe that does that measures its own bug. So
        // the loop waits for each tick before reading, exactly as the audio
        // device would.
        var samples: [Int16] = []
        var scratch = [Int16](repeating: 0, count: 960)
        var emptyReads = 0
        var shortReads = 0
        let stop = Date().addingTimeInterval(seconds)
        let started = Date()
        var nextTick = started

        while Date() < stop {
            nextTick = nextTick.addingTimeInterval(0.020)
            let now = Date()
            if nextTick > now {
                Thread.sleep(forTimeInterval: nextTick.timeIntervalSince(now))
            }
            let count = bridge.audioRead(into: &scratch)
            if count > 0 {
                samples.append(contentsOf: scratch[0..<count])
                if count < scratch.count { shortReads += 1 }
            } else {
                emptyReads += 1
            }
        }

        let played = Double(samples.count) / 48_000.0
        let elapsed = Date().timeIntervalSince(started)
        print("read \(samples.count) samples (\(String(format: "%.2f", played)) s) in \(String(format: "%.2f", elapsed)) s")
        print("empty reads: \(emptyReads), short reads: \(shortReads)")
        // A big gap between the audio read and the wall clock means the queue
        // was starved: the path dropped audio rather than the probe missing it.
        let deficit = elapsed - played
        print("clock deficit: \(String(format: "%.2f", deficit)) s")
        let peak = samples.map { abs($0) }.max() ?? 0
        print("peak: \(peak) (\(String(format: "%.3f", Double(peak) / 32767)) of full scale)")
        let silent = samples.filter { abs($0) < 16 }.count
        print("near-silent samples: \(silent) of \(samples.count)")

        write(samples, to: path)
        print("wrote \(path)")

        bridge.disconnect()
        Thread.sleep(forTimeInterval: 0.3)
        return true
    }

    /// Writes 48 kHz mono 16-bit PCM as a WAV, so any tool can read it back.
    private static func write(_ samples: [Int16], to path: String) {
        var data = Data()
        let dataBytes = UInt32(samples.count * 2)
        let sampleRate: UInt32 = 48_000
        let channels: UInt16 = 1
        let bits: UInt16 = 16
        let byteRate = sampleRate * UInt32(channels) * UInt32(bits / 8)
        let blockAlign = channels * (bits / 8)

        data.append("RIFF".data(using: .ascii)!)
        append(&data, UInt32(36) + dataBytes)
        data.append("WAVE".data(using: .ascii)!)
        data.append("fmt ".data(using: .ascii)!)
        append(&data, UInt32(16))
        append(&data, UInt16(1)) // PCM
        append(&data, channels)
        append(&data, sampleRate)
        append(&data, byteRate)
        append(&data, blockAlign)
        append(&data, bits)
        data.append("data".data(using: .ascii)!)
        append(&data, dataBytes)
        for sample in samples {
            append(&data, UInt16(bitPattern: sample))
        }
        try? data.write(to: URL(fileURLWithPath: path))
    }

    private static func append<T: FixedWidthInteger>(_ data: inout Data, _ value: T) {
        withUnsafeBytes(of: value.littleEndian) { data.append(contentsOf: $0) }
    }
}
