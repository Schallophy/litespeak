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

        // Materials and vibrancy resolve against the app appearance, not the
        // window's, so setting only the window left the inspector drawing a
        // light material under dark text. `NSApp` exists once the application
        // object has been created, which has not happened yet in `init`.
        if let app = NSApplication.shared as NSApplication? {
            app.appearance = NSAppearance(named: .darkAqua)
        }

        let session = SessionModel(preview: true)
        session.loadPreview(snapshot: SampleData.session, messages: SampleData.messages)

        render(
            ConnectView().environmentObject(SessionModel(preview: true)),
            size: CGSize(width: 900, height: 620),
            to: directory.appendingPathComponent("connect.png")
        )

        // The form with the advanced fields open: the channel, the channel
        // password and the privilege key. They are hidden by default, so this
        // is the only shot that shows them.
        let advanced = SessionModel(preview: true)
        advanced.showsAdvancedConnectFields = true
        advanced.setSecret("secret", for: .channelPassword)
        render(
            ConnectView().environmentObject(advanced),
            size: CGSize(width: 900, height: 620),
            to: directory.appendingPathComponent("connect-advanced.png")
        )
        render(
            SessionView().environmentObject(session),
            size: CGSize(width: 1180, height: 720),
            to: directory.appendingPathComponent("session.png")
        )

        // The file panel on its own: it has the most layout of its own, and
        // the empty state is the one a user sees first.
        // The session with its title bar: the top strip is where the title,
        // the traffic lights and the toolbar are, and the plain render does
        // not show it at all.
        renderWithTitleBar(
            SessionView().environmentObject(session),
            size: CGSize(width: 1180, height: 720),
            to: directory.appendingPathComponent("session-window.png")
        )

        // The sidebar on its own: the member rows are read at a size where
        // the status marks can be told apart.
        render(
            SidebarView().environmentObject(session),
            size: CGSize(width: 420, height: 560),
            to: directory.appendingPathComponent("sidebar.png")
        )

        render(
            FilesPanel().environmentObject(session),
            size: CGSize(width: 620, height: 320),
            to: directory.appendingPathComponent("files.png")
        )

        // The details pane with a person selected: it is the state the window
        // is in most of the time, and the one with the most layout to get wrong.
        let details = SessionModel(preview: true)
        details.loadPreview(
            snapshot: SampleData.session,
            messages: SampleData.messages,
            selectedUserID: 7
        )
        render(
            SessionView().environmentObject(details),
            size: CGSize(width: 1180, height: 720),
            to: directory.appendingPathComponent("user-details.png")
        )

        // Nothing selected: the state a click on the sidebar's blank area leaves
        // behind. It is easy to get wrong (the details column falling back to
        // the current channel makes the click look inert), so it is rendered.
        let cleared = SessionModel(preview: true)
        cleared.loadPreview(snapshot: SampleData.session, messages: SampleData.messages)
        cleared.clearSelection()
        render(
            SessionView().environmentObject(cleared),
            size: CGSize(width: 1180, height: 720),
            to: directory.appendingPathComponent("nothing-selected.png")
        )

        let own = SessionModel(preview: true)
        own.loadPreview(
            snapshot: SampleData.session,
            messages: SampleData.messages,
            selectedUserID: 5
        )
        render(
            SessionView().environmentObject(own),
            size: CGSize(width: 1180, height: 720),
            to: directory.appendingPathComponent("self-details.png")
        )

        // The admin sheets are their own windows, so they are not in any of the
        // shots above. Rendering them keeps a broken form from shipping unseen.
        let sheetModel = SessionModel(preview: true)
        sheetModel.loadPreview(
            snapshot: SampleData.session,
            messages: SampleData.messages,
            selectedUserID: 7
        )
        guard let target = sheetModel.snapshot.user(7) else { return true }
        let sheets: [(String, AnyView)] = [
            ("sheet-moderate", AnyView(ModerateSheet(user: target).environmentObject(sheetModel))),
            ("sheet-move", AnyView(MoveClientSheet(user: target).environmentObject(sheetModel))),
            ("sheet-groups", AnyView(GroupSheet(user: target).environmentObject(sheetModel))),
            ("sheet-description", AnyView(DescriptionSheet(user: target).environmentObject(sheetModel))),
            ("sheet-channel-edit", AnyView(
                ChannelEditorSheet(
                    editing: sheetModel.snapshot.channel(14),
                    parent: nil
                ).environmentObject(sheetModel)
            )),
            ("sheet-channel-new", AnyView(
                ChannelEditorSheet(
                    editing: nil,
                    parent: sheetModel.snapshot.channel(14)
                ).environmentObject(sheetModel)
            )),
        ]
        for (name, sheet) in sheets {
            render(sheet, size: CGSize(width: 460, height: 420),
                   to: directory.appendingPathComponent("\(name).png"))
        }
        return true
    }

    /// Renders the view in a window that has a title bar, and captures the
    /// whole thing including it.
    ///
    /// The plain renderer draws the content area only, so the top strip of the
    /// window — where the title, the traffic lights and the toolbar live — is
    /// not in the picture at all. The theme frame is the view that holds the
    /// title bar, so capturing that is the way to see the top of the window.
    private static func renderWithTitleBar(
        _ view: some View,
        size: CGSize,
        to url: URL
    ) {
        let host = NSHostingView(rootView: view.frame(width: size.width, height: size.height))
        host.frame = CGRect(origin: .zero, size: size)
        host.appearance = NSAppearance(named: .darkAqua)
        host.wantsLayer = true
        host.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor

        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = .windowBackgroundColor
        // The same window setup the app does, so the picture shows the top of
        // the window as the user sees it rather than a plain titled window.
        // The title bar is left alone otherwise: on macOS 26 the system draws
        // it in Liquid Glass, and a background of our own would cover that.
        window.titleVisibility = .hidden
        window.title = ""
        window.contentView = host
        window.setFrame(CGRect(origin: .zero, size: size), display: false)

        RunLoop.main.run(until: Date().addingTimeInterval(0.4))
        host.layoutSubtreeIfNeeded()
        // The frame is the title bar plus the content; its bounds are the whole
        // window as the user sees it.
        guard let frame = host.superview,
              let rep = frame.bitmapImageRepForCachingDisplay(in: frame.bounds)
        else { return }
        frame.cacheDisplay(in: frame.bounds, to: rep)
        guard let data = rep.representation(using: .png, properties: [:]) else { return }
        try? data.write(to: url)
        FileHandle.standardError.write(Data("wrote \(url.lastPathComponent)\n".utf8))
    }

    private static func render(_ view: some View, size: CGSize, to url: URL) {
        let host = NSHostingView(rootView: view.frame(width: size.width, height: size.height))
        host.frame = CGRect(origin: .zero, size: size)
        host.appearance = NSAppearance(named: .darkAqua)

        // The hosting view is transparent; `cacheDisplay` copies the view's own
        // layer, not the window behind it. A full-window view like the session
        // fills every pixel and hides that, but a sheet is a padded form and the
        // transparent surround would come out white with white text on it.
        host.wantsLayer = true
        host.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor

        let window = NSWindow(
            contentRect: CGRect(origin: .zero, size: size),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        // Match the app: the views resolve semantic colours against the
        // appearance, and a light window would draw the inspector's material in
        // light mode while the text resolved dark.
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = .windowBackgroundColor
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
        { "id": 12, "name": "general", "topic": "Anything that is not a raid plan.", "subscribed": true, "maxClients": -1 },
        { "id": 14, "name": "ops", "topic": "Raid calls, comps and cooldowns.", "subscribed": true, "neededTalkPower": 25 },
        { "id": 15, "name": "raid", "parentId": 14, "topic": "", "subscribed": true },
        { "id": 16, "name": "music", "topic": "What is playing right now.", "subscribed": true },
        { "id": 17, "name": "afk", "topic": "", "subscribed": true, "hasPassword": true }
      ],
      "channelTree": [
        { "id": 12, "depth": 0 },
        { "id": 14, "depth": 0 },
        { "id": 15, "depth": 1 },
        { "id": 16, "depth": 0 },
        { "id": 17, "depth": 0 }
      ],
      "users": [
        { "id": 5, "nickname": "Schallophy", "channelId": 12, "uid": "crthEAZoqrPQA2pjLM/hJ/otzIE=",
          "serverGroups": [7], "channelGroup": 9, "databaseId": 1187,
          "signedBadges": [],
          "version": "3.6.3 [Stable]", "platform": "macOS",
          "connectedSince": __SINCE__, "created": 1690000000 },
        { "id": 6, "nickname": "MUTECZ", "channelId": 12, "inputMuted": true,
          "uid": "JJB0B2sIWxKff4cBSMpUWQ7I0+s=", "channelGroup": 10 },
        { "id": 7, "nickname": "Aurelia", "channelId": 12, "away": true,
          "awayMessage": "back at eight", "uid": "mFG63S8xYSjtebopvZ81kEQkdLY=",
          "description": "Runs the Tuesday raid. Pings before nine.",
          "serverGroups": [7], "channelGroup": 9, "isChannelCommander": true,
          "signedBadges": [
            "ceee2445-4fbf-4f06-9421-286f0f4e875a",
            "f22c22f1-8e2d-4d99-8de9-f352dc26ac5b",
            "64221fd1-706c-4bb2-ba55-996c39effa79"
          ],
          "version": "3.6.2 [Stable]", "platform": "Windows",
          "connectedSince": __SINCE__, "created": 1690000000 },
        { "id": 8, "nickname": "Kestrel", "channelId": 14, "uid": "TruMeirJ/19Nm2QY5US5H/9/Mtg=",
          "outputHardwareEnabled": false, "channelGroup": 10 }
      ],
      "files": [
        { "channelId": 12, "path": "/raid-night.log", "name": "raid-night.log",
          "size": 4821134, "isFile": true, "dateTime": 1690000000 },
        { "channelId": 12, "path": "/loot-table.csv", "name": "loot-table.csv",
          "size": 18422, "isFile": true, "dateTime": 1690000100 },
        { "channelId": 12, "path": "/old/", "name": "old",
          "size": 0, "isFile": false, "dateTime": 0 },
        { "channelId": 12, "path": "/screenshot.png", "name": "screenshot.png",
          "size": 812004, "isFile": true, "dateTime": 1690000200 }
      ],
      "serverGroups": [
        { "id": 6, "name": "Normal", "groupType": "regular", "iconId": 0 },
        { "id": 7, "name": "Server Admin", "groupType": "regular", "iconId": 300 }
      ],
      "channelGroups": [
        { "id": 9, "name": "Channel Admin", "groupType": "regular", "iconId": 100 },
        { "id": 10, "name": "Guest", "groupType": "regular", "iconId": 0 }
      ],
      "ownServerGroups": [ { "id": 7, "name": "Server Admin" } ],
      "whisperClients": [], "whisperChannels": [], "whisperGroups": []
    }
    """)

    static let messages: [ChatMessage] = [
        ChatMessage(sender: "Aurelia", senderId: 7, text: "Raid at nine, same comp as last week?", isMine: false, isPoke: false, receivedAt: Date(), timestamp: Date().addingTimeInterval(-3600)),
        ChatMessage(sender: "Kestrel", senderId: 8, text: "Works for me. I'll bring the healer.", isMine: false, isPoke: false, receivedAt: Date(), timestamp: Date().addingTimeInterval(-3500)),
        ChatMessage(sender: "Schallophy", senderId: 5, text: "I'll set up the channel before then.", isMine: true, isPoke: false, receivedAt: Date(), timestamp: Date().addingTimeInterval(-3400)),
        ChatMessage(sender: "Aurelia", senderId: 7, text: "poked you: check your whispers", isMine: false, isPoke: true, receivedAt: Date(), timestamp: Date().addingTimeInterval(-120))
    ]

    private static func decode(_ json: String) -> Snapshot {
        // "Online since" is relative to the moment of the render, so the sample
        // substitutes a real timestamp: a hard-coded one would read as "since
        // 2023" a year later, and `0` would hide the row entirely.
        let since = Int(Date().timeIntervalSince1970) - 3 * 3600 - 12 * 60
        let filled = json.replacingOccurrences(of: "__SINCE__", with: "\(since)")
        guard let snapshot = try? JSONDecoder().decode(Snapshot.self, from: Data(filled.utf8)) else {
            fatalError("the sample snapshot no longer decodes")
        }
        return snapshot
    }
}
