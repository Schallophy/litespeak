import Foundation
import LiteSpeak

/// Drives the shell's own file flow against a real server.
///
///     swift run LiteSpeakDesktop --files-check <address> <nickname> [seconds]
///
/// The file panel is the one part of the shell whose failures are invisible: a
/// listing that never arrives looks exactly like a channel with no files, and
/// a path built wrong looks exactly like a file that is not there. So this
/// walks the same steps the panel does — list, upload, open a directory, go
/// back up — and says what happened at each one.
enum FilesCheck {
    static func run() -> Bool {
        let arguments = CommandLine.arguments
        guard let flag = arguments.firstIndex(of: "--files-check"),
              arguments.index(after: flag) < arguments.endIndex
        else { return false }

        let address = arguments[arguments.index(after: flag)]
        let nicknameIndex = arguments.index(after: flag) + 1
        let nickname = nicknameIndex < arguments.endIndex ? arguments[nicknameIndex] : "files-check"
        let secondsIndex = nicknameIndex + 1
        let seconds = secondsIndex < arguments.endIndex
            ? (Double(arguments[secondsIndex]) ?? 20)
            : 20

        let config = BridgeConfig(address: address, nickname: nickname)
        guard let bridge = try? Bridge(config: config) else {
            print("could not open a session")
            return false
        }

        var snapshot = Snapshot()
        var ok = false

        // 1. Connect.
        let connectDeadline = Date().addingTimeInterval(seconds)
        while Date() < connectDeadline {
            if let raw = bridge.snapshotJSON(),
               let decoded = try? JSONDecoder().decode(Snapshot.self, from: Data(raw.utf8)) {
                snapshot = decoded
                if decoded.connected { break }
            }
            for _ in bridge.pollEvents() {}
            Thread.sleep(forTimeInterval: 0.05)
        }
        guard let channelID = snapshot.ownChannelId else {
            print("no own channel")
            return false
        }
        print("channel: \(channelID)")

        // 2. List the root.
        try? bridge.exec("list_files", ["channelId": channelID])
        for _ in 0..<20 {
            Thread.sleep(forTimeInterval: 0.1)
            for fields in bridge.pollEvents() {
                let event = CoreEvent(fields: fields)
                if event.type.hasPrefix("file") {
                    print("root event: \(event.type) count=\(event.int("count"))")
                }
            }
        }

        // 3. Upload a file, so there is something to find.
        let name = "files-check-\(Int(Date().timeIntervalSince1970)).txt"
        let body = "litespeak files check\n"
        let local = FileManager.default.temporaryDirectory.appendingPathComponent(name)
        try? body.write(to: local, atomically: true, encoding: .utf8)
        defer { try? FileManager.default.removeItem(at: local) }

        try? bridge.exec("upload", ["channelId": channelID, "path": "/" + name, "local": local.path])

        // 4. Wait for it to arrive. The list is asked for again once the
        //    upload is done: the first listing was from before the file
        //    existed.
        var arrived: FileEntry?
        var uploaded = false
        let uploadDeadline = Date().addingTimeInterval(seconds)
        while Date() < uploadDeadline {
            for fields in bridge.pollEvents() {
                let event = CoreEvent(fields: fields)
                if event.type == "transfer_error" {
                    print("transfer failed: \(event.string("message"))")
                }
                if event.type == "transfer_done", event.string("name") == name {
                    uploaded = true
                }
            }
            if uploaded {
                try? bridge.exec("list_files", ["channelId": channelID])
                uploaded = false
            }
            if let raw = bridge.snapshotJSON(),
               let decoded = try? JSONDecoder().decode(Snapshot.self, from: Data(raw.utf8)) {
                snapshot = decoded
                arrived = decoded.files.first { $0.channelId == channelID && $0.name == name }
            }
            if arrived != nil { break }
            Thread.sleep(forTimeInterval: 0.1)
        }
        guard let file = arrived else {
            print("the uploaded file never arrived")
            return false
        }
        print("uploaded: \(file.path) (\(file.sizeText))")

        // 5. A directory to walk into.
        try? bridge.exec("create_directory", ["channelId": channelID, "path": "/files-check-dir/"])
        Thread.sleep(forTimeInterval: 0.5)
        for _ in bridge.pollEvents() {}

        // A directory with a file in it: the entries have to come back.
        let nested = FileManager.default.temporaryDirectory
            .appendingPathComponent("nested-" + name)
        try? body.write(to: nested, atomically: true, encoding: .utf8)
        defer { try? FileManager.default.removeItem(at: nested) }
        try? bridge.exec(
            "upload",
            ["channelId": channelID, "path": "/files-check-dir/" + name, "local": nested.path]
        )
        Thread.sleep(forTimeInterval: 1.0)

        try? bridge.exec("list_files", ["channelId": channelID, "path": "/files-check-dir/"])
        // Poll while waiting: the events are queued, not pushed.
        for _ in 0..<40 {
            Thread.sleep(forTimeInterval: 0.1)
            for fields in bridge.pollEvents() {
                let event = CoreEvent(fields: fields)
                if event.type.hasPrefix("file") {
                    print("event: \(event.type) count=\(event.int("count")) path=\(event.string("path"))")
                }
            }
        }

        var inDirectory: [FileEntry] = []
        if let raw = bridge.snapshotJSON(),
           let decoded = try? JSONDecoder().decode(Snapshot.self, from: Data(raw.utf8)) {
            inDirectory = decoded.files.filter { $0.channelId == channelID }
        }
        print("in the directory: \(inDirectory.count) entries")
        for entry in inDirectory.prefix(3) {
            print("  \(entry.path)")
        }

        // 6. Download it back.
        let back = FileManager.default.temporaryDirectory.appendingPathComponent("back-" + name)
        defer { try? FileManager.default.removeItem(at: back) }
        try? bridge.exec(
            "download",
            ["channelId": channelID, "path": file.path, "local": back.path]
        )
        let downloadDeadline = Date().addingTimeInterval(seconds)
        while Date() < downloadDeadline {
            for _ in bridge.pollEvents() {}
            if let text = try? String(contentsOf: back, encoding: .utf8), text == body {
                print("downloaded and intact")
                ok = true
                break
            }
            Thread.sleep(forTimeInterval: 0.1)
        }

        print("verdict: \(ok ? "ok" : "the download never arrived")")
        return ok
    }
}
