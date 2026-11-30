import AppKit
import Foundation
import LiteSpeak
import Observation

/// Owns the one `Bridge`, the poll loop and everything the views mutate.
///
/// `Bridge` is not `Sendable`: the C handle may not be destroyed while another
/// thread is inside a call on it. Everything here therefore runs on the main
/// actor, and the poll loop hops back to it instead of touching the handle from a
/// background task.
@MainActor
final class SessionModel: ObservableObject {
    enum Phase {
        case connect
        case session
    }

    // MARK: Published state

    @Published private(set) var phase: Phase = .connect
    @Published private(set) var snapshot = Snapshot()
    @Published private(set) var messages: [ChatMessage] = []
    @Published private(set) var banner: Banner?
    @Published private(set) var connectionState: ConnectionState = .offline
    @Published private(set) var identity: String?
    @Published private(set) var unhandledEventTypes: [String] = []

    /// The channel the user is looking at. Defaults to the one they are in.
    @Published var selectedChannelID: Int64?
    /// What the user typed in the composer.
    @Published var draft = ""
    /// Channel the user asked to join, until the server confirms the move.
    @Published private(set) var pendingChannelID: Int64?
    /// A channel that needs a password before it can be joined.
    @Published var passwordPrompt: ChannelEntry?

    @Published var preferences: Preferences {
        didSet { preferences.save() }
    }

    enum ConnectionState: Equatable {
        case offline
        case connecting
        case connected
        case reconnecting
        case failed(String)

        var label: String {
            switch self {
            case .offline: return "Not connected"
            case .connecting: return "Connecting…"
            case .connected: return "Connected"
            case .reconnecting: return "Reconnecting…"
            case let .failed(reason): return reason
            }
        }
    }

    // MARK: Private state

    private var bridge: Bridge?
    private var pollTask: Task<Void, Never>?
    private var bannerTask: Task<Void, Never>?
    private var lastSnapshotJSON = ""
    private var identityCaptured = false
    private var hasEverConnected = false
    private var dismissObserver: NSObjectProtocol?
    /// Set when the address and nickname came from the command line, which means
    /// "connect now". Saved preferences only prefill the form.
    private var connectOnLaunch = false

    init(preview: Bool = false) {
        preferences = Preferences()
        identity = preview ? nil : IdentityStore.loadCached()

        // `swift run LiteSpeak 127.0.0.1:9987 name` pre-fills and connects; it is
        // a development convenience, not saved state.
        let arguments = CommandLine.arguments.dropFirst().filter { !$0.hasPrefix("-") }
        if !preview, arguments.count >= 2 {
            let address = arguments[arguments.startIndex]
            let nickname = arguments[arguments.index(after: arguments.startIndex)]
            preferences.address = address
            preferences.nickname = nickname
            connectOnLaunch = true
        }

        if preview {
            phase = .session
        }

        dismissObserver = NotificationCenter.default.addObserver(
            forName: .dismissBanner,
            object: nil,
            queue: .main
        ) { [weak self] note in
            guard let id = note.object as? UUID else { return }
            Task { @MainActor in
                if self?.banner?.id == id {
                    self?.banner = nil
                }
            }
        }
    }

    /// Fills the model with a fixed state so a view can be rendered offscreen.
    /// Only the snapshot renderer uses it; nothing here touches a bridge.
    func loadPreview(snapshot: Snapshot, messages: [ChatMessage]) {
        self.snapshot = snapshot
        self.messages = messages
        selectedChannelID = snapshot.ownChannelId
        connectionState = .connected
        phase = .session
    }

    deinit {
        if let dismissObserver {
            NotificationCenter.default.removeObserver(dismissObserver)
        }
        pollTask?.cancel()
        bannerTask?.cancel()
    }

    // MARK: Derived values

    var isConnectedToServer: Bool {
        phase == .session
    }

    var isOnline: Bool {
        snapshot.connected
    }

    var serverTitle: String {
        if !snapshot.server.name.isEmpty { return snapshot.server.name }
        return snapshot.connected ? "Connected" : "Connecting…"
    }

    var ownDisplayName: String {
        if !snapshot.nickname.isEmpty { return snapshot.nickname }
        return preferences.nickname
    }

    var isMicrophoneMuted: Bool {
        snapshot.inputMuted
    }

    var isSpeakerMuted: Bool {
        snapshot.outputMuted
    }

    var microphoneIsUsable: Bool {
        snapshot.inputHardwareEnabled
    }

    var speakerIsUsable: Bool {
        snapshot.outputHardwareEnabled
    }

    /// The channel currently selected for display: the user's choice, else the
    /// one they are in.
    var focusedChannel: ChannelEntry? {
        snapshot.channel(selectedChannelID ?? snapshot.ownChannelId)
    }

