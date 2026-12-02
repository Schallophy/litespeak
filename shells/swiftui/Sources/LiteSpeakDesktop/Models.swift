import Foundation

// MARK: - Snapshot

/// The snapshot is a JSON document defined by `docs/events.md`. These types are a
/// *subset*: the shell decodes what it renders, and a field added by a newer core
/// must not break an older shell. Every property therefore has a default, and
/// decoding never throws on a missing key.
struct Snapshot: Decodable {
    var rev: UInt64 = 0
    var connected = false
    var identityReady = false
    var ownClientId: Int?
    var ownChannelId: Int64?
    var nickname = ""
    var inputMuted = false
    var outputMuted = false
    var inputHardwareEnabled = true
    var outputHardwareEnabled = true
    var away = false
    var awayMessage = ""
    var ownTalking = false
    var server = ServerInfo()
    var network = NetworkInfo()
    var users: [UserEntry] = []
    var channels: [ChannelEntry] = []
    var channelTree: [ChannelNode] = []
    var serverGroups: [GroupEntry] = []
    var channelGroups: [GroupEntry] = []
    var ownServerGroups: [GroupEntry] = []
    /// The whisper targets in force. Empty means ordinary channel talk.
    var whisperClients: [Int] = []
    var whisperChannels: [Int64] = []
    var whisperGroups: [WhisperGroupEntry] = []
    /// The files of every channel that has been listed.
    var files: [FileEntry] = []

    init() {}

    private enum CodingKeys: String, CodingKey {
        case rev, connected, identityReady, ownClientId, ownChannelId
        case nickname, inputMuted, outputMuted
        case inputHardwareEnabled, outputHardwareEnabled
        case away, awayMessage, ownTalking
        case server, network, users, channels, channelTree
        case serverGroups, channelGroups, ownServerGroups
        case whisperClients, whisperChannels, whisperGroups
        case files
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        rev = c.value(.rev, UInt64(0))
        connected = c.value(.connected, false)
        identityReady = c.value(.identityReady, false)
        ownClientId = try c.decodeIfPresent(Int.self, forKey: .ownClientId)
        ownChannelId = try c.decodeIfPresent(Int64.self, forKey: .ownChannelId)
        nickname = c.value(.nickname, "")
        inputMuted = c.value(.inputMuted, false)
        outputMuted = c.value(.outputMuted, false)
        inputHardwareEnabled = c.value(.inputHardwareEnabled, true)
        outputHardwareEnabled = c.value(.outputHardwareEnabled, true)
        away = c.value(.away, false)
        awayMessage = c.value(.awayMessage, "")
        ownTalking = c.value(.ownTalking, false)
        server = c.value(.server, ServerInfo())
        network = c.value(.network, NetworkInfo())
        users = c.value(.users, [])
        channels = c.value(.channels, [])
        channelTree = c.value(.channelTree, [])
        serverGroups = c.value(.serverGroups, [])
        channelGroups = c.value(.channelGroups, [])
        ownServerGroups = c.value(.ownServerGroups, [])
        whisperClients = c.value(.whisperClients, [])
        whisperChannels = c.value(.whisperChannels, [])
        whisperGroups = c.value(.whisperGroups, [])
        files = c.value(.files, [FileEntry]())
    }

    var currentChannel: ChannelEntry? {
        channel(ownChannelId)
    }

    func channel(_ id: Int64?) -> ChannelEntry? {
        guard let id else { return nil }
        return channels.first { $0.id == id }
    }

    /// Server queries (`clientType == 1`) are connections, not people.
    func members(of channelId: Int64?) -> [UserEntry] {
        guard let channelId else { return [] }
        return users.filter { $0.channelId == channelId && $0.clientType == 0 }
    }

    func user(_ id: Int?) -> UserEntry? {
        guard let id else { return nil }
        return users.first { $0.id == id }
    }

