import AVFoundation
import AudioToolbox
import CoreAudio
import Foundation
import LiteSpeak

/// Capture and playback for the voice path, on the shell's side of the ABI.
///
/// The core only sees PCM16 at 48 kHz mono: everything hard about voice lives
/// here, because it is where the platform's own processing, device routing and
/// echo cancellation are.
///
/// **The device is the clock.** The output node pulls one buffer at a time and
/// this tops up from the core's playback queue just enough to fill it. Nothing
/// pushes on a timer: a timer would drift against the hardware, and the drift
/// shows up as a stutter rather than as a gap. Pulling is also what makes a
/// late frame a gap — the queue is short, so audio that arrives late is simply
/// not there to play, which is the behaviour you want on a call.
///
/// **Capture is the reverse.** The input tap hands over whatever the device
/// produced — 512 samples at 44.1 or 48 kHz, more or less, depending on the
/// hardware — and this converts it to 48 kHz mono and feeds it to the core,
/// which does its own framing, gating and gain.
final class AudioEngine {
    /// The wire format. Fixed by the protocol, not by the device.
    static let sampleRate: Double = 48_000
    /// One 20 ms frame, the unit the core's queues deal in.
    static let frameSamples = 960

    /// What went wrong with the session as a whole. `nil` once audio works.
    private(set) var lastError: String?

    /// Why capture is not running, while playback is. Shown against the
    /// microphone, not as a session error: receiving still works.
    private(set) var captureError: String?

    /// Whether capture and playback are running.
    private(set) var isRunning = false

    /// Linear input gain, applied by the core so every platform sounds the same.
    var micGain: Float = 1.0 {
        didSet { try? bridge?.exec("set_mic_gain", ["gain": micGain]) }
    }

    /// Linear playback gain, applied here: it is a loudness preference of this
    /// device's output chain, not part of the protocol.
    var outputGain: Float = 1.0

    /// Speaker mute, applied here rather than in the core.
    ///
    /// `set_output_muted` in the core only records the flag for the snapshot;
    /// the playback queue keeps filling. So the mute has to drop the samples on
    /// this side, which is also where the button's state already lives.
    var isOutputMuted = false

    /// Input level, 0...1, for the meter around the microphone button.
    private(set) var level: Float = 0

    /// How many buffers the render callback has produced. Read by
    /// `--audio-check`; a source node connected the wrong way still starts the
    /// engine and still reports success, so "it started" proves nothing.
    private(set) var renderedSamples = 0

    /// How many samples the render callback took from the core, and how many of
    /// those were audible. `--audio-check` cannot see this: it puts its tone
    /// into the buffer directly, so it proves the device works without proving
    /// the core's audio reaches it.
    private(set) var coreSamples: Int = 0
    private(set) var corePeak: Int = 0

    /// Samples the device asked for but the core could not supply.
    ///
    /// This is what "incoming loss" looks like from inside the client. The
    /// official client reports one number for it, but it is not one thing: a
    /// packet can be missing from the network, arrive too late to place in the
    /// jitter buffer, or be refused because the queue was full. All three end
    /// in the same place — the render callback wants 960 samples and gets
    /// fewer — so counting the shortfall measures the symptom the listener
    /// actually hears, whatever the cause was.
    ///
    /// Read against `renderedSamples`, it is a percentage of playback that had
    /// to be filled with silence or a repeated frame.
    private(set) var starvedSamples = 0

    private let engine = AVAudioEngine()
    private var bridge: Bridge?
    private var isTapInstalled = false
    private var sourceNode: AVAudioSourceNode?
    private var configurationObserver: NSObjectProtocol?

    /// True while the engine is being rebuilt on purpose, so the configuration
    /// notification it causes is not mistaken for a device change.
    private var isRebuilding = false

    /// Playback samples taken from the core but not yet rendered. The render
    /// callback runs on a real-time thread, so the lock is held only for a
    /// `memcpy`-sized copy and never across a call that can block for long.
    private let lock = NSLock()
    private var buffer = PlaybackBuffer()
    /// Reused read buffer, so the render callback does not allocate.
    private var scratch = [Int16](repeating: 0, count: frameSamples)