    var focusedMembers: [UserEntry] {
        let channelID = selectedChannelID ?? snapshot.ownChannelId
        let members = snapshot.members(of: channelID)

        if preferences.sortMembersByName {
            return members.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        }

        // Speaking first, then people who are not away, then by name. A member
        // list that reorders on every voice spike is unusable, so only the
        // speaking flag moves rows, and only while it is lit.
        return members.sorted { left, right in
            if left.talking != right.talking { return left.talking }
            if left.away != right.away { return !left.away }
            return left.name.localizedStandardCompare(right.name) == .orderedAscending
        }
    }

    var ownServerGroupNames: [String] {
        snapshot.ownServerGroups.map(\.name).sorted()
    }

    // MARK: Poll loop

    /// One loop for the whole app. It is started once by the root view and never
    /// duplicated, so a second window would not open a second stream of events.
    func runPollLoop() async {
        guard pollTask == nil else { return }

        // The Keychain read happens once, before the loop, so a locked login
        // keychain delays the first snapshot rather than the first frame. The
        // file copy already gave us something to connect with.
        if identity == nil, let stored = await IdentityStore.loadFromKeychain() {
            identity = stored
        }

        if connectOnLaunch, phase == .connect {
            connectOnLaunch = false
            connect()
        }

        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                guard let self else { return }
                self.tick()
                let interval: Duration = self.bridge == nil
                    ? .milliseconds(250)
                    : .milliseconds(40)
                try? await Task.sleep(for: interval)
            }
        }
    }

    private func tick() {
        guard let bridge else { return }

        if let raw = bridge.snapshotJSON(), raw != lastSnapshotJSON {
            lastSnapshotJSON = raw
            if let decoded = try? JSONDecoder().decode(Snapshot.self, from: Data(raw.utf8)) {
                apply(decoded)
            }
        }

        for fields in bridge.pollEvents() {
            apply(CoreEvent(fields: fields))
        }
    }

    private func apply(_ next: Snapshot) {
        let wasConnected = snapshot.connected
        let previousOwnChannel = snapshot.ownChannelId
        snapshot = next

        if next.connected && !wasConnected {
            hasEverConnected = true
            connectionState = .connected
        } else if !next.connected && wasConnected {
            connectionState = .reconnecting
        }

        // The first snapshot without an explicit channel selection follows the
        // client into whatever channel the server put it in.
        if selectedChannelID == nil {
            selectedChannelID = next.ownChannelId
        }

        // A pending join is done once the server moves us there.
        if let pending = pendingChannelID {
            if next.ownChannelId == pending {
                pendingChannelID = nil
                selectedChannelID = pending
            } else if previousOwnChannel != next.ownChannelId {
                // The server moved us somewhere else (a kick, a channel delete).
                // Drop the optimistic selection rather than lying about it.
                pendingChannelID = nil
            }
        }

        if next.identityReady && !identityCaptured,
           let value = bridge?.identity(), !value.isEmpty {
            identityCaptured = true
            if value != identity {
                identity = value
                IdentityStore.save(value)
            }
        }
    }

    private func apply(_ event: CoreEvent) {
        switch event.type {
        case "connected":
            hasEverConnected = true
            connectionState = .connected

        case "reconnecting":
            connectionState = .reconnecting
            show(Banner(text: "The connection dropped. Trying to reconnect…", isError: false))

        case "disconnected":
            let text = hasEverConnected
                ? "The connection closed."
                : "The server closed the connection before the handshake finished."
            closeSession(reason: text, isError: false)

        case "error":
            let message = event.string("message")
            let text = message.isEmpty ? "The session stopped." : message
            if event.bool("terminal") {
                closeSession(reason: text, isError: true)
            } else {
                show(Banner(text: text, isError: true))
            }

        case "command_error":
            let message = event.string("message")
            let permission = event.string("missing_permission")
            var text = message.isEmpty ? "The server rejected that command." : message
            if !permission.isEmpty {
                text += " Missing permission: \(permission)."
            }
            pendingChannelID = nil
            show(Banner(text: text, isError: true))

        case "text_message":
            let text = event.string("message")
            guard !text.isEmpty else { return }
            append(
                ChatMessage(
                    sender: event.string("from_name").isEmpty ? "Unknown" : event.string("from_name"),
                    senderId: event.int("from_id"),
                    text: text,
                    isMine: event.bool("from_self"),
                    isPoke: false,
                    receivedAt: Date(),
                    timestamp: eventTimestamp(event)
                )
            )

        case "poked":
            let message = event.string("message")
            append(
                ChatMessage(
                    sender: event.string("from_name").isEmpty ? "Someone" : event.string("from_name"),
                    senderId: event.int("from_id"),
                    text: message.isEmpty ? "poked you" : "poked you: \(message)",
                    isMine: false,
                    isPoke: true,
                    receivedAt: Date(),
                    timestamp: nil
                )
            )

        case "server_query_login_password":
            let password = event.string("password")
            guard !password.isEmpty else { return }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(password, forType: .string)
            show(Banner(text: "Server query password copied to the clipboard.", isError: false))

        case "":
            break

        default:
            // A newer core may emit kinds this build has no case for. Dropping
            // them silently is how a shipped feature goes quiet, so keep the
            // names for the About panel.
            if !unhandledEventTypes.contains(event.type) {
                unhandledEventTypes.append(event.type)
            }
        }
    }

    private func eventTimestamp(_ event: CoreEvent) -> Date? {
        let milliseconds = event.int64("timestamp_ms")
        if milliseconds > 0 {
            return Date(timeIntervalSince1970: Double(milliseconds) / 1000)
        }
        let seconds = event.int64("timestamp")
        if seconds > 0 {
            return Date(timeIntervalSince1970: Double(seconds))
        }
        return nil
    }

    private func append(_ message: ChatMessage) {
        messages.append(message)
        if messages.count > 500 {
            messages.removeFirst(messages.count - 500)
        }
    }

    // MARK: Commands

    func connect() {
        guard phase == .connect else { return }

        let address = preferences.address.trimmingCharacters(in: .whitespacesAndNewlines)
        let nickname = preferences.nickname.trimmingCharacters(in: .whitespacesAndNewlines)

        guard !address.isEmpty else {
            show(Banner(text: "Enter a server address first.", isError: true))
            return
        }
        guard !nickname.isEmpty else {
            show(Banner(text: "Enter a nickname first.", isError: true))
            return
        }

        let config = BridgeConfig(address: address, nickname: nickname, identity: identity)
        do {
            bridge = try Bridge(config: config)
        } catch {
            connectionState = .failed(describe(error))
            show(Banner(text: "Could not open the session. \(describe(error))", isError: true))
            return
        }

        preferences.address = address
        preferences.nickname = nickname
        preferences.rememberRecent(address: address, nickname: nickname)

        snapshot = Snapshot()
        messages = []
        pendingChannelID = nil
        selectedChannelID = nil
        hasEverConnected = false
        identityCaptured = false
        lastSnapshotJSON = ""
        draft = ""
        connectionState = .connecting
        phase = .session
    }

    /// Drops the current connection but keeps the form filled in.
    func leave() {
        bridge?.disconnect()
        bridge = nil
        phase = .connect
        snapshot = Snapshot()
        messages = []
        selectedChannelID = nil
        pendingChannelID = nil
        hasEverConnected = false
        identityCaptured = false
        lastSnapshotJSON = ""
        draft = ""
        connectionState = .offline
    }

    func returnToConnectScreen() {
        leave()
    }

    func join(_ channel: ChannelEntry, password: String? = nil) {
        guard let bridge else { return }

        if channel.hasPassword, password == nil {
            passwordPrompt = channel
            return
        }

        var arguments: [String: Any] = ["channelId": channel.id]
        if let password, !password.isEmpty {
            arguments["password"] = password
        }

        do {
            try bridge.exec("join_channel", arguments)
            pendingChannelID = channel.id
            selectedChannelID = channel.id
        } catch {
            pendingChannelID = nil
            show(Banner(text: describe(error), isError: true))
        }
    }

    func send() {
        guard let bridge else { return }
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }

        do {
            try bridge.exec("send_text", ["target": "channel", "message": text])
            draft = ""
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    func toggleMicrophone() {
        guard let bridge else { return }
        do {
            try bridge.exec("set_input_muted", ["muted": !snapshot.inputMuted])
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    func toggleSpeaker() {
        guard let bridge else { return }
        do {
            try bridge.exec("set_output_muted", ["muted": !snapshot.outputMuted])
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    func setAway(_ away: Bool, message: String = "") {
        guard let bridge else { return }
        do {
            try bridge.exec("set_away", ["away": away, "message": message])
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    func setNickname(_ nickname: String) {
        guard let bridge else { return }
        let trimmed = nickname.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        do {
            try bridge.exec("set_nickname", ["nickname": trimmed])
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    func setMicGain(_ gain: Double) {
        guard let bridge else { return }
        do {
            try bridge.exec("set_mic_gain", ["gain": gain])
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    func copyServerAddress() {
        let text = preferences.address
        guard !text.isEmpty else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        show(Banner(text: "Server address copied.", isError: false))
    }

    func copyIdentity() {
        guard let identity else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(identity, forType: .string)
        show(Banner(text: "Identity copied. Keep it private — it is your key.", isError: false))
    }

    // MARK: Helpers

    private func closeSession(reason: String, isError: Bool) {
        bridge = nil
        phase = .connect
        snapshot = Snapshot()
        messages = []
        selectedChannelID = nil
        pendingChannelID = nil
        hasEverConnected = false
        identityCaptured = false
        lastSnapshotJSON = ""
        draft = ""
        connectionState = isError ? .failed(reason) : .offline
        show(Banner(text: reason, isError: isError))
    }

    private func show(_ banner: Banner) {
        self.banner = banner
        bannerTask?.cancel()
        bannerTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(6))
            guard !Task.isCancelled else { return }
            if self?.banner?.id == banner.id {
                self?.banner = nil
            }
        }
    }

    private func describe(_ error: Error) -> String {
        if let bridgeError = error as? BridgeError {
            return bridgeError.description
        }
        return error.localizedDescription
    }
}
