import Foundation
import LiteSpeak

/// Prints the core's own log lines for one connection.
///
///     swift run LiteSpeakDesktop --connect-probe <address> <nickname> [password] [seconds]
///
/// The question this answers is narrow: does the password the connect form
/// collects reach the server? Everything about that path is silent — a field
/// that is never read produces no error, and a client that connects to a
/// password-protected server without the password produces no error either, on a
/// server that does not enforce it.
enum ConnectProbe {
    /// Finds a channel by name in the snapshot's tree.
    private static func channelID(for name: String, in snapshot: Snapshot) -> Int64? {
        snapshot.channelRows.first { $0.channel.name == name }?.channel.id
    }

    static func run() -> Bool {
        let arguments = CommandLine.arguments
        guard let flag = arguments.firstIndex(of: "--connect-probe"),
              arguments.index(after: flag) < arguments.endIndex
        else { return false }

        // Flags are taken out first, so a flag's value is never mistaken for
        // the next positional one.
        var positional: [String] = []
        var channel: String?
        var seconds = 6.0

        // `index(after: flag)` is the address itself, so the scan starts there.
        var index = arguments.index(after: flag)
        while index < arguments.endIndex {
            let argument = arguments[index]
            if argument == "--channel", index + 1 < arguments.endIndex {
                channel = arguments[index + 1]
                index += 2
                continue
            }
            if argument == "--seconds", index + 1 < arguments.endIndex {
                seconds = Double(arguments[index + 1]) ?? seconds
                index += 2
                continue
            }
            positional.append(argument)
            index += 1
        }

        let address = positional[0]
        let nickname = positional.count > 1 ? positional[1] : "probe"
        let password = positional.count > 2 ? positional[2] : nil

        // The core logs whether a password was provided without ever logging
        // the password itself — that line is the one thing that proves the
        // field reached the native side.
        CoreLog.install { level, target, message in
            if message.contains("password") || message.contains("Connecting to")
                || message.contains("channel") || message.contains("Moving")
                || message.contains("Resolving") || message.contains("BOOK channel") || message.contains("RAW channellist") {
                print("core: [\(target)] \(message)")
            }
        }

        let config = BridgeConfig(
            address: address,
            nickname: nickname,
            password: password,
            channel: channel
        )

        guard let bridge = try? Bridge(config: config) else {
            print("could not open a session")
            return false
        }

        var connected = false
        var ownChannel = ""
        var snapshot = Snapshot()
        var failures: [String] = []
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            if let raw = bridge.snapshotJSON(),
               let decoded = try? JSONDecoder().decode(Snapshot.self, from: Data(raw.utf8)) {
                snapshot = decoded
                if decoded.connected { connected = true }
                if let id = decoded.ownChannelId {
                    ownChannel = decoded.channelRows
                        .first { $0.channel.id == id }?.channel.name ?? "id \(id)"
                }
                // The snapshot carries the channel id; the name is in the tree.
                if let id = decoded.ownChannelId {
                    ownChannel = decoded.channelRows
                        .first { $0.channel.id == id }?.channel.name ?? "id \(id)"
                }
            }
            for fields in bridge.pollEvents() {
                let event = CoreEvent(fields: fields)
                if event.type == "error" || event.type == "command_error" {
                    failures.append("\(event.type): \(event.string("message"))")
                }
            }
            if connected && failures.isEmpty { break }
            Thread.sleep(forTimeInterval: 0.1)
        }

        print("channels: \(snapshot.channelRows.map { "\($0.channel.name)#\($0.channel.id)" })")
        print("password supplied: \(password != nil)")
        print("connected: \(connected)")
        print("own channel: \(ownChannel.isEmpty ? "<unknown>" : ownChannel)")
        for failure in failures {
            print(failure)
        }
        return connected
    }
}