    /// The wire format, as an `AVAudioFormat`, built once.
    private var wireFormat: AVAudioFormat? {
        AVAudioFormat(
            commonFormat: .pcmFormatInt16,
            sampleRate: Self.sampleRate,
            channels: 1,
            interleaved: true
        )
    }

    // MARK: - Lifecycle

    /// Starts playback, and capture if the microphone is usable.
    ///
    /// **Playback never depends on capture.** A headset without a microphone, a
    /// denied permission and a machine with no input at all are all cases where
    /// you still want to hear everyone else. So the two halves are started
    /// separately and only a failure of playback is a failure of `start`.
    ///
    /// Idempotent: calling it twice while running does nothing.
    func start(bridge: Bridge?) {
        guard !isRunning else { return }
        self.bridge = bridge
        lastError = nil
        captureError = nil

        // The tap goes on before the engine starts whenever the permission is
        // already known. Adding a tap to a running engine reconfigures the
        // graph, and a reconfigured running engine stops calling the render
        // callback — a silent loss of playback that shows up only as "I cannot
        // hear anybody".
        let access = Self.microphoneAccess()
        if access.authorized {
            do {
                try installCaptureTap()
            } catch {
                captureError = describe(error)
            }
        }

        do {
            try startPlayback()
        } catch {
            lastError = describe(error)
            stop()
            return
        }
        isRunning = true
        observeConfigurationChanges()

        if access.needsPrompt {
            captureError = AudioError.permissionRequested.message
            AVCaptureDevice.requestAccess(for: .audio) { [weak self] granted in
                guard let self else { return }
                // The answer arrives on a system callback, off the main thread.
                // The model polls `permissionResolved` and retries from there.
                self.permissionResolved = true
                if !granted {
                    self.permissionDenied = true
                }
            }
        } else if !access.authorized {
            captureError = AudioError.permissionDenied.message
        }
    }

    /// Starts capture, asking for permission first if it has not been decided.
    ///
    /// Called again when the permission answer arrives, so it must be safe to
    /// call while playback is already running.
    func startCaptureIfPossible() {
        let access = Self.microphoneAccess()
        if access.needsPrompt {
            captureError = AudioError.permissionRequested.message
            AVCaptureDevice.requestAccess(for: .audio) { [weak self] granted in
                guard let self else { return }
                self.permissionResolved = true
                if !granted {
                    self.permissionDenied = true
                }
            }
            return
        }
        if !access.authorized {
            captureError = AudioError.permissionDenied.message
            return
        }

        // The engine is already running here, so the tap cannot simply be
        // added: the graph has to be stopped first, or the reconfiguration
        // stops the render callback and the user loses playback silently.
        let wasRunning = engine.isRunning
        if wasRunning {
            engine.stop()
        }
        do {
            try installCaptureTap()
            if wasRunning {
                try engine.start()
            }
            captureError = nil
        } catch {
            captureError = describe(error)
            // Playback matters more than capture; put it back either way.
            if wasRunning, !engine.isRunning {
                try? engine.start()
            }
        }
    }

    /// Set when the permission prompt was answered, granted or not. The model
    /// polls this and retries capture.
    private(set) var permissionResolved = false
    /// Whether the user refused the microphone.
    private(set) var permissionDenied = false

    /// Clears the permission state after the caller has retried capture.
    func acknowledgePermission() {
        permissionResolved = false
        permissionDenied = false
    }

    // MARK: - Device changes

