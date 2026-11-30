import Foundation
import LiteSpeak

/// A headless end-to-end check of the Swift layer.
///
///     swift run LiteSpeakDesktop --smoke 127.0.0.1:9987 SwiftUI [seconds]
///
/// It drives the same `Bridge` the app drives and prints what a shell would
/// render: connection state, channels, members and chat. A UI cannot be tested
/// by clicking in CI, but "does the Swift wrapper see the server" can be, and it
/// is the layer most likely to break silently.
enum SmokeTest {
    static func runIfRequested() -> Bool {
        let arguments = CommandLine.arguments
        guard let flag = arguments.firstIndex(of: "--smoke"),
              arguments.index(after: flag) < arguments.endIndex
        else { return false }

        let address = arguments[arguments.index(after: flag)]
        let nicknameIndex = arguments.index(after: flag) + 1
        let nickname = nicknameIndex < arguments.endIndex ? arguments[nicknameIndex] : "smoke"
        let secondsIndex = nicknameIndex + 1
        let seconds = secondsIndex < arguments.endIndex
            ? (Double(arguments[secondsIndex]) ?? 8)
            : 8

        // `--smoke host name seconds --peer` also sends a poke and a direct
        // message to every other voice client on the channel. It needs a second
        // client to be useful, and it is how the private-conversation path is
        // checked against a real server: the reply comes back as an event, so a
        // wrong target or a wrong peer id shows up as a missing line rather than
        // as a silent success.
        let pokePeers = arguments.contains("--peer")

        let result = run(
            address: address,
            nickname: nickname,
            seconds: seconds,
            pokePeers: pokePeers
        )
        exit(result ? 0 : 1)
    }

    private static func run(
        address: String,
        nickname: String,
        seconds: Double,
        pokePeers: Bool
    ) -> Bool {
        let config = BridgeConfig(address: address, nickname: nickname)
        guard let bridge = try? Bridge(config: config) else {
            FileHandle.standardError.write(Data("could not open a session\n".utf8))
            return false
        }

        let deadline = Date().addingTimeInterval(seconds)
        var lastRev: UInt64?
        var snapshot = Snapshot()
        var messages: [ChatMessage] = []
        var privateMessages: [Int: [ChatMessage]] = [:]
        var sawConnected = false
        var pokedPeers: Set<Int> = []

        while Date() < deadline {
            if let raw = bridge.snapshotJSON(),
               let decoded = try? JSONDecoder().decode(Snapshot.self, from: Data(raw.utf8)),
               decoded.rev != lastRev {
                lastRev = decoded.rev
                snapshot = decoded
                if decoded.connected { sawConnected = true }
            }

            for fields in bridge.pollEvents() {
                let event = CoreEvent(fields: fields)
                switch event.type {
                case "connected":
                    sawConnected = true
                case "text_message":
                    let line = ChatMessage(
                        sender: event.string("from_name"),
                        senderId: event.int("from_id"),
                        text: event.string("message"),
                        isMine: event.bool("from_self"),
                        isPoke: false,
                        receivedAt: Date(),
                        timestamp: nil
                    )
                    switch ChatRouter.destination(
                        target: event.string("target"),
                        fromId: event.int("from_id"),
                        toId: event.int("to_id"),
                        ownId: snapshot.ownClientId
                    ) {
                    case .channel:
                        messages.append(line)
                    case let .direct(peer):
                        privateMessages[peer, default: []].append(line)
                    case .dropped:
                        break
                    }
                case "poked":
                    let fromId = event.int("from_id")
                    privateMessages[fromId, default: []].append(
                        ChatMessage(
                            sender: event.string("from_name"),
                            senderId: fromId,
                            text: "poked you: \(event.string("message"))",
                            isMine: false,
                            isPoke: true,
                            receivedAt: Date(),
                            timestamp: nil
                        )
                    )
                case "error", "command_error":
                    FileHandle.standardError.write(
                        Data("\(event.type): \(event.string("message"))\n".utf8)
                    )
                default:
                    break
                }
            }

            // Once the handshake has settled, poke and message everybody else
            // in the channel. Doing it from the loop means it happens exactly
            // once, after the member list is real.
            if pokePeers, snapshot.connected, let ownId = snapshot.ownClientId {
                let peers = snapshot.users.filter { $0.clientType == 0 && $0.id != ownId }
                for peer in peers where !pokedPeers.contains(peer.id) {
                    pokedPeers.insert(peer.id)
                    try? bridge.exec("poke", ["clientId": peer.id, "message": "smoke poke"])
                    try? bridge.exec(
                        "send_text",
                        ["target": "client", "clientId": peer.id, "message": "smoke dm"]
                    )
                }
            }

            Thread.sleep(forTimeInterval: 0.04)
        }

        print("connected: \(sawConnected)")
        print("server: \(snapshot.server.name) \(snapshot.server.version)")
        print("channels: \(snapshot.channels.map(\.name).joined(separator: ", "))")
        print("own channel: \(snapshot.currentChannel?.displayName ?? "none")")
        print("members: \(snapshot.users.filter { $0.clientType == 0 }.map(\.name).joined(separator: ", "))")
        for user in snapshot.users where user.clientType == 0 {
            // `versionSummary` already carries the platform, the way the details
            // pane prints it; repeating it here made the line read "Windows · Windows".
            let version = user.versionSummary ?? "version unknown"
            let since = user.connectedSince > 0
                ? UserEntry.onlineDuration(since: user.connectedSince, at: Date())
                : "unknown"
            print("  \(user.name): \(version), online since \(since)")
        }
        print("messages: \(messages.count)")
        for message in messages {
            print("  \(message.isMine ? "you" : message.sender): \(message.text)")
        }
        for (peer, lines) in privateMessages.sorted(by: { $0.key < $1.key }) {
            let name = snapshot.user(peer)?.name ?? "client \(peer)"
            print("private with \(name): \(lines.count)")
            for line in lines {
                print("  \(line.isMine ? "you" : line.sender): \(line.text)")
            }
        }

        bridge.disconnect()
        return sawConnected
    }
}
