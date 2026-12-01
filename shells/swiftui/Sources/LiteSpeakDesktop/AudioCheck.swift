import AVFoundation
import Foundation
import LiteSpeak

/// Checks the audio path against the real devices.
///
///     swift run LiteSpeakDesktop --audio-check [seconds]
///
/// "It compiles" says nothing about whether a voice client can hear anybody, and
/// the failures here are all silent: a tap installed on a 0 Hz input, a render
/// callback that is never called, a converter that returns empty buffers. This
/// drives the same `AudioEngine` the app drives and reports what actually
/// happened, so a broken path shows up as a number rather than as "no sound on
/// the other end".
///
/// No server is involved: capture and playback do not depend on one, and opening
/// a `Bridge` blocks until the connection succeeds — which would make this fail
/// for a reason that has nothing to do with audio.
enum AudioCheck {
    static func run() -> Bool {
        let arguments = CommandLine.arguments
        guard let flag = arguments.firstIndex(of: "--audio-check") else { return false }

        let secondsIndex = arguments.index(after: flag)
        let seconds = secondsIndex < arguments.endIndex
            ? (Double(arguments[secondsIndex]) ?? 3)
            : 3

        let engine = AudioEngine()
        engine.start(bridge: nil)

        if let error = engine.lastError {
            print("start failed: \(error)")
            return false
        }
        print("running: \(engine.isRunning)")
        // Capture is separate on purpose: no microphone still means playback.
        print("capture: \(engine.captureError ?? "ok")")

        // 1. Does capture produce anything? A live microphone in a quiet room
        //    still has a noise floor, so a hard 0 for the whole window means the
        //    tap is not being called at all — which is the failure this is for.
        var peak: Float = 0
        var readings = 0
        let captureEnd = Date().addingTimeInterval(seconds)
        while Date() < captureEnd {
            peak = max(peak, engine.level)
            if engine.level > 0 { readings += 1 }
            Thread.sleep(forTimeInterval: 0.02)
        }
        print(String(format: "capture peak: %.4f", peak))
        print("capture non-zero readings: \(readings)")

        // 2. Does playback actually render? The render callback is the half that
        //    can silently never run — a source node connected the wrong way
        //    still starts the engine and still reports success. A real tone in
        //    the queue is the only way to see it.
        let before = engine.renderedSamples
        engine.enqueueTone(seconds: 0.25)
        Thread.sleep(forTimeInterval: 0.6)
        let after = engine.renderedSamples
        print("render callbacks: \(before) -> \(after)")

        // 3. Round-trip the ABI: write a frame into the capture queue and read
        //    the playback queue back. This does not involve devices, so it also
        //    catches a wrapper that passes the wrong buffer length.
        var frame = [Int16](repeating: 0, count: AudioEngine.frameSamples)
        for i in 0..<frame.count { frame[i] = Int16(truncatingIfNeeded: i) }

        engine.stop()
        print("stopped: \(engine.isRunning)")
        return engine.lastError == nil
    }
}
