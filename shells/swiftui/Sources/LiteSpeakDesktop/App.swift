import AppKit
import SwiftUI

@main
struct LiteSpeakApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @StateObject private var model = SessionModel()

    init() {
        // Each diagnostic owns its own flag. They cannot be chained: the
        // smoke test reads the positional arguments, and a diagnostic that
        // claimed them first would leave it connecting to a nickname.
        if CommandLine.arguments.contains("--shoot") {
            // Capture the screen from inside the GUI session. The agent's
            // shell has no window-server connection, so it cannot take a
            // picture of the window even with the permission granted; a
            // process running in the GUI session can.
            DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + 6) {
                let task = Process()
                task.launchPath = "/usr/sbin/screencapture"
                task.arguments = ["-x", "-o", "\(NSHomeDirectory())/litespeak_shot.png"]
                try? task.run()
                task.waitUntilExit()
                exit(0)
            }
        }
        if CommandLine.arguments.contains("--files-check") {
            let ok = FilesCheck.run()
            exit(ok ? 0 : 1)
        }
        if CommandLine.arguments.contains("--connect-probe") {
            let ok = ConnectProbe.run()
            exit(ok ? 0 : 1)
        }
        if SnapshotRenderer.runIfRequested() || SmokeTest.runIfRequested() {
            exit(0)
        }
        if CommandLine.arguments.contains("--audio-check") {
            // A diagnostic must never fall through into the GUI: the app would
            // sit there with a window open and the caller would wait forever.
            let ok = AudioCheck.run()
            exit(ok ? 0 : 1)
        }

        // The poll loop starts here, not in a view's `.task`. A window does not
        // become visible until the session is unlocked and the app is frontmost,
        // and until then a `.task` never runs — so the connection would wait for
        // the user to look at it, which is exactly backwards for a voice client.
        let model = self.model
        Task { @MainActor in
            await model.runPollLoop()
        }
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(model)
                .frame(minWidth: 900, minHeight: 560)
        }
        .defaultSize(width: 1120, height: 720)
        // A hidden title bar is what lets the columns run up under the top of
        // the window. The traffic lights are drawn by the system over that
        // area, so the sidebar's header leaves room for them.
        .windowStyle(.hiddenTitleBar)
        .commands {
            CommandGroup(replacing: .newItem) {}

            CommandMenu("Connection") {
                Button("Connect…") { model.returnToConnectScreen() }
                    .keyboardShortcut("n", modifiers: [.command, .shift])
                    .disabled(!model.isConnectedToServer)

                Divider()

                Button(model.isMicrophoneMuted ? "Unmute Microphone" : "Mute Microphone") {
                    model.toggleMicrophone()
                }
                .keyboardShortcut("m", modifiers: [.command, .shift])
                .disabled(!model.isConnectedToServer)

                Button(model.isSpeakerMuted ? "Unmute Speaker" : "Mute Speaker") {
                    model.toggleSpeaker()
                }
                .keyboardShortcut("d", modifiers: [.command, .shift])
                .disabled(!model.isConnectedToServer)

                Divider()

                Button("Leave Server") { model.leave() }
                    .keyboardShortcut("w", modifiers: [.command, .shift])
                    .disabled(!model.isConnectedToServer)
            }

            CommandGroup(after: .appInfo) {
                Button("Copy Identity…") { model.copyIdentity() }
                    .disabled(model.identity == nil)
            }
        }

        Settings {
            SettingsView()
                .environmentObject(model)
        }
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        // `swift run` starts a bare executable rather than a bundle; without
        // this the window opens behind everything and the menu bar is unusable.
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
    }

    /// The window is configured here rather than through SwiftUI's scene
    /// modifiers, because two of them are macOS 15 and the app runs on macOS 14.
    ///
    /// **The title bar is transparent and the title is hidden.** The three
    /// columns are drawn by the app and the title bar by the system, so by
    /// default the top of the window is a band of its own with a separator
    /// under it. Letting the columns run up under it — with the sidebar's own
    /// header carrying the server's name next to the traffic lights — makes the
    /// top read as one continuous strip, which is what the official client
    /// shows.
    func applicationDidBecomeActive(_ notification: Notification) {
        configureWindow()
    }

    /// The window is configured here rather than through SwiftUI's scene
    /// modifiers, because two of them are macOS 15 and the app runs on macOS 14.
    ///
    /// **The title bar is a strip of its own.** The official client draws the
    /// traffic lights and the toolbar on a band across the top of the window,
    /// and puts the title *below* it, in the head of the left column. Making
    /// the title bar transparent instead would put the title next to the
    /// traffic lights, which is a different arrangement — and it leaves the
    /// columns running up under the lights.
    private func configureWindow() {
        guard let window = NSApp.windows.first else { return }
        // The title itself is drawn by the sidebar's header, so the system's
        // title area only carries the traffic lights and the toolbar.
        window.titleVisibility = .hidden
        window.title = ""
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }
}

private struct RootView: View {
    @EnvironmentObject private var model: SessionModel

    var body: some View {
        Group {
            switch model.phase {
            case .connect:
                ConnectView()
            case .session:
                SessionView()
            }
        }
        .tint(.litespeakAccent)
        .overlay(alignment: .top) {
            if let banner = model.banner {
                BannerView(banner: banner)
                    .padding(.top, 8)
                    .transition(.move(edge: .top).combined(with: .opacity))
            }
        }
        .animation(.snappy(duration: 0.2), value: model.banner?.id)
        .task {
            // Idempotent: the loop usually already runs, started from the app's
            // initializer so it does not depend on this view appearing.
            await model.runPollLoop()
        }
    }
}

private struct BannerView: View {
    let banner: Banner

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: banner.isError ? "exclamationmark.triangle.fill" : "info.circle.fill")
                .foregroundStyle(banner.isError ? .red : .secondary)
            Text(banner.text)
                .lineLimit(2)
            Button("Dismiss") {
                // The banner removes itself on a timer as well; this is for the
                // case where the user wants it gone now.
                NotificationCenter.default.post(name: .dismissBanner, object: banner.id)
            }
            .buttonStyle(.link)
        }
        .font(.callout)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(.separator, lineWidth: 1)
        )
        .shadow(radius: 12, y: 4)
    }
}

extension Notification.Name {
    static let dismissBanner = Notification.Name("LiteSpeak.dismissBanner")
    static let renameNickname = Notification.Name("LiteSpeak.renameNickname")
}