    /// Rebuilds the graph when the system reconfigures the audio hardware.
    ///
    /// **This is what makes a Bluetooth headset work.** A headset plays over
    /// A2DP at 44.1 or 48 kHz while it only listens, then switches the whole
    /// device to the hands-free profile — 16 kHz mono — as soon as a client
    /// opens its microphone. `AVAudioEngine` cannot follow that: the hardware
    /// changes format under a running graph, the render callback stops being
    /// called, and the app goes silent while still believing it is playing.
    ///
    /// The fix is the one the notification asks for: tear the graph down and
    /// build it again against the new format. Capture and playback are rebuilt
    /// together because after the switch both live on the same 16 kHz device.
    private func observeConfigurationChanges() {
        guard configurationObserver == nil else { return }
        configurationObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: engine,
            queue: .main
        ) { [weak self] _ in
            self?.rebuildAfterConfigurationChange()
        }
    }

    private func rebuildAfterConfigurationChange() {
        // The notification also fires for changes this class causes itself.
        guard isRunning, !isRebuilding else { return }
        isRebuilding = true
        defer { isRebuilding = false }

        // Nothing here is best-effort: the engine is already stopped by the
        // system, so there is no working state to lose. A failure to rebuild
        // is reported the same way a failure to start is.
        let wasCapturing = isTapInstalled
        tearDownGraph()
        do {
            if wasCapturing {
                try installCaptureTap()
            }
            try startPlayback()
            isRunning = true
            lastError = nil
        } catch {
            isRunning = false
            lastError = describe(error)
        }
    }

    /// Removes the nodes and the tap without resetting the playback buffer.
    ///
    /// `stop` does more than this on purpose — it drops the core's queue as
    /// well, because a session is over. A rebuild is the opposite: the session
    /// continues, so whatever was queued is still wanted.
    private func tearDownGraph() {
        if isTapInstalled {
            engine.inputNode.removeTap(onBus: 0)
            isTapInstalled = false
        }
        if let sourceNode {
            engine.detach(sourceNode)
            self.sourceNode = nil
        }
        engine.stop()
    }

    func stop() {
        guard isRunning || engine.isRunning else {
            bridge?.audioReset()
            bridge = nil
            return
        }

        if let configurationObserver {
            NotificationCenter.default.removeObserver(configurationObserver)
            self.configurationObserver = nil
        }
        tearDownGraph()
        isRunning = false
        level = 0
        captureError = nil
        permissionResolved = false
        permissionDenied = false
        lock.lock()
        buffer = PlaybackBuffer()
        lock.unlock()
        // The core keeps a playback queue too; dropping it stops the next
        // session from starting with the last second of the previous one.
        bridge?.audioReset()
        bridge = nil
    }

    /// The output node's live format, for the probes.
    ///
    /// Reported because "the render callback ran" and "the device was in a
    /// format that can carry it" are different claims. A Bluetooth headset in
    /// the hands-free profile is 16 kHz mono; a graph still wired for 44.1 kHz
    /// looks healthy from the counters and is silent in the room.
    var outputDescription: String {
        let format = engine.outputNode.outputFormat(forBus: 0)
        return String(
            format: "%.0f Hz, %d ch (engine %@)",
            format.sampleRate,
            format.channelCount,
            engine.isRunning ? "running" : "stopped"
        )
    }

    /// Re-applies the mic gain after a settings change.
    func refresh() {        guard isRunning else { return }
        try? bridge?.exec("set_mic_gain", ["gain": micGain])
    }

    /// Whether the system has a default output device.
    ///
    /// `AVAudioSourceNode` and `AVAudioEngine.outputNode` both raise an
    /// Objective-C exception when there is none — on a machine with no audio
    /// hardware at all, or in a container — and an exception cannot be caught in
    /// Swift. The HAL answers the same question without throwing.
    static var hasOutputDevice: Bool {
        var address = AudioObjectPropertyAddress(
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
        var device = AudioObjectID(kAudioObjectUnknown)
        var size = UInt32(MemoryLayout<AudioObjectID>.size)
        let status = AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject),
            &address,
            0,
            nil,
            &size,
            &device
        )
        return status == noErr && device != AudioObjectID(kAudioObjectUnknown)
    }

    /// Whether the platform can hand over an input device at all.
    ///
    /// `AVAudioEngine.inputNode` raises an Objective-C exception rather than
    /// returning an error when the audio HAL has no input — a locked screen, no
    /// input device, or a process without microphone access. An exception
    /// cannot be caught in Swift, so the only safe thing is to ask first and
    /// refuse to touch the node when the answer is no.
    private static var hasInputDevice: Bool {
        AVCaptureDevice.default(for: .audio) != nil
    }

    /// Asks for microphone access if the system has not decided yet.
    ///
    /// Without this the first capture silently returns zeros: macOS gates the
    /// device on a permission the user has never been shown. `authorized` is the
    /// synchronous answer; a `.notDetermined` status starts the prompt and the
    /// caller is told to try again once it is answered.
    static func microphoneAccess() -> (authorized: Bool, needsPrompt: Bool) {
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized:
            return (true, false)
        case .notDetermined:
            return (false, true)
        default:
            return (false, false)
        }
    }

    // MARK: - Engine

    /// Connects the render path. This is the half that must always work.
    private func startPlayback() throws {
        guard let wireFormat else {
            throw AudioError.formatUnavailable
        }
        guard Self.hasOutputDevice else {
            throw AudioError.noOutputDevice
        }
        // The mixer is already wired to the output node by the engine, and it
        // converts from the wire format to whatever the hardware runs at.
        // Connecting it again by hand would pin the output to 48 kHz and fail on
        // a 44.1 kHz device.
        installPlaybackSource(format: wireFormat)
        engine.mainMixerNode.outputVolume = 1

        do {
            try engine.start()
        } catch {
            throw AudioError.engineStart(error.localizedDescription)
        }
    }

    /// Installs the input tap.
    ///
    /// The engine must not be running: adding a tap reconfigures the graph,
    /// and a reconfigured running engine stops calling the render callback.
    /// The caller decides when to stop and start again.
    func installCaptureTap() throws {
        guard Self.hasInputDevice else {
            throw AudioError.noInputDevice
        }

        let input = engine.inputNode
        let inputFormat = input.outputFormat(forBus: 0)
        guard inputFormat.sampleRate > 0, inputFormat.channelCount > 0 else {
            throw AudioError.noInputDevice
        }
        guard !isTapInstalled else { return }

        // A tap buffer of one frame is what the core wants; the device will
        // hand over more or fewer samples than that and the converter below
        // fixes the count.
        input.installTap(
            onBus: 0,
            bufferSize: AVAudioFrameCount(Self.frameSamples),
            format: inputFormat
        ) { [weak self] buffer, _ in
            self?.capture(buffer)
        }
        isTapInstalled = true
    }

    /// Feeds the mixer from the core's playback queue.
    ///
    /// The source node pulls; nothing pushes. That is what makes a late frame a
    /// gap instead of a growing delay.
    private func installPlaybackSource(format: AVAudioFormat) {
        let source = AVAudioSourceNode(format: format) { [weak self] isSilence, _, frameCount, audioBufferList -> OSStatus in
            guard let self else { return noErr }
            let buffers = UnsafeMutableAudioBufferListPointer(audioBufferList)
            guard let first = buffers.first,
                  let raw = first.mData?.assumingMemoryBound(to: Int16.self)
            else { return noErr }

            self.render(raw, count: Int(frameCount), isSilence: isSilence)
            return noErr
        }
        engine.attach(source)
        engine.connect(source, to: engine.mainMixerNode, format: format)
        sourceNode = source
    }

    /// Renders `count` samples into the device buffer.
    ///
    /// Called from the render thread: the work is the buffer's, under the lock,
    /// and the core is read only as far as this callback needs.
    private func render(
        _ out: UnsafeMutablePointer<Int16>,
        count: Int,
        isSilence: UnsafeMutablePointer<ObjCBool>
    ) {
        lock.lock()
        renderedSamples += count
        if let bridge {
            // The counters are written here, on the render thread, so they are
            // plain arithmetic: allocating in this callback is what turns a
            // dropout into a stutter.
            buffer.fill(wanted: count, read: { scratch in
                let read = bridge.audioRead(into: &scratch)
                if read > 0 {
                    self.coreSamples += read
                    for index in 0..<read {
                        let sample = scratch[index]
                        let magnitude = sample < 0 ? -Int(sample) : Int(sample)
                        if magnitude > self.corePeak { self.corePeak = magnitude }
                    }
                }
                return read
            }, scratch: &scratch)
        }
        let muted = isOutputMuted
        let missing = buffer.render(into: out, count: count, muted: muted, gain: outputGain)
        starvedSamples += missing
        // Telling the engine this is silence lets it skip the whole render
        // chain, which is what makes a muted client cheap rather than merely
        // quiet.
        isSilence.pointee = ObjCBool(muted || missing == count)
        lock.unlock()
    }

    /// Takes one device buffer, converts it to the wire format, and hands it to
    /// the core.
    ///
    /// Runs on the audio thread. The converter allocates a small buffer per
    /// callback, which is what the platform converter costs; writing a resampler
    /// to avoid it would be a lot of code to save a few hundred bytes.
    private func capture(_ buffer: AVAudioPCMBuffer) {
        guard let wireFormat else { return }
        guard let converted = convert(buffer, to: wireFormat) else { return }
        guard converted.frameLength > 0, let channel = converted.int16ChannelData?[0] else { return }

        let count = Int(converted.frameLength)

        // The meter shows what will be transmitted, so it is measured after the
        // gain the core applies. The core scales the frame itself; this only
        // needs the peak for display.
        var peak: Float = 0
        let gain = micGain
        for index in 0..<count {
            let magnitude = abs(Float(channel[index]) * gain)
            if magnitude > peak { peak = magnitude }
        }
        level = min(peak / 32768, 1)

        // With no bridge there is nowhere to send it, but the meter above still
        // runs — which is what `--audio-check` measures without a server.
        bridge?.audioWrite(Array(UnsafeBufferPointer(start: channel, count: count)))
    }

    /// Converts one device buffer into the wire format.
    ///
    /// The engine's input format is whatever the hardware is running at; the
    /// converter is the documented way to get from that to 48 kHz mono without
    /// writing a resampler, and it handles the channel-count change too (a
    /// stereo USB interface is common).
    private func convert(_ buffer: AVAudioPCMBuffer, to format: AVAudioFormat) -> AVAudioPCMBuffer? {
        guard let converter = AVAudioConverter(from: buffer.format, to: format) else {
            return nil
        }
        // The output frame count scales with the rate, and the converter wants
        // it up front.
        let ratio = format.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount(Double(buffer.frameLength) * ratio) + 32
        guard let output = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else {
            return nil
        }

        var supplied = false
        var error: NSError?
        let status = converter.convert(to: output, error: &error) { _, outStatus in
            if supplied {
                outStatus.pointee = .endOfStream
                return nil
            }
            supplied = true
            outStatus.pointee = .haveData
            return buffer
        }

        switch status {
        case .haveData, .inputRanDry, .endOfStream:
            return output.frameLength > 0 ? output : nil
        default:
            return nil
        }
    }

    /// Hands samples straight to the render thread, bypassing the core.
    ///
    /// Only the check uses this: it is how a known tone reaches the device when
    /// there is no server to send one.
    func enqueueTone(seconds: Double) {
        let count = Int(Self.sampleRate * seconds)
        var tone = [Int16](repeating: 0, count: count)
        let frequency = 440.0
        for index in 0..<count {
            let value = sin(2 * .pi * frequency * Double(index) / Self.sampleRate)
            tone[index] = Int16(value * 8000)
        }
        lock.lock()
        buffer.append(tone)
        lock.unlock()
    }

    private func describe(_ error: Error) -> String {
        if let audio = error as? AudioError {
            return audio.message
        }
        return error.localizedDescription
    }

    enum AudioError: Error {
        case formatUnavailable
        case noOutputDevice
        case noInputDevice
        case permissionRequested
        case permissionDenied
        case engineStart(String)

        var message: String {
            switch self {
            case .formatUnavailable:
                return "This Mac cannot open 48 kHz mono audio."
            case .noOutputDevice:
                return "No speaker is available. Check the output in System Settings › Sound."
            case .noInputDevice:
                return "No microphone is available. Check the input in System Settings › Sound."
            case .permissionRequested:
                return "Waiting for microphone access."
            case .permissionDenied:
                return "Microphone access is off. Turn it on in System Settings › Privacy & Security › Microphone."
            case let .engineStart(reason):
                return "The audio engine did not start: \(reason)"
            }
        }
    }
}
