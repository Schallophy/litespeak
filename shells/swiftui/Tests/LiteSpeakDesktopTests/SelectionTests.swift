import XCTest
@testable import LiteSpeakDesktop

/// The sidebar's selection rules.
///
/// The details column answers one question at a time, and "nothing selected" is a
/// real answer: clicking blank space in the sidebar must clear both the person
/// and the channel rather than leaving the last one showing.
@MainActor
final class SelectionTests: XCTestCase {
    private func model() -> SessionModel {
        let model = SessionModel(preview: true)
        model.loadPreview(snapshot: SampleSnapshot.snapshot, messages: [])
        return model
    }

    func testSelectingAChannelClearsThePerson() {
        let model = self.model()
        model.selectUser(7)
        XCTAssertEqual(model.selectedUserID, 7)

        model.selectChannel(12)
        XCTAssertEqual(model.selectedChannelID, 12)
        XCTAssertNil(model.selectedUserID)
    }

    func testSelectingAPersonLeavesTheChannelSelectionAlone() {
        let model = self.model()
        model.selectChannel(12)
        model.selectUser(7)
        XCTAssertEqual(model.selectedUserID, 7)
        // The channel stays selected so the chat column keeps its context; only
        // the details pane switches to the person.
        XCTAssertEqual(model.selectedChannelID, 12)
    }

    func testClearingTheSelectionEmptiesBoth() {
        let model = self.model()
        model.selectChannel(12)
        model.selectUser(7)

        model.clearSelection()
        XCTAssertNil(model.selectedChannelID)
        XCTAssertNil(model.selectedUserID)
        // A cleared selection means the details pane shows nothing, which is a
        // different state from "show the channel I am in".
        XCTAssertNil(model.focusedChannel)
    }

    func testClearingDoesNotFallBackToTheOwnChannel() {
        let model = self.model()
        XCTAssertEqual(model.snapshot.ownChannelId, 12)
        model.clearSelection()
        // `focusedChannel` drives the details column; falling back here would
        // make the blank-area click look like it did nothing.
        XCTAssertNil(model.focusedChannel)
        // The chat column still needs a channel to talk about, so it does fall
        // back — otherwise an empty transcript could not say where messages go.
        XCTAssertEqual(model.conversationChannel?.id, 12)
    }

    func testABlankClickAfterSelectingAPersonShowsNothing() {
        let model = self.model()
        model.selectUser(7)
        model.clearSelection()
        XCTAssertNil(model.selectedUser)
        XCTAssertNil(model.focusedChannel)
    }
}

/// A minimal snapshot for the selection tests.
enum SampleSnapshot {
    static let snapshot: Snapshot = {
        let json = """
        {
          "connected": true,
          "ownClientId": 5,
          "ownChannelId": 12,
          "users": [
            { "id": 5, "nickname": "me", "channelId": 12 },
            { "id": 7, "nickname": "Aurelia", "channelId": 12 }
          ],
          "channels": [
            { "id": 12, "name": "general" },
            { "id": 14, "name": "ops" }
          ],
          "channelTree": [ { "id": 12, "depth": 0 }, { "id": 14, "depth": 0 } ]
        }
        """
        return try! JSONDecoder().decode(Snapshot.self, from: Data(json.utf8))
    }()
}
