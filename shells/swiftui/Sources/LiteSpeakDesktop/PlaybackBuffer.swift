import Foundation

/// The playback buffer: what the render callback writes and what it repeats
/// when the core has nothing.
///
/// Split out from `AudioEngine` because it is the part that can be wrong in ways
/// no compiler catches. The engine's job is device plumbing; the buffer's job is
/// the arithmetic — top up only as much as this callback needs, repeat the last
/// frame rather than emit silence, and apply the mute and the gain. All of that
/// is testable without an audio device, which matters because CI has none.
///
/// Not thread-safe on its own: the engine holds its lock around every call.
struct PlaybackBuffer {
    /// One 20 ms frame at the wire rate.
    static let frameSamples = 960

    /// Samples taken from the core but not yet rendered.
    private(set) var pending: [Int16] = []

    /// The newest full frame, repeated when the queue is empty. Silence between
    /// syllables is a click; the previous 20 ms is not audible.
    private(set) var lastFrame: [Int16]

    init() {
        lastFrame = [Int16](repeating: 0, count: Self.frameSamples)
    }

    /// Reads from the core until `wanted` samples are buffered or it runs dry.
    ///
    /// Only reads as much as the current callback needs. Reading more would
    /// build a backlog, and a backlog is latency: the caller would hear audio
    /// from a second ago and it would never drain.
    mutating func fill(
        wanted: Int,
        read: (inout [Int16]) -> Int,
        scratch: inout [Int16]
    ) {
        var needed = wanted - pending.count
        while needed > 0 {
            let count = read(&scratch)
            if count <= 0 { break }
            pending.append(contentsOf: scratch[0..<count])
            needed -= count
        }
    }

    /// Queues samples for rendering without going through the core.
    mutating func append(_ samples: [Int16]) {
        pending.append(contentsOf: samples)
    }

    /// Writes `count` samples into the device buffer and consumes them.
    ///
    /// - Parameters:
    ///   - muted: emits silence for everything, including the padding.
    ///   - gain: linear output gain, applied with the same soft knee the core
    ///     uses so a boost cannot wrap around to the opposite sign.
    /// - Returns: how many samples the device asked for and the queue could not
    ///   supply. The engine turns "none" into the render callback's silence
    ///   flag, which lets it skip the rest of the chain instead of merely
    ///   producing zeros, and counts the rest as starvation.
    @discardableResult
    mutating func render(
        into out: UnsafeMutablePointer<Int16>,
        count: Int,
        muted: Bool,
        gain: Float
    ) -> Int {
        let available = min(count, pending.count)
        for index in 0..<available {
            out[index] = pending[index]
        }
        if available > 0 {
            pending.removeFirst(available)
            if available >= Self.frameSamples {
                lastFrame = Array(UnsafeBufferPointer(
                    start: out + available - Self.frameSamples,
                    count: Self.frameSamples
                ))
            }
        }

        for index in 0..<available where muted || gain != 1 {
            out[index] = muted ? 0 : Self.softClip(Float(out[index]) * gain)
        }

        let padding = count - available
        if padding > 0 {
            for index in 0..<padding {
                let sample = lastFrame[(available + index) % Self.frameSamples]
                if muted {
                    out[available + index] = 0
                } else if gain == 1 {
                    out[available + index] = sample
                } else {
                    out[available + index] = Self.softClip(Float(sample) * gain)
                }
            }
        }

        return padding
    }

    /// The same soft-knee curve the core uses for mic gain.
    static func softClip(_ sample: Float) -> Int16 {
        let limit = Float(Int16.max)
        let value = sample / limit
        let limited: Float
        if value > 0.5 {
            limited = 0.5 + 0.5 * (1 - 1 / (1 + (value - 0.5) * 2))
        } else if value < -0.5 {
            limited = -(0.5 + 0.5 * (1 - 1 / (1 + (-value - 0.5) * 2)))
        } else {
            limited = value
        }
        return Int16((min(max(limited, -1), 1) * limit).rounded())
    }
}
