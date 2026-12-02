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

    /// How much of the last window of playback the core could not supply.
    ///
    /// This is the client's own answer to "is audio arriving", independent of
    /// what the server thinks: the render callback asks for samples, and this
    /// is the share it did not get. A packet lost in the network, one that
    /// arrived too late for the jitter buffer, and one the buffer refused all
    /// end here, because from the device's side they are the same thing.
    ///
    /// Measured over a rolling window rather than since connect, so a bad
    /// minute early in a call does not mark the rest of it.
    @Published private(set) var playbackStarvation: Double = 0

    /// The window `playbackStarvation` is measured over.
    private var starvationWindow = (rendered: 0, starved: 0)
    private var lastStarvationSample = Date.distantPast
    /// When the server was last asked for its view of this connection.
    private var lastNetworkRequest = Date.distantPast

    /// The secrets the connect form collected, keyed by kind.
    ///
    /// Published because the form binds to them, and because the Keychain read
    /// finishes after the form is already on screen. They are held in memory for
    /// the session and written back to the Keychain, never to `UserDefaults`.
    @Published private(set) var secrets: [SecretStore.Kind: String] = [:]

    /// Whether the advanced fields are showing.
    @Published var showsAdvancedConnectFields = false

    /// The channel whose files are on screen, and the directory within it.
    ///
    /// `nil` for the channel means the panel follows the client: the files of
    /// whatever channel the client is in. A channel that was picked explicitly
    /// stays picked, because somebody browsing a channel does not want the list
    /// to change under them when they move.
    @Published private(set) var filesChannelID: Int64?
    @Published private(set) var filesPath = "/"
    /// Whether a file list is on its way.
    @Published private(set) var isListingFiles = false
    /// The transfers in flight, newest last.
    @Published private(set) var transfers: [Transfer] = []
    /// Why the microphone is not capturing, if it is not. Published because the
    /// permission answer arrives on a system callback, long after the session
    /// started, and the toolbar has to redraw when it does.
    @Published private(set) var microphoneProblem: String?

    /// The channel the user is looking at. Defaults to the one they are in.
    @Published var selectedChannelID: Int64?
    /// The person the details pane is showing. Selecting a channel clears it,
    /// because the pane answers one question at a time.
    @Published private(set) var selectedUserID: Int?
    /// Private conversations, keyed by client id. A direct message or a poke
    /// lands here instead of the channel transcript, the way the Android shell
    /// keeps it out of the public log.
    @Published private(set) var privateConversations: [Int: [ChatMessage]] = [:]
    /// Which private conversation the detail column is showing, if any.
    @Published private(set) var openConversationWith: Int?
    /// Per-person playback volume, keyed by UID so it survives a reconnect and a
    /// nickname change. This is local state: the server has no say in it.
    @Published private(set) var userVolumes: [String: Double] = [:]
    /// What the user typed in the composer.
    @Published var draft = ""
    /// Bumped whenever something outside the composer is clicked.
    ///
    /// The composer's focus lives in the view, but the clicks that should take
    /// it away happen in the other two columns — a channel row, a person, the
    /// blank space under them. Those views cannot reach a `@FocusState` in a
    /// sibling, so the model carries the signal instead: they bump this, and the
    /// composer drops focus when it changes.
    @Published var focusResignRequest = 0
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

    /// Capture and playback. Owned here rather than by a view so audio keeps
    /// running when the window is closed or the details pane is collapsed.
    let audio = AudioEngine()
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
        } else {
            // The form is the first thing on screen, so the stored passwords
            // have to be in place before it is drawn — otherwise the fields
            // come up empty and the user retypes what they already saved.
            loadSecrets(for: preferences.address)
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
    func loadPreview(snapshot: Snapshot, messages: [ChatMessage], selectedUserID: Int? = nil) {
        self.snapshot = snapshot
        self.messages = messages
        selectedChannelID = snapshot.ownChannelId
        self.selectedUserID = selectedUserID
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

    /// Your own entry in the member list.
    ///
    /// The bottom-left of the sidebar wears the same status mark as a member
    /// row, so it needs the same data — and the mark has to come from the same
    /// entry, or the two can disagree about whether you are muted.
    var ownUser: UserEntry? {
        snapshot.user(snapshot.ownClientId)
    }

    var isMicrophoneMuted: Bool {
        snapshot.inputMuted
    }

    var isSpeakerMuted: Bool {
        snapshot.outputMuted
    }

    /// Refreshes `microphoneProblem` from the engine.
    ///
    /// Kept as a copy rather than a computed property so SwiftUI has something
    /// to observe: the engine is not `@Published`, and a capture failure lands
    /// asynchronously.
    private func syncMicrophoneProblem() {
        if microphoneProblem != audio.captureError {
            microphoneProblem = audio.captureError
        }
    }

    var microphoneIsUsable: Bool {
        snapshot.inputHardwareEnabled
    }

    var speakerIsUsable: Bool {
        snapshot.outputHardwareEnabled
    }

    /// The channel currently selected for display: the user's choice, else the
    /// one they are in.
    ///
    /// A cleared selection is *not* the same as "the channel I am in": clicking
    /// blank space is a request to see nothing, and falling back to the current
    /// channel would make that click look like it did nothing.
    var focusedChannel: ChannelEntry? {
        snapshot.channel(selectedChannelID)
    }

    /// The channel the chat column is about, which *does* fall back to the one
    /// you are in — an empty transcript has to say where messages would appear.
    var conversationChannel: ChannelEntry? {
        snapshot.channel(selectedChannelID ?? snapshot.ownChannelId)
    }

    /// The people in one channel, in the order the member list draws them.
    ///
    /// The snapshot's own order is the server's, which is arbitrary. Speaking
    /// first, then people who are not away, then by name — a list that reorders
    /// on every voice spike is unusable, so only the speaking flag moves rows and
    /// only while it is lit. The preference switches to a plain name sort for
    /// people who would rather the rows never move at all.
    func members(of channelId: Int64) -> [UserEntry] {
        let members = snapshot.members(of: channelId)
        if preferences.sortMembersByName {
            return members.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        }
        return members.sorted { left, right in
            if left.talking != right.talking { return left.talking }
            if left.away != right.away { return !left.away }
            return left.name.localizedStandardCompare(right.name) == .orderedAscending
        }
    }

    /// The person the details pane shows, resolved fresh from the snapshot so a
    /// rename or a mute is reflected without a second copy of the row.
    var selectedUser: UserEntry? {
        snapshot.user(selectedUserID)
    }

    var openConversationPeer: UserEntry? {
        snapshot.user(openConversationWith)
    }

    /// Messages for the detail column: the open private conversation when there
    /// is one, otherwise the channel the user is looking at.
    var visibleMessages: [ChatMessage] {
        if let peer = openConversationWith {
            return privateConversations[peer] ?? []
        }
        return messages
    }

    // MARK: Poll loop

    /// One loop for the whole app. It is started once by the root view and never
    /// duplicated, so a second window would not open a second stream of events.
    func runPollLoop() async {
        guard pollTask == nil else { return }

        // The Keychain read happens once, before the loop and with a deadline.
        // It must not be unbounded: a locked login keychain blocks the query
        // until somebody unlocks it, and awaiting that would leave the app on
        // the connect screen with no way to tell why.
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

        // The microphone prompt is answered on a system callback, so the
        // engine cannot start capture from where it asked. Retry here, once the
        // answer is in. Playback is already running and must not be restarted.
        if audio.permissionResolved {
            audio.acknowledgePermission()
            audio.startCaptureIfPossible()
            syncMicrophoneProblem()
        }

        if let raw = bridge.snapshotJSON(), raw != lastSnapshotJSON {
            lastSnapshotJSON = raw
            if let decoded = try? JSONDecoder().decode(Snapshot.self, from: Data(raw.utf8)) {
                apply(decoded)
            }
        }

        for fields in bridge.pollEvents() {
            apply(CoreEvent(fields: fields))
        }

        samplePlaybackHealth()
        requestNetworkStats()
    }

    /// Asks the server for its own counters, once a second.
    ///
    /// The reply is the only place the outgoing loss direction comes from: a
    /// client can query another client's split, but the protocol has no request
    /// for its own. Without this the sheet would show a clean line forever.
    private func requestNetworkStats() {
        guard bridge != nil else { return }
        let now = Date()
        guard now.timeIntervalSince(lastNetworkRequest) >= 1 else { return }
        lastNetworkRequest = now
        try? bridge?.exec("server_connection_info")
    }

    /// Turns the engine's counters into a loss percentage, once a second.
    ///
    /// The counters are cumulative, so the percentage has to come from the
    /// difference between two readings. Sampling at 1 Hz keeps it cheap and
    /// still reacts fast enough to be useful while listening.
    private func samplePlaybackHealth() {
        guard audio.isRunning else {
            playbackStarvation = 0
            starvationWindow = (0, 0)
            lastStarvationSample = .distantPast
            return
        }
        let now = Date()
        guard now.timeIntervalSince(lastStarvationSample) >= 1 else { return }
        lastStarvationSample = now

        let rendered = audio.renderedSamples
        let starved = audio.starvedSamples
        let renderedDelta = rendered - starvationWindow.rendered
        let starvedDelta = starved - starvationWindow.starved
        starvationWindow = (rendered, starved)

        // The first sample has nothing to compare against.
        guard renderedDelta > 0 else { return }
        playbackStarvation = Double(starvedDelta) / Double(renderedDelta)
    }

    private func apply(_ next: Snapshot) {
        let wasConnected = snapshot.connected
        let previousOwnChannel = snapshot.ownChannelId
        snapshot = next

        // The button already goes to the server, which records the flag for the
        // snapshot; the audio has to be dropped here, because the core's
        // playback queue keeps filling either way.
        audio.isOutputMuted = next.outputMuted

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

        case "file_list":
            isListingFiles = false

        case "file_list_finished":
            isListingFiles = false

        case "transfer_started":
            let name = event.string("name")
            let direction = Transfer.Direction(rawValue: event.string("direction")) ?? .download
            record(Transfer(name: name, direction: direction, total: event.int64("total")))

        case "transfer_progress":
            let name = event.string("name")
            let direction = Transfer.Direction(rawValue: event.string("direction")) ?? .download
            if let index = transfers.lastIndex(where: {
                $0.name == name && $0.direction == direction
            }) {
                transfers[index].done = event.int64("done")
                transfers[index].total = event.int64("total")
            }

        case "transfer_done":
            let name = event.string("name")
            let direction = Transfer.Direction(rawValue: event.string("direction")) ?? .download
            if let index = transfers.lastIndex(where: {
                $0.name == name && $0.direction == direction
            }) {
                transfers[index].done = event.int64("total")
                transfers[index].total = event.int64("total")
            }
            // The list on the server changed, so it is stale now.
            listFiles()

        case "transfer_error":
            let name = event.string("name")
            let direction = Transfer.Direction(rawValue: event.string("direction")) ?? .download
            failTransfer(named: name, direction: direction, message: event.string("message"))

        case "text_message":
            let text = event.string("message")
            guard !text.isEmpty else { return }
            let line = ChatMessage(
                sender: event.string("from_name").isEmpty ? "Unknown" : event.string("from_name"),
                senderId: event.int("from_id"),
                text: text,
                isMine: event.bool("from_self"),
                isPoke: false,
                receivedAt: Date(),
                timestamp: eventTimestamp(event)
            )
            // A direct message is a conversation, not a channel line.
            switch ChatRouter.destination(
                target: event.string("target"),
                fromId: event.int("from_id"),
                toId: event.int("to_id"),
                ownId: snapshot.ownClientId
            ) {
            case .channel:
                append(line)
            case let .direct(peer):
                appendPrivate(line, peer: peer)
            case .dropped:
                break
            }

        case "poked":
            let message = event.string("message")
            let fromId = event.int("from_id")
            appendPrivate(
                ChatMessage(
                    sender: event.string("from_name").isEmpty ? "Someone" : event.string("from_name"),
                    senderId: fromId,
                    text: message.isEmpty ? "poked you" : "poked you: \(message)",
                    isMine: false,
                    isPoke: true,
                    receivedAt: Date(),
                    timestamp: nil
                ),
                peer: fromId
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

    private func appendPrivate(_ message: ChatMessage, peer: Int) {
        var conversation = privateConversations[peer] ?? []
        conversation.append(message)
        if conversation.count > 200 {
            conversation.removeFirst(conversation.count - 200)
        }
        privateConversations[peer] = conversation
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

        // The password unlocks the server, the channel password unlocks the
        // channel inside it. They are separate fields because a server can
        // require either, both or neither — and because one of them is the
        // reason a connection fails, so they cannot be guessed from each other.
        let config = BridgeConfig(
            address: address,
            nickname: nickname,
            identity: identity,
            password: trimmed(secrets[.serverPassword]),
            channel: trimmed(preferences.channel),
            channelPassword: trimmed(secrets[.channelPassword]),
            token: trimmed(secrets[.privilegeKey])
        )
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

        // The secrets are stored per address, so switching servers brings its
        // own password with it rather than leaking one server's password to
        // another.
        for (kind, value) in secrets {
            guard let text = trimmed(value) else {
                SecretStore.delete(kind: kind, address: address)
                continue
            }
            SecretStore.save(text, kind: kind, address: address)
        }

        snapshot = Snapshot()
        messages = []
        pendingChannelID = nil
        selectedChannelID = nil
        selectedUserID = nil
        openConversationWith = nil
        privateConversations = [:]
        hasEverConnected = false
        identityCaptured = false
        lastSnapshotJSON = ""
        draft = ""
        connectionState = .connecting
        phase = .session

        // Capture and playback start with the session, not with a view
        // appearing: a voice client that only sends audio while its window is
        // open is broken in a way that is easy to miss.
        audio.micGain = Float(preferences.micGain)
        startAudio()
    }

    /// Starts playback and capture, reporting only what stops the user hearing.
    ///
    /// A capture failure is not a session failure: a headset without a
    /// microphone still receives. It goes to the details pane's microphone row
    /// instead of a banner, and the permission prompt is silent because the
    /// answer has not arrived yet.
    private func startAudio() {
        guard let bridge else { return }
        audio.start(bridge: bridge)
        if let error = audio.lastError {
            show(Banner(text: error, isError: true))
        }
        syncMicrophoneProblem()
    }

    /// Drops the current connection but keeps the form filled in.
    func leave() {
        audio.stop()
        bridge?.disconnect()
        bridge = nil
        phase = .connect
        snapshot = Snapshot()
        messages = []
        selectedChannelID = nil
        selectedUserID = nil
        openConversationWith = nil
        privateConversations = [:]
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

    func selectUser(_ id: Int?) {
        selectedUserID = id
        openConversationWith = nil
        focusResignRequest += 1
    }

    /// Picking a channel is also "stop showing that person": the details pane
    /// answers one question at a time, and a channel row that leaves a person's
    /// details on screen reads as a bug.
    ///
    /// This lives here rather than in a view modifier because the sidebar no
    /// longer has a `List(selection:)` to react to — it draws its own rows so a
    /// selected channel does not highlight every member under it.
    func selectChannel(_ id: Int64) {
        selectedChannelID = id
        selectedUserID = nil
        openConversationWith = nil
        focusResignRequest += 1
    }

    /// Clears both selections, so the details column falls back to the empty
    /// state. Bound to a click on the sidebar's blank area.
    func clearSelection() {
        selectedChannelID = nil
        selectedUserID = nil
        openConversationWith = nil
        focusResignRequest += 1
    }

    /// Asks the composer to give up keyboard focus, without changing what is
    /// selected. Used by clicks on empty space, which should not select anything
    /// but should still take the focus away from the message field.
    func resignComposerFocus() {
        focusResignRequest += 1
    }

    func clearUserSelection() {
        selectedUserID = nil
        openConversationWith = nil
        focusResignRequest += 1
    }

    func userVolume(clientId: Int) -> Double {
        guard let uid = snapshot.user(clientId)?.uid, !uid.isEmpty else { return 1.0 }
        return userVolumes[uid] ?? 1.0
    }

    func setUserVolume(clientId: Int, volume: Float) {
        guard let uid = snapshot.user(clientId)?.uid, !uid.isEmpty else { return }
        userVolumes[uid] = Double(volume)
        guard let bridge else { return }
        do {
            try bridge.exec("set_user_volume", ["clientId": clientId, "volume": volume])
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    func poke(clientId: Int, message: String) {
        guard let bridge else { return }
        let trimmed = message.trimmingCharacters(in: .whitespacesAndNewlines)
        var arguments: [String: Any] = ["clientId": clientId]
        // The server sends "poked you" when the message is empty, which is the
        // ordinary poke; only a non-empty message is worth carrying.
        if !trimmed.isEmpty {
            arguments["message"] = trimmed
        }
        do {
            try bridge.exec("poke", arguments)
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    /// Opens the private transcript for one person and makes them the selection,
    /// so the detail column and the inspector agree.
    func startPrivateConversation(with user: UserEntry) {
        selectedUserID = user.id
        openConversationWith = user.id
    }

    func closePrivateConversation() {
        openConversationWith = nil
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

    // MARK: - Files

    /// The channel whose files are shown.
    ///
    /// A channel picked explicitly wins; otherwise the panel follows the
    /// client. The files of a channel nobody is in are still reachable, which
    /// is what a picked channel is for.
    var visibleFilesChannelID: Int64? {
        filesChannelID ?? snapshot.ownChannelId
    }

    /// The files of the visible channel, at the visible path.
    ///
    /// The server answers a listing with the entries of *that* directory, so
    /// there is nothing to filter: the entries that are in the snapshot for
    /// this channel are the ones that were listed.
    ///
    /// The core keeps one list per channel and replaces it when the channel is
    /// listed again, so a channel that was listed at `/` and then at `/docs`
    /// holds the second listing. The path is not part of the entry, because
    /// the server sends the directory it listed rather than the path of each
    /// entry in it.
    var visibleFiles: [FileEntry] {
        guard let channelID = visibleFilesChannelID else { return [] }
        return snapshot.files
            .filter { $0.channelId == channelID }
            .sorted { lhs, rhs in
                if lhs.isFile != rhs.isFile { return !lhs.isFile }
                return lhs.name.lowercased() < rhs.name.lowercased()
            }
    }

    /// Whether the user may upload into the visible channel.
    ///
    /// Zero means the core has not asked yet. That is not a denial, so the
    /// action stays available until the server says otherwise.
    var canUploadFiles: Bool {
        guard let channelID = visibleFilesChannelID else { return false }
        let hints = snapshot.channel(channelID)?.permissionHints ?? 0
        return hints == 0 || (hints & 64) != 0
    }

    /// Whether the user may download from the visible channel.
    var canDownloadFiles: Bool {
        guard let channelID = visibleFilesChannelID else { return false }
        let hints = snapshot.channel(channelID)?.permissionHints ?? 0
        return hints == 0 || (hints & 128) != 0
    }

    /// Asks the server for the files of a channel.
    func listFiles(channelID: Int64? = nil, path: String? = nil) {
        guard let bridge else { return }
        let target = channelID ?? visibleFilesChannelID
        guard let target else { return }
        let directory = path ?? filesPath

        var arguments: [String: Any] = ["channelId": target]
        if !directory.isEmpty, directory != "/" {
            arguments["path"] = directory
        }

        isListingFiles = true
        do {
            try bridge.exec("list_files", arguments)
            filesChannelID = target
            filesPath = directory
        } catch {
            isListingFiles = false
            show(Banner(text: describe(error), isError: true))
        }
    }

    /// Opens a directory in the file list.
    func openDirectory(_ entry: FileEntry) {
        guard !entry.isFile else { return }
        listFiles(channelID: entry.channelId, path: entry.directoryPath)
    }

    /// Goes one level up in the file list.
    ///
    /// The root is `/`, and it is its own parent: going up from it stays
    /// there.
    func goUpInFiles() {
        var path = filesPath
        while path.hasSuffix("/"), path.count > 1 {
            path.removeLast()
        }
        if let slash = path.lastIndex(of: "/") {
            path = String(path[path.startIndex..<slash])
            if path.isEmpty { path = "/" }
        } else {
            path = "/"
        }
        listFiles(path: path)
    }

    /// Downloads a file into the downloads folder.
    func download(_ entry: FileEntry, password: String? = nil) {
        guard let bridge else { return }
        guard canDownloadFiles else {
            show(Banner(text: "You cannot download files in this channel.", isError: true))
            return
        }

        let destination = Self.downloadsDirectory
            .appendingPathComponent(entry.name)
        var arguments: [String: Any] = [
            "channelId": entry.channelId,
            "path": entry.serverPath,
            "local": destination.path,
        ]
        if let password, !password.isEmpty {
            arguments["password"] = password
        }

        record(Transfer(name: entry.name, direction: .download))
        do {
            try bridge.exec("download", arguments)
        } catch {
            failTransfer(named: entry.name, direction: .download, message: describe(error))
        }
    }

    /// Uploads a local file into the visible channel.
    func upload(localPath: String, password: String? = nil) {
        guard let bridge else { return }
        guard let channelID = visibleFilesChannelID else { return }
        guard canUploadFiles else {
            show(Banner(text: "You cannot upload files in this channel.", isError: true))
            return
        }

        let name = (localPath as NSString).lastPathComponent
        // The listing path keeps its separator, so the file's path is the
        // directory plus the name — with one separator, not two.
        let directory = filesPath.hasSuffix("/") ? filesPath : filesPath + "/"
        let remote = directory + name

        var arguments: [String: Any] = [
            "channelId": channelID,
            "path": remote,
            "local": localPath,
        ]
        if let password, !password.isEmpty {
            arguments["password"] = password
        }

        record(Transfer(name: name, direction: .upload))
        do {
            try bridge.exec("upload", arguments)
        } catch {
            failTransfer(named: name, direction: .upload, message: describe(error))
        }
    }

    /// Creates a directory in the visible channel.
    func createDirectory(named name: String) {
        guard let bridge else { return }
        guard let channelID = visibleFilesChannelID else { return }
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }

        let directory = filesPath.hasSuffix("/") ? filesPath : filesPath + "/"
        let remote = directory + trimmed

        do {
            try bridge.exec("create_directory", ["channelId": channelID, "path": remote])
            listFiles()
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    /// Deletes a file or directory.
    func delete(_ entry: FileEntry) {
        guard let bridge else { return }
        do {
            try bridge.exec(
                "delete_file",
                ["channelId": entry.channelId, "path": entry.serverPath]
            )
            listFiles()
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    /// Renames a file or directory.
    func rename(_ entry: FileEntry, to newName: String) {
        guard let bridge else { return }
        let trimmed = newName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        do {
            try bridge.exec(
                "rename_file",
                ["channelId": entry.channelId, "path": entry.serverPath, "newName": trimmed]
            )
            listFiles()
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    /// Where downloads are put.
    ///
    /// The user's Downloads folder when it exists, the home directory
    /// otherwise. A file browser that puts files somewhere the user cannot find
    /// is worse than one that asks.
    static var downloadsDirectory: URL {
        let fileManager = FileManager.default
        if let downloads = fileManager.urls(for: .downloadsDirectory, in: .userDomainMask).first,
           fileManager.fileExists(atPath: downloads.path) {
            return downloads
        }
        return fileManager.homeDirectoryForCurrentUser
    }

    /// Records a transfer that is starting.
    private func record(_ transfer: Transfer) {
        transfers.removeAll { $0.name == transfer.name && $0.direction == transfer.direction }
        transfers.append(transfer)
    }

    /// Marks a transfer as failed.
    private func failTransfer(named name: String, direction: Transfer.Direction, message: String) {
        guard let index = transfers.lastIndex(where: {
            $0.name == name && $0.direction == direction
        }) else { return }
        transfers[index].error = message
    }

    func send() {
        guard let bridge else { return }
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }

        do {
            if let peer = openConversationWith {
                try bridge.exec(
                    "send_text",
                    ["target": "client", "clientId": peer, "message": text]
                )
            } else {
                try bridge.exec("send_text", ["target": "channel", "message": text])
            }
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

    /// Channel commander is a connection-scoped client property, not a stored
    /// account setting: the desktop client resets it on the next connection, so
    /// it is offered on your own details and nowhere else.
    ///
    /// **It is only a marker.** It makes this client a target for a whisper list
    /// aimed at the channel-commander group; it does not route this client's own
    /// voice anywhere. The official client still needs a whisper hotkey on top,
    /// and so does this one — see `setCommanderWhisper`.
    func setChannelCommander(_ enabled: Bool) {
        guard let bridge else { return }
        do {
            try bridge.exec("client_update", ["channelCommander": enabled])
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    /// Whether outgoing voice currently goes to the channel-commander group
    /// instead of this channel.
    var isWhisperingToCommanders: Bool {
        snapshot.whisperGroups.contains {
            $0.kind == "channel_commander" && $0.target == "all_channels"
        }
    }

    /// Sends outgoing voice to every channel commander, or back to the channel.
    ///
    /// This is the protocol's group whisper, the same thing the official client
    /// does while its commander key is held. It *replaces* the whisper target
    /// set rather than adding to it: the target is a mode, and ordinary channel
    /// voice and commander voice cannot ride in the same packet. Setting it back
    /// to empty restores ordinary channel talk.
    func setCommanderWhisper(_ enabled: Bool) {
        guard let bridge else { return }

        // The existing client/channel targets are kept: a shell may have set
        // them from a whisper list, and toggling the commander link should not
        // silently drop them.
        var groups: [[String: Any]] = snapshot.whisperGroups.map { group in
            ["type": group.kind, "target": group.target, "id": group.id]
        }
        groups.removeAll { ($0["type"] as? String) == "channel_commander" }
        if enabled {
            groups.append(["type": "channel_commander", "target": "all_channels", "id": 0])
        }

        do {
            try bridge.exec("set_whisper_targets", [
                "clients": snapshot.whisperClients,
                "channels": snapshot.whisperChannels,
                "groups": groups,
            ])
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    // MARK: Moderation and channel administration

    /// Runs one admin command and reports whatever the server says about it.
    ///
    /// `exec` returns "" as soon as the command is *accepted*, not when the
    /// server has answered: a permission failure arrives later as a
    /// `command_error` event, which `apply(_ event:)` turns into a banner. This
    /// only catches the errors that are knowable locally (a malformed body).
    func run(_ command: AdminCommand) {
        guard let bridge else { return }
        do {
            try bridge.exec(command.name, command.arguments)
        } catch {
            show(Banner(text: describe(error), isError: true))
        }
    }

    /// The server groups a member could be given, minus the ones they already
    /// hold and the templates nobody can join.
    ///
    /// Offering a group the member is already in is not wrong so much as useless:
    /// the server answers `already member of group`, which reads as an error for
    /// something the user did not do wrong.
    func assignableServerGroups(for member: UserEntry) -> [GroupEntry] {
        snapshot.serverGroups.filter { group in
            group.groupType != "template" && group.groupType != "query"
                && !member.serverGroups.contains(group.id)
        }
    }

    /// The channel groups a member could be moved to. Unlike server groups, a
    /// member holds exactly one, so every regular group except the current one
    /// is a candidate.
    func assignableChannelGroups(for member: UserEntry) -> [GroupEntry] {
        snapshot.channelGroups.filter { group in
            group.groupType != "template" && group.groupType != "query"
                && group.id != member.channelGroup
        }
    }

    /// Whether the server has told us this client may do administrative things.
    ///
    /// This is a *hint*, not a gate: the server decides, and it answers each
    /// command individually. Hiding the controls behind a guess would be worse
    /// than letting them fail with the server's own wording, because a client
    /// can be granted a single permission that this check does not know about.
    var looksLikeAdministrator: Bool {
        guard let own = snapshot.user(snapshot.ownClientId) else { return false }
        return own.serverGroups.contains { id in
            snapshot.serverGroups.contains { $0.id == id && $0.name.localizedCaseInsensitiveContains("admin") }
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
        // The engine holds a reference to the bridge it was started with, and
        // that handle is about to go away; stopping first means no callback is
        // left calling into a destroyed session.
        audio.stop()
        bridge = nil
        phase = .connect
        snapshot = Snapshot()
        messages = []
        selectedChannelID = nil
        selectedUserID = nil
        openConversationWith = nil
        privateConversations = [:]
        pendingChannelID = nil
        hasEverConnected = false
        identityCaptured = false
        lastSnapshotJSON = ""
        draft = ""
        connectionState = isError ? .failed(reason) : .offline
        show(Banner(text: reason, isError: isError))
    }

    /// Trims a form value, treating an empty result as absent.
    ///
    /// The core treats an empty password as a password, not as "no password":
    /// `session_config` filters empty strings out, but only for the fields it
    /// knows. Trimming here keeps an untouched field out of the config entirely.
    private func trimmed(_ value: String?) -> String? {
        guard let value else { return nil }
        let text = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? nil : text
    }

    /// Loads the secrets stored for an address.
    ///
    /// Called when the address changes, so switching servers swaps the whole
    /// set of credentials rather than leaving the previous server's password in
    /// the form. The read is off the main thread and has a deadline, so a
    /// locked Keychain cannot freeze the window.
    func loadSecrets(for address: String) {
        let target = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !target.isEmpty else {
            secrets = [:]
            return
        }
        Task { [weak self] in
            let found = await SecretStore.load(for: target)
            guard let self else { return }
            // The address may have changed again while the Keychain was
            // answering; a late answer for the wrong server must not win.
            guard self.preferences.address.trimmingCharacters(in: .whitespacesAndNewlines) == target
            else { return }
            self.secrets = found
        }
    }

    /// Records a secret the user typed.
    func setSecret(_ value: String, for kind: SecretStore.Kind) {
        secrets[kind] = value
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