    /// The groups a member actually wears, in the order the desktop client draws
    /// them: the channel group first, then the server groups.
    ///
    /// Ids are resolved against `channelGroups` / `serverGroups`; an id with no
    /// name yet (the group list has not arrived) is skipped rather than shown as
    /// a number. Template groups carry the same names as the regular ones and no
    /// client can be a member of them, so they are excluded.
    func groups(of member: UserEntry) -> [GroupEntry] {
        var titles: [GroupEntry] = []
        if let group = channelGroup(of: member) {
            titles.append(group)
        }
        titles.append(contentsOf: serverGroups(of: member))
        return titles
    }

    /// The one channel group a member sits in, resolved against the group list.
    func channelGroup(of member: UserEntry) -> GroupEntry? {
        guard member.channelGroup != 0 else { return nil }
        return channelGroups.first {
            $0.id == member.channelGroup && $0.groupType != "template"
        }
    }

    /// The server groups a member holds, in the order the server listed them.
    func serverGroups(of member: UserEntry) -> [GroupEntry] {
        member.serverGroups.compactMap { id in
            serverGroups.first { $0.id == id && $0.groupType != "template" }
        }
    }

    /// The channel rows in the server's own display order. `channelTree` is a
    /// pre-order list, so this is a straight lookup, not a sort.
    var channelRows: [ChannelRow] {
        channelTree.compactMap { node in
            channel(node.id).map { ChannelRow(channel: $0, depth: node.depth) }
        }
    }

}

struct ServerInfo: Decodable {
    var name = ""
    var version = ""
    var platform = ""
    var clientsOnline = 0
    var maxClients = 0
    var welcomeMessage = ""

    init() {}

    private enum CodingKeys: String, CodingKey {
        case name, version, platform, clientsOnline, maxClients, welcomeMessage
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = c.value(.name, "")
        version = c.value(.version, "")
        platform = c.value(.platform, "")
        clientsOnline = c.value(.clientsOnline, 0)
        maxClients = c.value(.maxClients, 0)
        welcomeMessage = c.value(.welcomeMessage, "")
    }
}

struct NetworkInfo: Decodable {
    var rttMs = 0
    var rttDevMs = 0
    /// Packets the server sent that did not arrive. Measured on this side.
    var packetLossIn = 0.0
    /// Packets this client sent that the server did not receive.
    var packetLossOut = 0.0
    /// The server's combined figure for this connection.
    var packetLossServer = 0.0
    var measured = false
    var bytesSent: UInt64 = 0
    var bytesReceived: UInt64 = 0

    init() {}

    private enum CodingKeys: String, CodingKey {
        case rttMs, rttDevMs, packetLossIn, packetLossOut, packetLossServer
        case measured, bytesSent, bytesReceived
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        rttMs = c.value(.rttMs, 0)
        rttDevMs = c.value(.rttDevMs, 0)
        packetLossIn = c.value(.packetLossIn, 0.0)
        packetLossOut = c.value(.packetLossOut, 0.0)
        packetLossServer = c.value(.packetLossServer, 0.0)
        measured = c.value(.measured, false)
        bytesSent = c.value(.bytesSent, UInt64(0))
        bytesReceived = c.value(.bytesReceived, UInt64(0))
    }
}

struct UserEntry: Decodable, Identifiable {
    var id = 0
    var databaseId: Int64 = 0
    var uid = ""
    var nickname = ""
    var channelId: Int64 = 0
    var inputMuted = false
    var outputMuted = false
    var inputHardwareEnabled = true
    var outputHardwareEnabled = true
    var clientType = 0
    var away = false
    var awayMessage = ""
    var description = ""
    var talking = false
    var serverGroups: [Int64] = []
    var channelGroup: Int64 = 0
    var signedBadges: [String] = []
    var isPrioritySpeaker = false
    var isChannelCommander = false
    var recording = false
    /// The client's announced version (`3.6.3 [Build: 1701166057]`), empty when
    /// the server did not report it.
    var version = ""
    /// The announced platform (`Windows`, `Linux`, …), empty when unknown.
    var platform = ""
    /// Unix seconds of this connection's start; `0` when the server did not say.
    ///
    /// A timestamp, not a duration: it stays put while the client sits there, so
    /// the shell renders "since 14:32" instead of counting up.
    var connectedSince: Int64 = 0
    /// Unix seconds of the client's first connection to this server; `0` unknown.
    var created: Int64 = 0

