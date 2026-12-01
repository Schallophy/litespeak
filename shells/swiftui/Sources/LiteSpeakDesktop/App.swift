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
        // The title bar is hidden so the window's content can be laid out from
        // the very top. `SessionView` draws the strip itself: one bar across the
        // whole width, with the columns starting below it. The system still
        // draws the traffic lights over that strip.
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

        // The window does not exist yet when this callback runs — SwiftUI
        // creates it a little later — so the configuration waits for the next
        // turn of the run loop, by which time it is there.
        DispatchQueue.main.async { [weak self] in
            self?.configureWindow()
        }
    }

    /// The window's content is laid out from the very top, so the strip at the
    /// top of the window is `SessionView`'s own, not the system's title bar.
    ///
    /// **The title bar is made transparent** so nothing of the system's own is
    /// drawn behind that strip: the traffic lights stay, but the title text and
    /// the bar's material do not, and the strip's background is ours to paint.
    private func configureWindow() {
        guard let window = NSApp.windows.first else { return }
        window.titlebarAppearsTransparent = true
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
