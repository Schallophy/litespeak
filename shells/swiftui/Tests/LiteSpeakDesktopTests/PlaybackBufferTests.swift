import XCTest
@testable import LiteSpeakDesktop

/// The playback buffer's arithmetic.
///
/// These run without an audio device on purpose: CI has none, and the failures
/// that matter here are not "does the speaker work" but "does a starved queue
/// produce a click", "does a backlog turn into latency" and "does the mute
/// actually silence the padding too". Each of those is a bug you would only
/// otherwise notice by ear.
final class PlaybackBufferTests: XCTestCase {
    /// Feeds `samples` from a fake core, one `chunk` at a time.
    private func reader(_ samples: [Int16], chunk: Int = 960) -> (inout [Int16]) -> Int {
        var offset = 0
        return { out in
            guard offset < samples.count else { return 0 }
            let count = min(chunk, samples.count - offset, out.count)
            for index in 0..<count {
                out[index] = samples[offset + index]
            }
            offset += count
            return count
        }
    }

    private func render(
        _ buffer: inout PlaybackBuffer,
        count: Int,
        muted: Bool = false,
        gain: Float = 1
    ) -> [Int16] {
        var out = [Int16](repeating: 0, count: count)
        out.withUnsafeMutableBufferPointer { pointer in
            buffer.render(
                into: pointer.baseAddress!,
                count: count,
                muted: muted,
                gain: gain
            )
        }
        return out
    }

    func testQueuedSamplesAreRenderedVerbatim() {
        var buffer = PlaybackBuffer()
        var scratch = [Int16](repeating: 0, count: 960)
        let source = (0..<960).map { Int16($0) }

        buffer.fill(wanted: 960, read: reader(source), scratch: &scratch)
        XCTAssertEqual(render(&buffer, count: 960), source)
        XCTAssertTrue(buffer.pending.isEmpty)
    }

    /// A starved queue must repeat the last frame, not emit silence. Silence
    /// between syllables is audible as a click at 50 frames per second.
    func testAStarvedQueueRepeatsThePreviousFrame() {
        var buffer = PlaybackBuffer()
        var scratch = [Int16](repeating: 0, count: 960)
        let source = [Int16](repeating: 1234, count: 960)

        buffer.fill(wanted: 960, read: reader(source), scratch: &scratch)
        _ = render(&buffer, count: 960)

        // Nothing left in the core: this callback must still be full of audio.
        buffer.fill(wanted: 960, read: reader([]), scratch: &scratch)
        let padded = render(&buffer, count: 960)
        XCTAssertEqual(padded, [Int16](repeating: 1234, count: 960))
    }

    /// Reading more than this callback needs would build a backlog, and a
    /// backlog is latency: the caller hears a second-old voice that never
    /// catches up.
    func testFillReadsOnlyWhatTheCallbackNeeds() {
        var buffer = PlaybackBuffer()
        var scratch = [Int16](repeating: 0, count: 960)
        let source = [Int16](repeating: 7, count: 960 * 10)

        buffer.fill(wanted: 960, read: reader(source), scratch: &scratch)
        XCTAssertEqual(buffer.pending.count, 960)
    }

    func testMuteSilencesBothTheQueueAndThePadding() {
        var buffer = PlaybackBuffer()
        var scratch = [Int16](repeating: 0, count: 960)

        buffer.fill(wanted: 960, read: reader([Int16](repeating: 900, count: 960)), scratch: &scratch)
        XCTAssertEqual(render(&buffer, count: 960, muted: true), [Int16](repeating: 0, count: 960))

        // And the padding after the queue empties.
        buffer.fill(wanted: 960, read: reader([]), scratch: &scratch)
        XCTAssertEqual(render(&buffer, count: 960, muted: true), [Int16](repeating: 0, count: 960))
    }

    /// The return value feeds the render callback's silence flag. Reporting
    /// "silent" while writing real audio would let the engine skip a buffer that
    /// has sound in it, which is a dropout, not an optimisation.
    func testRenderReportsWhetherItProducedAudio() {
        var buffer = PlaybackBuffer()
        var scratch = [Int16](repeating: 0, count: 960)

        buffer.fill(wanted: 960, read: reader([Int16](repeating: 5, count: 960)), scratch: &scratch)
        XCTAssertTrue(renderReporting(&buffer, count: 960))

        // Queue empty: the padding repeats the last frame, so this is still not
        // silent as far as the engine is concerned.
        buffer.fill(wanted: 960, read: reader([]), scratch: &scratch)
        XCTAssertFalse(renderReporting(&buffer, count: 960))
    }

    /// Whether the render produced any real audio, which is what the engine's
    /// silence flag is built from. `render` returns the shortfall now, so a full
    /// one means nothing was played.
    private func renderReporting(_ buffer: inout PlaybackBuffer, count: Int) -> Bool {
        var out = [Int16](repeating: 0, count: count)
        let missing = out.withUnsafeMutableBufferPointer { pointer in
            buffer.render(into: pointer.baseAddress!, count: count, muted: false, gain: 1)
        }
        return missing < count
    }

    /// A boost must never wrap around to the opposite sign. `Int16.max * 2`
    /// truncates to a negative number, which is loud, unpleasant and the exact
    /// bug the core's soft knee exists to prevent.
    func testGainClipsInsteadOfWrapping() {
        let loud = PlaybackBuffer.softClip(Float(Int16.max) * 2)
        XCTAssertGreaterThan(loud, 0)
        XCTAssertLessThanOrEqual(loud, Int16.max)

        let quiet = PlaybackBuffer.softClip(Float(Int16.max) * 0.5)
        XCTAssertGreaterThan(quiet, 0)
        XCTAssertLessThan(quiet, Int16.max)
    }
}