    init() {}

    private enum CodingKeys: String, CodingKey {
        case id, databaseId, uid, nickname, channelId, inputMuted, outputMuted
        case inputHardwareEnabled, outputHardwareEnabled, clientType
        case away, awayMessage, description, talking
        case serverGroups, channelGroup, signedBadges
        case isPrioritySpeaker, isChannelCommander, recording
        case version, platform, connectedSince, created
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.value(.id, 0)
        databaseId = c.value(.databaseId, Int64(0))
        uid = c.value(.uid, "")
        nickname = c.value(.nickname, "")
        channelId = c.value(.channelId, Int64(0))
        inputMuted = c.value(.inputMuted, false)
        outputMuted = c.value(.outputMuted, false)
        inputHardwareEnabled = c.value(.inputHardwareEnabled, true)
        outputHardwareEnabled = c.value(.outputHardwareEnabled, true)
        clientType = c.value(.clientType, 0)
        away = c.value(.away, false)
        awayMessage = c.value(.awayMessage, "")
        description = c.value(.description, "")
        talking = c.value(.talking, false)
        serverGroups = c.value(.serverGroups, [])
        channelGroup = c.value(.channelGroup, Int64(0))
        signedBadges = c.value(.signedBadges, [])
        isPrioritySpeaker = c.value(.isPrioritySpeaker, false)
        isChannelCommander = c.value(.isChannelCommander, false)
        recording = c.value(.recording, false)
        version = c.value(.version, "")
        platform = c.value(.platform, "")
        connectedSince = c.value(.connectedSince, Int64(0))
        created = c.value(.created, Int64(0))
    }

    var name: String {
        nickname.isEmpty ? "Unknown client" : nickname
    }

    /// `inputMuted` is the mute button; `inputHardwareEnabled` is the client's
    /// own capture switch. A UI that only reads the first one draws an open
    /// microphone while no audio is being sent.
    var microphoneIsOff: Bool {
        inputMuted || !inputHardwareEnabled
    }

    /// The mark a member row shows. Away first, then the output side, then the
    /// input side, and a switched-off device before the mute button — the order
    /// the Android shell settled on, which is the desktop client's legend.
    var statusKind: MemberStatusKind {
        if away { return .away }
        if !outputHardwareEnabled { return .outputDeviceOff }
        if outputMuted { return .outputMuted }
        if !inputHardwareEnabled { return .inputDeviceOff }
        if inputMuted { return .inputMuted }
        return talking ? .speaking : .idle
    }

    /// One line for the details pane: the same precedence, in words.
    var microphoneSummary: String {
        if !inputHardwareEnabled { return "Microphone device off" }
        if inputMuted { return "Microphone muted" }
        return "Microphone on"
    }

    var speakerSummary: String {
        if !outputHardwareEnabled { return "Speaker device off" }
        if outputMuted { return "Speaker muted" }
        return "Speaker on"
    }

    /// `3.6.2 [Stable] Windows`, the way the official client prints it.
    ///
    /// The bracketed part is whatever the client announced — `[Stable]` from a
    /// release build, `[Build: 1701166057]` from an older one — and it is kept
    /// verbatim: it distinguishes two clients that report the same number, and
    /// a shell has no business guessing which of them the server meant.
    var versionSummary: String? {
        let trimmed = version.trimmingCharacters(in: .whitespaces)
        let platform = platform.trimmingCharacters(in: .whitespaces)
        if trimmed.isEmpty { return platform.isEmpty ? nil : platform }
        return platform.isEmpty ? trimmed : "\(trimmed) \(platform)"
    }

