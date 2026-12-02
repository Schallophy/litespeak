import XCTest
@testable import LiteSpeakDesktop

/// The protocol field names each admin command sends.
///
/// These are the whole reason `AdminCommand` exists: the server accepts a body
/// with a misspelled key and silently ignores it, so a wrong name produces a
/// button that appears to work and changes nothing. Every expectation here was
/// read off a live 3.13.9 server.
final class AdminCommandTests: XCTestCase {
    func testKickFromChannelUsesReasonFour() {
        let command = AdminCommand.kick(clientId: 7, fromServer: false, message: "")
        XCTAssertEqual(command.name, "kick_client")
        XCTAssertEqual(command.arguments["clientId"] as? Int, 7)
        // 4 is "kick from channel", 5 is "kick from server"; they are different
        // server operations, not a boolean.
        XCTAssertEqual(command.arguments["reason"] as? Int, 4)
        // An empty message is omitted, not sent as "" — the server would show a
        // blank reason line to the kicked person.
        XCTAssertNil(command.arguments["message"])
    }

    func testKickFromServerUsesReasonFive() {
        let command = AdminCommand.kick(clientId: 7, fromServer: true, message: "go away")
        XCTAssertEqual(command.arguments["reason"] as? Int, 5)
        XCTAssertEqual(command.arguments["message"] as? String, "go away")
    }

    func testPermanentBanOmitsTheDuration() {
        let command = AdminCommand.ban(clientId: 7, seconds: 0, reason: "")
        // The core reads an absent `seconds` as "no expiry"; sending 0 would be
        // a zero-length ban.
        XCTAssertNil(command.arguments["seconds"])
        XCTAssertNil(command.arguments["reason"])
    }

    func testTimedBanCarriesSeconds() {
        let command = AdminCommand.ban(clientId: 7, seconds: 3600, reason: "spam")
        XCTAssertEqual(command.arguments["seconds"] as? Int, 3600)
        XCTAssertEqual(command.arguments["reason"] as? String, "spam")
    }

    func testGroupCommandsUseTheDatabaseId() {
        let add = AdminCommand.addServerGroup(groupId: 6, clientDbId: 42)
        XCTAssertEqual(add.name, "server_group_add_client")
        XCTAssertEqual(add.arguments["groupId"] as? Int64, 6)
        // The server identifies a person by database id, not by the connection
        // id a client has — the two differ, and passing the wrong one silently
        // targets nobody.
        XCTAssertEqual(add.arguments["clientDbId"] as? Int64, 42)

        let remove = AdminCommand.removeServerGroup(groupId: 6, clientDbId: 42)
        XCTAssertEqual(remove.name, "server_group_del_client")
        XCTAssertEqual(remove.arguments["clientDbId"] as? Int64, 42)
    }

    func testChannelGroupChangeNeedsTheChannelToo() {
        let command = AdminCommand.setChannelGroup(clientDbId: 42, channelId: 9, groupId: 3)
        XCTAssertEqual(command.name, "set_client_channel_group")
        // A channel group is per channel, so the same group id means different
        // things in different channels; omitting the channel targets none.
        XCTAssertEqual(command.arguments["channelId"] as? Int64, 9)
        XCTAssertEqual(command.arguments["groupId"] as? Int64, 3)
    }

    func testCreatingAtTopLevelOmitsTheParent() {
        let command = AdminCommand.createChannel(
            parentId: nil, name: "General", topic: "", description: "", password: "", maxClients: 0
        )
        XCTAssertEqual(command.name, "channel_create")
        XCTAssertEqual(command.arguments["name"] as? String, "General")
        XCTAssertNil(command.arguments["parentId"])
        // 0 means "no slots", so it is omitted rather than sent; -1 is the
        // protocol's "unlimited".
        XCTAssertNil(command.arguments["maxClients"])
    }

    func testCreatingASubChannelPassesTheParent() {
        let command = AdminCommand.createChannel(
            parentId: 5, name: "Sub", topic: "t", description: "d", password: "pw", maxClients: 20
        )
        XCTAssertEqual(command.arguments["parentId"] as? Int64, 5)
        XCTAssertEqual(command.arguments["topic"] as? String, "t")
        XCTAssertEqual(command.arguments["description"] as? String, "d")
        XCTAssertEqual(command.arguments["password"] as? String, "pw")
        XCTAssertEqual(command.arguments["maxClients"] as? Int, 20)
    }

    func testEditingOnlySendsTheFieldsThatChanged() {
        let command = AdminCommand.editChannel(
            channelId: 9, name: "New", topic: nil, description: nil, maxClients: nil
        )
        XCTAssertEqual(command.name, "channel_edit")
        XCTAssertEqual(command.arguments["name"] as? String, "New")
        // A `nil` here means "leave it alone", which is different from "" — an
        // empty string would clear the topic.
        XCTAssertNil(command.arguments["topic"])
        XCTAssertNil(command.arguments["description"])
        XCTAssertNil(command.arguments["maxClients"])
    }

    func testDeletingOnlySendsForceWhenAsked() {
        let plain = AdminCommand.deleteChannel(channelId: 9, force: false)
        XCTAssertEqual(plain.name, "channel_delete")
        XCTAssertNil(plain.arguments["force"])

        let forced = AdminCommand.deleteChannel(channelId: 9, force: true)
        XCTAssertEqual(forced.arguments["force"] as? Bool, true)
    }

    func testMoveOmitsAnEmptyPassword() {
        let command = AdminCommand.moveClient(clientId: 7, channelId: 9, password: "")
        XCTAssertEqual(command.name, "move_client")
        XCTAssertNil(command.arguments["password"])
        XCTAssertTrue(command.needsChannelPassword)
    }

    func testDescriptionTargetsTheDatabaseId() {
        let command = AdminCommand.setDescription(clientDbId: 42, description: "hello")
        XCTAssertEqual(command.name, "client_db_edit")
        XCTAssertEqual(command.arguments["clientDbId"] as? Int64, 42)
        XCTAssertEqual(command.arguments["description"] as? String, "hello")
    }

    func testComplaintNeedsANonEmptyMessage() {
        let command = AdminCommand.complain(clientDbId: 42, message: "was rude")
        XCTAssertEqual(command.name, "complain_add")
        XCTAssertEqual(command.arguments["message"] as? String, "was rude")
        XCTAssertEqual(command.arguments["clientDbId"] as? Int64, 42)
    }
}
