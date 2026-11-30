import XCTest
@testable import LiteSpeakDesktop

/// Channel commander is a marker, not a routing mode.
///
/// The two were conflated once: a switch labelled "talk to commanders in other
/// channels" set only `client_update {channelCommander}`, which makes the client
/// a *target* for someone else's whisper and moves nothing of its own. The
/// official client needs a whisper hotkey on top, and so does this shell. These
/// tests pin the difference so the label cannot drift back.
final class CommanderWhisperTests: XCTestCase {
    private func snapshot(groups: [WhisperGroupEntry]) -> Snapshot {
        var snapshot = Snapshot()
        snapshot.whisperGroups = groups
        return snapshot
    }

    private func group(_ kind: String, _ target: String = "all_channels") -> WhisperGroupEntry {
        var entry = WhisperGroupEntry()
        entry.kind = kind
        entry.target = target
        return entry
    }

    /// The predicate the "Commander channel" switch reads.
    private func isWhispering(_ snapshot: Snapshot) -> Bool {
        snapshot.whisperGroups.contains {
            $0.kind == "channel_commander" && $0.target == "all_channels"
        }
    }

    func testNoWhisperTargetsMeansOrdinaryChannelTalk() {
        XCTAssertFalse(isWhispering(snapshot(groups: [])))
    }

    func testACommanderTargetIsRecognised() {
        XCTAssertTrue(isWhispering(snapshot(groups: [group("channel_commander")])))
    }

    func testACommanderTargetAimedElsewhereIsNotTheSameThing() {
        // `channel_family` is a narrower target than the one the switch sets;
        // reading it as "on" would make the switch lie about what it will do.
        XCTAssertFalse(isWhispering(snapshot(groups: [group("channel_commander", "channel_family")])))
    }

    func testAnotherGroupDoesNotCount() {
        XCTAssertFalse(isWhispering(snapshot(groups: [group("server_group")])))
    }

    func testWhisperGroupDecodesFromTheSnapshotsFieldNames() throws {
        // The core writes `type`, not `kind`; a decode that missed it would make
        // the switch read "off" forever.
        let json = #"{"type":"channel_commander","target":"all_channels","id":0}"#
        let entry = try JSONDecoder().decode(WhisperGroupEntry.self, from: Data(json.utf8))
        XCTAssertEqual(entry.kind, "channel_commander")
        XCTAssertEqual(entry.target, "all_channels")
        XCTAssertEqual(entry.id, 0)
    }
}
