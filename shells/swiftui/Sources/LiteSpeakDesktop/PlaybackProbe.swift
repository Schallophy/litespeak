import Foundation
import LiteSpeak

/// Measures the whole playback path, from the network to the device.
///
/// `--audio-check` proves the render callback runs, but it puts its tone
/// straight into the playback buffer and so skips the core. The path a real
/// call takes is `bridge.audioRead` → the buffer → the device, and the question
/// this answers is whether samples make it through *that*.
///
/// ```
/// LiteSpeakDesktop --playback-probe 127.0.0.1:9987 15
/// ```
enum PlaybackProbe {
    static func runIfRequested() -> Bool {
        let arguments = CommandLine.arguments
        guard let flag = arguments.firstIndex(of: "--playback-probe") else { return false }
        guard arguments.index(after: flag) < arguments.endIndex else {
            print("usage: --playback-probe <host:port> [seconds] [nickname]")
            return true
        }

        let address = arguments[arguments.index(after: flag)]
        let rest = arguments.dropFirst(flag + 2)
        let seconds = rest.first.flatMap { Double($0) } ?? 15
        let nickname = rest.dropFirst().first ?? "PlaybackProbe"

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

        let engine = AudioEngine()

        // The app applies the server's mute flag on every snapshot, and the
        // server remembers it across connections. A probe that skipped this
        // would measure a path the app never runs.
        func ownOutputMuted() -> Bool? {
            guard let raw = bridge.snapshotJSON(), let data = raw.data(using: .utf8),
                  let snapshot = try? JSONDecoder().decode(Snapshot.self, from: data)
            else { return nil }
            return snapshot.outputMuted
        }
        let mutedAtStart = ownOutputMuted()

        // The tap goes on before `start`, exactly as `AudioEngine.start` does
        // it: a tap added to a running engine reconfigures the graph and the
        // render callback stops. Measuring without the tap would miss the case
        // this probe exists to catch — a Bluetooth headset switching to the
        // hands-free profile the moment the microphone opens.
        do {
            try engine.installCaptureTap()
        } catch {
            print("capture tap: \(error)")
        }

        engine.start(bridge: bridge)
        if let muted = mutedAtStart {
            engine.isOutputMuted = muted
            print("server mute flag: \(muted)")
        }
        if let error = engine.lastError {
            print("the engine did not start: \(error)")
            return true
        }
        print("engine running: \(engine.isRunning)")
        print("output device:   \(engine.outputDescription)")

        let startRendered = engine.renderedSamples
        let startCore = engine.coreSamples
        let startPeak = engine.corePeak

        // Nothing else reads the core here: the render callback is the only
        // consumer, which is what makes the counts below mean "what the device
        // was offered".
        Thread.sleep(forTimeInterval: seconds)

        let rendered = engine.renderedSamples - startRendered
        let core = engine.coreSamples - startCore
        let peak = max(startPeak, engine.corePeak)

        print("device rendered:  \(rendered) samples")
        print("taken from core:  \(core) samples")
        print(String(format: "core peak:        %d (%.3f of full scale)", peak, Double(peak) / 32767))
        print("outputGain:       \(engine.outputGain)")
        print("muted:            \(engine.isOutputMuted)")

        let verdict: String
        if rendered == 0 {
            verdict = "the device never pulled — the render callback is not running"
        } else if core == 0 {
            verdict = "the device pulled but the core gave nothing — nothing is arriving from the network"
        } else if peak == 0 {
            verdict = "audio arrived from the core but it was all silence"
        } else {
            verdict = "audio reached the device"
        }
        print("verdict: \(verdict)")

        engine.stop()
        bridge.disconnect()
        Thread.sleep(forTimeInterval: 0.5)
        return true
    }
}
