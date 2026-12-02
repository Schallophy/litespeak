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

        // `--admin` runs the moderation commands this build draws buttons for,
        // against a second client it connects itself. The Swift tests pin the
        // JSON bodies; this is the only check that the *server* accepts them, and
        // it needs a server with admin rights to be meaningful.
        let exerciseAdmin = arguments.contains("--admin")

        // `--password <value>` and `--channel <name>` exercise the connect
        // form's fields against a real server. They exist because a password
        // that never reaches the server looks exactly like a wrong password,
        // and a channel that is never joined looks exactly like a wrong channel
        // name.
        var password: String?
        var channel: String?
        if let index = arguments.firstIndex(of: "--password"), index + 1 < arguments.endIndex {
            password = arguments[index + 1]
        }
        if let index = arguments.firstIndex(of: "--channel"), index + 1 < arguments.endIndex {
            channel = arguments[index + 1]
        }

        // `--files` exercises the file path: list the files of the channel,
        // upload one and download it back. It is the only way to check the
        // whole path against a real server, because a file list that never
        // arrives looks exactly like a channel with no files.
        let exerciseFiles = arguments.contains("--files")

        let result = run(
            address: address,
            nickname: nickname,
            seconds: seconds,
            pokePeers: pokePeers,
            exerciseAdmin: exerciseAdmin,
            password: password,
            channel: channel,
            exerciseFiles: exerciseFiles
        )
        exit(result ? 0 : 1)
    }

    private static func run(
        address: String,
        nickname: String,
        seconds: Double,
        pokePeers: Bool,
        exerciseAdmin: Bool = false,
        password: String? = nil,
        channel: String? = nil,
        exerciseFiles: Bool = false
    ) -> Bool {
        let config = BridgeConfig(
            address: address,
            nickname: nickname,
            password: password,
            channel: channel
        )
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

        if exerciseAdmin {
            exerciseAdminCommands(bridge: bridge, snapshot: snapshot)
        }

        if exerciseFiles {
            exerciseFileCommands(bridge: bridge, snapshot: snapshot)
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

    /// Runs each `AdminCommand` against the live server and reports the verdict.
    ///
    /// Only the commands that need a *peer* are skipped when nobody else is
    /// connected: the ones that act on a channel are still worth running, and a
    /// silent skip would look like a pass.
    /// Exercises the file path against the server.
    ///
    /// Uploads a file, waits for it to arrive, lists the channel and finds it.
    /// A file list that never arrives looks exactly like a channel with no
    /// files, so the only way to tell the two apart is to put a file there and
    /// see whether it comes back.
    private static func exerciseFileCommands(bridge: Bridge, snapshot: Snapshot) {
        guard let channelID = snapshot.ownChannelId else {
            print("files: no own channel")
            return
        }

        let name = "litespeak-smoke-\(Int(Date().timeIntervalSince1970)).txt"
        let body = "litespeak file smoke test\n"
        let local = FileManager.default.temporaryDirectory
            .appendingPathComponent(name)
        do {
            try body.write(to: local, atomically: true, encoding: .utf8)
        } catch {
            print("files: cannot write \(local.path): \(error)")
            return
        }
        defer { try? FileManager.default.removeItem(at: local) }

        // The list first: it is what tells us the file arrived, and the
        // server answers a listing with the files that are there.
        do {
            try bridge.exec("list_files", ["channelId": channelID])
        } catch {
            print("files: list failed: \(error)")
            return
        }
        Thread.sleep(forTimeInterval: 0.5)

        do {
            try bridge.exec(
                "upload",
                ["channelId": channelID, "path": "/" + name, "local": local.path]
            )
            print("files: uploaded \(name)")
        } catch {
            print("files: upload failed: \(error)")
            return
        }

        // Wait for the upload to finish, then list again: the first listing
        // was asked for before the file existed.
        let uploadDeadline = Date().addingTimeInterval(10)
        var uploaded = false
        while Date() < uploadDeadline, !uploaded {
            for fields in bridge.pollEvents() {
                let event = CoreEvent(fields: fields)
                if event.type == "transfer_done", event.string("name") == name {
                    uploaded = true
                }
            }
            Thread.sleep(forTimeInterval: 0.05)
        }
        if uploaded {
            try? bridge.exec("list_files", ["channelId": channelID])
        }

        var listed = false
        let deadline = Date().addingTimeInterval(10)
        while Date() < deadline {
            if let raw = bridge.snapshotJSON(),
               let decoded = try? JSONDecoder().decode(Snapshot.self, from: Data(raw.utf8)) {
                let match = decoded.files.first {
                    $0.channelId == channelID && $0.name == name
                }
                if let match {
                    print("files: \(match.name) \(match.sizeText) bytes")
                    listed = true
                    break
                }
            }
            for _ in bridge.pollEvents() {}
            Thread.sleep(forTimeInterval: 0.1)
        }

        if !listed {
            print("files: the uploaded file never appeared in the list")
            return
        }

        // A subdirectory: create one, upload into it and list it. The
        // entries of a subdirectory carry the directory in their path, which
        // is what makes the path of an entry different from its name.
        try? bridge.exec("create_directory", ["channelId": channelID, "path": "/sub/"])
        let nested = FileManager.default.temporaryDirectory
            .appendingPathComponent("nested-" + name)
        try? body.write(to: nested, atomically: true, encoding: .utf8)
        try? bridge.exec(
            "upload",
            ["channelId": channelID, "path": "/sub/" + name, "local": nested.path]
        )
        Thread.sleep(forTimeInterval: 1.0)
        // Both forms of the path, to see which one the server answers.
        for path in ["/sub", "/sub/"] {
            try? bridge.exec("list_files", ["channelId": channelID, "path": path])
            Thread.sleep(forTimeInterval: 0.8)
            if let raw = bridge.snapshotJSON(),
               let data = raw.data(using: .utf8),
               let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
               let files = object["files"] as? [[String: Any]] {
                let paths = files.compactMap { $0["path"] as? String }
                print("files: listing \(path) -> \(paths.count) entries: \(paths.prefix(2))")
            }
        }
        Thread.sleep(forTimeInterval: 0.5)
        // The way back: download it and check it arrived whole.
        let back = FileManager.default.temporaryDirectory
            .appendingPathComponent("back-" + name)
        defer { try? FileManager.default.removeItem(at: back) }
        do {
            try bridge.exec(
                "download",
                ["channelId": channelID, "path": "/" + name, "local": back.path]
            )
        } catch {
            print("files: download failed: \(error)")
            return
        }

        let deadline2 = Date().addingTimeInterval(10)
        while Date() < deadline2 {
            for _ in bridge.pollEvents() {}
            if let text = try? String(contentsOf: back, encoding: .utf8), text == body {
                print("files: downloaded and intact")
                print("files: ok")
                return
            }
            Thread.sleep(forTimeInterval: 0.1)
        }
        print("files: the download never arrived")
    }

    private static func exerciseAdminCommands(bridge: Bridge, snapshot: Snapshot) {
        guard let ownId = snapshot.ownClientId else {
            print("admin: no own client id, skipping")
            return
        }

        func run(_ label: String, _ command: AdminCommand) {
            var outcome = "ok"
            do {
                try bridge.exec(command.name, command.arguments)
            } catch {
                outcome = "rejected: \(error)"
            }
            print("admin \(label): \(outcome)")
        }

        // A channel lifecycle needs no peer: create it, rename it, delete it.
        run("channel_create", .createChannel(
            parentId: nil,
            name: "smoke-\(Int(Date().timeIntervalSince1970))",
            topic: "created by --admin",
            description: "",
            password: "",
            maxClients: 0
        ))

        if let peer = snapshot.users.first(where: { $0.clientType == 0 && $0.id != ownId }) {
            run("complain", .complain(clientDbId: peer.databaseId, message: "smoke complaint"))
            run("move", .moveClient(clientId: peer.id, channelId: peer.channelId, password: nil))
            run("kick_from_channel", .kick(clientId: peer.id, fromServer: false, message: "smoke kick"))
        } else {
            print("admin: no peer connected, skipped the member commands")
        }

        // The own row is always there, so a description round-trip is testable
        // without a peer.
        if let own = snapshot.user(ownId) {
            run("description", .setDescription(
                clientDbId: own.databaseId,
                description: own.description
            ))
        }
    }
}