    /// `5 hour(s) 11 minute(s) 15 second(s)`, the official client's phrasing.
    ///
    /// A duration, not a clock time: the connection start is a timestamp, so the
    /// elapsed time is computed against `now` on every tick. All three units are
    /// always printed, because that is the shape the official client shows and a
    /// row that drops units is harder to compare between two people.
    static func onlineDuration(since start: Int64, at now: Date) -> String {
        let elapsed = max(0, Int(now.timeIntervalSince1970) - Int(start))
        let hours = elapsed / 3600
        let minutes = (elapsed % 3600) / 60
        let seconds = elapsed % 60
        return "\(hours) hour(s) \(minutes) minute(s) \(seconds) second(s)"
    }
}

struct ChannelEntry: Decodable, Identifiable {
    var id: Int64 = 0
    var parentId: Int64 = 0
    var name = ""
    var order: Int64 = 0
    var hasPassword = false
    var isDefault = false
    var topic = ""
    var maxClients = -1
    var subscribed = false
    var isPrivate = false
    var neededTalkPower = 0
    var codec = ""
    var codecQuality = 0
    /// What the user may do in this channel, as a bit set.
    ///
    /// Zero means the core has not asked yet. A stated denial is what hides an
    /// action; "not asked" is not a denial, so the action stays available until
    /// the server says otherwise.
    var permissionHints: UInt64 = 0

    init() {}

    private enum CodingKeys: String, CodingKey {
        case id, parentId, name, order, hasPassword, isDefault, topic
        case maxClients, subscribed, isPrivate, neededTalkPower
        case codec, codecQuality
        case permissionHints
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.value(.id, Int64(0))
        parentId = c.value(.parentId, Int64(0))
        name = c.value(.name, "")
        order = c.value(.order, Int64(0))
        hasPassword = c.value(.hasPassword, false)
        isDefault = c.value(.isDefault, false)
        topic = c.value(.topic, "")
        maxClients = c.value(.maxClients, -1)
        subscribed = c.value(.subscribed, false)
        isPrivate = c.value(.isPrivate, false)
        neededTalkPower = c.value(.neededTalkPower, 0)
        codec = c.value(.codec, "")
        codecQuality = c.value(.codecQuality, 0)
        permissionHints = c.value(.permissionHints, UInt64(0))
    }

    var displayName: String {
        name.isEmpty ? "Unnamed channel" : name
    }

    /// `maxClients`: -1 unlimited, -2 inherited from the parent.
    var capacityDescription: String? {
        switch maxClients {
        case -1: return nil
        case -2: return nil
        default: return "\(maxClients)"
        }
    }
}

struct ChannelNode: Decodable, Identifiable {
    var id: Int64 = 0
    var depth = 0

    init() {}

    private enum CodingKeys: String, CodingKey {
        case id, depth
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.value(.id, Int64(0))
        depth = c.value(.depth, 0)
    }
}

struct ChannelRow: Identifiable {
    let channel: ChannelEntry
    let depth: Int

    var id: Int64 { channel.id }
}

/// One group whisper target, in the names `set_whisper_targets` accepts.
struct WhisperGroupEntry: Decodable, Identifiable {
    var kind = ""
    var target = "all_channels"
    var id: Int64 = 0

    init() {}

    private enum CodingKeys: String, CodingKey {
        case kind = "type"
        case target, id
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        kind = c.value(.kind, "")
        target = c.value(.target, "all_channels")
        id = c.value(.id, Int64(0))
    }
}

struct GroupEntry: Decodable, Identifiable {
    var id: Int64 = 0
    var name = ""
    var iconId: Int64 = 0
    /// `template`, `regular` or `query`; template groups can never have members.
    var groupType = ""

    init() {}

    private enum CodingKeys: String, CodingKey {
        case id, name, iconId, groupType
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.value(.id, Int64(0))
        name = c.value(.name, "")
        iconId = c.value(.iconId, Int64(0))
        groupType = c.value(.groupType, "")
    }

