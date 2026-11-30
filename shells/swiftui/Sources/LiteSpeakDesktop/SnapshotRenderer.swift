import AppKit
import Foundation
import SwiftUI

/// Draws the two screens to PNG without opening a window.
///
///     swift run LiteSpeakDesktop --render-shots ./shots
///
/// `screencapture` returns a black frame when the display is asleep or the
/// session is locked, and `ImageRenderer` refuses container views such as
/// `NavigationSplitView`. Hosting the real view in an offscreen window and
/// caching its display draws exactly what the window draws, so the layout can be
/// reviewed from a terminal.
@MainActor
enum SnapshotRenderer {
    static func runIfRequested() -> Bool {
        let arguments = CommandLine.arguments
        guard let flag = arguments.firstIndex(of: "--render-shots"),
              arguments.index(after: flag) < arguments.endIndex
        else { return false }

        let directory = URL(fileURLWithPath: arguments[arguments.index(after: flag)])
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)

        let session = SessionModel(preview: true)
        session.loadPreview(snapshot: SampleData.session, messages: SampleData.messages)

        render(
            ConnectView().environmentObject(SessionModel(preview: true)),
            size: CGSize(width: 900, height: 620),
            to: directory.appendingPathComponent("connect.png")
        )
        render(
            SessionView().environmentObject(session),
            size: CGSize(width: 1120, height: 720),
            to: directory.appendingPathComponent("session.png")
        )
        return true
    }

    private static func render(_ view: some View, size: CGSize, to url: URL) {
        let host = NSHostingView(rootView: view.frame(width: size.width, height: size.height))
        host.frame = CGRect(origin: .zero, size: size)

        let window = NSWindow(
            contentRect: CGRect(origin: .zero, size: size),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.contentView = host
        window.setFrame(CGRect(origin: .zero, size: size), display: false)
        host.layoutSubtreeIfNeeded()

        // A second layout pass after the hosting view has measured its content;
        // without it the first frame draws the pre-layout sizes.
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        host.layoutSubtreeIfNeeded()

        guard let rep = host.bitmapImageRepForCachingDisplay(in: host.bounds) else {
            FileHandle.standardError.write(Data("could not allocate a bitmap\n".utf8))
            return
        }
        host.cacheDisplay(in: host.bounds, to: rep)

        guard let png = rep.representation(using: .png, properties: [:]) else {
            FileHandle.standardError.write(Data("could not encode \(url.lastPathComponent)\n".utf8))
            return
        }
        try? png.write(to: url)
        print("wrote \(url.path)")
    }
}

/// A server that looks like a small guild, for the renderer only.
///
/// The sample is JSON rather than hand-built structs, so it goes through the
/// same decoder the live snapshot uses and a working render also proves the
/// decoding.
private enum SampleData {
    static let session: Snapshot = decode("""
    {
      "rev": 12,
      "connected": true,
      "identityReady": true,
      "ownClientId": 5,
      "ownChannelId": 12,
      "nickname": "Schallophy",
      "server": {
        "name": "Night Shift", "version": "3.13.9", "platform": "Linux",
        "clientsOnline": 4, "maxClients": 32
      },
      "network": { "rttMs": 18, "rttDevMs": 3, "measured": true },
      "channels": [
        { "id": 12, "name": "general", "topic": "Anything that is not a raid plan.", "subscribed": true },
        { "id": 14, "name": "ops", "topic": "Raid calls, comps and cooldowns.", "subscribed": true },
        { "id": 15, "name": "raid", "topic": "", "subscribed": true },
        { "id": 16, "name": "music", "topic": "What is playing right now.", "subscribed": true },
        { "id": 17, "name": "afk", "topic": "", "subscribed": true }
      ],
      "channelTree": [
        { "id": 12, "depth": 0 },
        { "id": 14, "depth": 0 },
        { "id": 15, "depth": 1 },
        { "id": 16, "depth": 0 },
        { "id": 17, "depth": 0 }
      ],
      "users": [
        { "id": 5, "nickname": "Schallophy", "channelId": 12 },
        { "id": 6, "nickname": "MUTECZ", "channelId": 12, "inputMuted": true },
        { "id": 7, "nickname": "Aurelia", "channelId": 12, "away": true, "awayMessage": "back at eight" },
        { "id": 8, "nickname": "Kestrel", "channelId": 14 }
      ],
      "serverGroups": [
        { "id": 6, "name": "Normal" },
        { "id": 7, "name": "Server Admin" }
      ],
      "ownServerGroups": [ { "id": 7, "name": "Server Admin" } ]
    }
    """)

    static let messages: [ChatMessage] = [
        ChatMessage(sender: "Aurelia", senderId: 7, text: "Raid at nine, same comp as last week?", isMine: false, isPoke: false, receivedAt: Date(), timestamp: Date().addingTimeInterval(-3600)),
        ChatMessage(sender: "Kestrel", senderId: 8, text: "Works for me. I'll bring the healer.", isMine: false, isPoke: false, receivedAt: Date(), timestamp: Date().addingTimeInterval(-3500)),
        ChatMessage(sender: "Schallophy", senderId: 5, text: "I'll set up the channel before then.", isMine: true, isPoke: false, receivedAt: Date(), timestamp: Date().addingTimeInterval(-3400)),
        ChatMessage(sender: "Aurelia", senderId: 7, text: "poked you: check your whispers", isMine: false, isPoke: true, receivedAt: Date(), timestamp: Date().addingTimeInterval(-120))
    ]

    private static func decode(_ json: String) -> Snapshot {
        guard let snapshot = try? JSONDecoder().decode(Snapshot.self, from: Data(json.utf8)) else {
            fatalError("the sample snapshot no longer decodes")
        }
        return snapshot
    }
}
