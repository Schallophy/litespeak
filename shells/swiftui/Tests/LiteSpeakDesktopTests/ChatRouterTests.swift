import XCTest

// The executable target has no library product, so the test target compiles the
// source file it needs directly rather than importing the module.
@testable import LiteSpeakDesktop

final class ChatRouterTests: XCTestCase {
    func testChannelMessageStaysInTheChannel() {
        XCTAssertEqual(
            ChatRouter.destination(target: "channel", fromId: 7, toId: 0, ownId: 5),
            .channel
        )
    }

    func testServerMessageStaysInTheChannel() {
        XCTAssertEqual(
            ChatRouter.destination(target: "server", fromId: 7, toId: 0, ownId: 5),
            .channel
        )
    }

    func testIncomingDirectMessageFilesUnderTheSender() {
        XCTAssertEqual(
            ChatRouter.destination(target: "client", fromId: 7, toId: 5, ownId: 5),
            .direct(clientId: 7)
        )
    }

    func testOutgoingDirectMessageFilesUnderTheRecipient() {
        // `to_id` is the only thing that names the peer when we sent it.
        XCTAssertEqual(
            ChatRouter.destination(target: "client", fromId: 5, toId: 7, ownId: 5),
            .direct(clientId: 7)
        )
    }

    func testDirectMessageWithoutOurOwnIdIsDropped() {
        // Before the handshake finishes there is no way to tell which end is the
        // peer; filing it under the sender would file our own line under us.
        XCTAssertEqual(
            ChatRouter.destination(target: "client", fromId: 7, toId: 5, ownId: nil),
            .dropped
        )
    }

    func testDirectMessageWithoutAPeerIsDropped() {
        XCTAssertEqual(
            ChatRouter.destination(target: "client", fromId: 5, toId: 0, ownId: 5),
            .dropped
        )
    }
}