    /// The bundled picture for this group's icon id, or `nil` when there is none.
    ///
    /// These are the ids a stock server assigns: 100 Channel Admin, 200 Operator,
    /// 300 Server Admin, 500 Admin Server Query, 600 Voice. A server may set any
    /// id it likes on its own groups, and those are fetched as server files rather
    /// than bundled, so an unknown id is ordinary and must not be an error.
    var packIcon: PackIcon? {
        switch iconId {
        case 100: return .group100
        case 200: return .group200
        case 300: return .group300
        case 500: return .group500
        case 600: return .group600
        default: return nil
        }
    }
}

private extension KeyedDecodingContainer {
    func value<T: Decodable>(_ key: Key, _ fallback: T) -> T {
        (try? decodeIfPresent(T.self, forKey: key)) ?? fallback
    }
}

// MARK: - Events

/// Events are flat objects with a `type` key. They stay untyped here on purpose:
/// the core adds kinds without changing the C ABI, and an unknown kind has to be
/// preserved rather than rejected.
struct CoreEvent {
    let fields: [String: Any]

    var type: String { string("type") }

    func string(_ key: String) -> String {
        fields[key] as? String ?? ""
    }

    func int(_ key: String) -> Int {
        number(key)?.intValue ?? 0
    }

    func int64(_ key: String) -> Int64 {
        number(key)?.int64Value ?? 0
    }

    func bool(_ key: String) -> Bool {
        number(key)?.boolValue ?? false
    }

    private func number(_ key: String) -> NSNumber? {
        fields[key] as? NSNumber
    }
}

// MARK: - Shell state

struct ChatMessage: Identifiable, Equatable {
    let id = UUID()
    var sender: String
    var senderId: Int
    var text: String
    var isMine: Bool
    var isPoke: Bool
    var receivedAt: Date
    var timestamp: Date?

    var displayTime: String {
        ChatMessage.formatter.string(from: timestamp ?? receivedAt)
    }

    private static let formatter: DateFormatter = {
        let formatter = DateFormatter()
        formatter.dateFormat = "HH:mm"
        return formatter
    }()
}

struct Banner: Identifiable, Equatable {
    let id = UUID()
    var text: String
    var isError: Bool
}

struct RecentServer: Codable, Identifiable, Hashable {
    var address: String
    var nickname: String
    var lastUsed: Date

    var id: String { "\(address)\u{1}\(nickname)" }
}

/// The preferences a shell owns: an address and a nickname are not core state.
///
/// The passwords are **not** here: they are credentials, and `UserDefaults` is
/// a plist in the user's home directory. They live in `SecretStore`.
struct Preferences {
    var address: String
    var nickname: String
    /// The channel to land in on connect. Empty means the server's default.
    var channel: String
    var micGain: Double
    var sortMembersByName: Bool

    private static let defaults = UserDefaults.standard

    init() {
        address = Self.defaults.string(forKey: "lastAddress") ?? ""
        nickname = Self.defaults.string(forKey: "lastNickname") ?? ""
        channel = Self.defaults.string(forKey: "lastChannel") ?? ""
        micGain = Self.defaults.object(forKey: "micGain") as? Double ?? 1.0
        sortMembersByName = Self.defaults.object(forKey: "sortMembersByName") as? Bool ?? false
    }

    func save() {
        Self.defaults.set(address, forKey: "lastAddress")
        Self.defaults.set(nickname, forKey: "lastNickname")
        Self.defaults.set(channel, forKey: "lastChannel")
        Self.defaults.set(micGain, forKey: "micGain")
        Self.defaults.set(sortMembersByName, forKey: "sortMembersByName")
    }

    var recents: [RecentServer] {
        guard let data = Self.defaults.data(forKey: "recentServers"),
              let list = try? JSONDecoder().decode([RecentServer].self, from: data)
        else { return [] }
        return list
    }

    mutating func rememberRecent(address: String, nickname: String) {
        var list = recents.filter { $0.address != address || $0.nickname != nickname }
        list.insert(RecentServer(address: address, nickname: nickname, lastUsed: Date()), at: 0)
        if list.count > 8 {
            list.removeLast(list.count - 8)
        }
        if let data = try? JSONEncoder().encode(list) {
            Self.defaults.set(data, forKey: "recentServers")
        }
    }
}
