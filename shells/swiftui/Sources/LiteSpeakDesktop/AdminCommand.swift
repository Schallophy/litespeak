import Foundation

/// One moderation or channel command, as the core's `exec` expects it.
///
/// The official client's context menus say *what* a client can do; this type says
/// how each of those reaches the server. It exists as a separate value rather
/// than as `bridge.exec("kick_client", …)` calls inside views for one reason:
/// the protocol field names are invisible at the call site and a typo is
/// accepted silently. Building the arguments here means a test can pin every
/// name against the wire form the server actually accepts.
///
/// Only commands that were confirmed against a 3.13.9 server are here. Two of the
/// official client's menu entries are deliberately absent:
///
/// * **Priority speaker** — `clientedit client_is_priority_speaker=1` is answered
///   `invalid parameter`, and the permission `b_client_is_priority_speaker` cannot
///   be granted to a client on that server either. The menu entry exists; the
///   server refuses every path to it.
/// * **Mute client** — the official client mutes *locally*, in your own mix. The
///   server has no "force mute that person" command; `client_edit` with
///   `client_input_muted` is also `invalid parameter`. The shell already has the
///   local version as `set_user_volume`.
enum AdminCommand: Equatable {
    /// `fromServer == false` is "kick from channel", which the server models as
    /// moving the client to the default channel.
    case kick(clientId: Int, fromServer: Bool, message: String)
    /// `seconds == 0` bans permanently, which the core spells as "no duration".
    case ban(clientId: Int, seconds: Int, reason: String)
    case complain(clientDbId: Int64, message: String)
    case setDescription(clientDbId: Int64, description: String)
    case addServerGroup(groupId: Int64, clientDbId: Int64)
    case removeServerGroup(groupId: Int64, clientDbId: Int64)
    case setChannelGroup(clientDbId: Int64, channelId: Int64, groupId: Int64)
    /// `parentId == nil` creates a top-level channel; a parent creates a
    /// sub-channel under it.
    case createChannel(
        parentId: Int64?,
        name: String,
        topic: String,
        description: String,
        password: String,
        maxClients: Int
    )
    /// Every optional field means "leave it alone", which is how the core tells
    /// an omitted property from an empty one.
    case editChannel(
        channelId: Int64,
        name: String?,
        topic: String?,
        description: String?,
        maxClients: Int?
    )
    /// `force` deletes a channel that still has people in it, moving them out
    /// instead of failing.
    case deleteChannel(channelId: Int64, force: Bool)
    case moveClient(clientId: Int, channelId: Int64, password: String?)

    /// The command name `litespeak_exec` takes.
    var name: String {
        switch self {
        case .kick: return "kick_client"
        case .ban: return "ban_client"
        case .complain: return "complain_add"
        case .setDescription: return "client_db_edit"
        case .addServerGroup: return "server_group_add_client"
        case .removeServerGroup: return "server_group_del_client"
        case .setChannelGroup: return "set_client_channel_group"
        case .createChannel: return "channel_create"
        case .editChannel: return "channel_edit"
        case .deleteChannel: return "channel_delete"
        case .moveClient: return "move_client"
        }
    }

    /// The JSON body. A key that is absent is a field the command leaves alone,
    /// which is why the optionals are spread in rather than written as `null`.
    var arguments: [String: Any] {
        switch self {
        case let .kick(clientId, fromServer, message):
            // 4 is the protocol's "kick from channel", 5 its "kick from server".
            var body: [String: Any] = ["clientId": clientId, "reason": fromServer ? 5 : 4]
            if !message.isEmpty { body["message"] = message }
            return body

        case let .ban(clientId, seconds, reason):
            var body: [String: Any] = ["clientId": clientId]
            if seconds > 0 { body["seconds"] = seconds }
            if !reason.isEmpty { body["reason"] = reason }
            return body

        case let .complain(clientDbId, message):
            return ["clientDbId": clientDbId, "message": message]

        case let .setDescription(clientDbId, description):
            return ["clientDbId": clientDbId, "description": description]

        case let .addServerGroup(groupId, clientDbId),
             let .removeServerGroup(groupId, clientDbId):
            return ["groupId": groupId, "clientDbId": clientDbId]

        case let .setChannelGroup(clientDbId, channelId, groupId):
            return ["clientDbId": clientDbId, "channelId": channelId, "groupId": groupId]

        case let .createChannel(parentId, name, topic, description, password, maxClients):
            var body: [String: Any] = ["name": name]
            if let parentId { body["parentId"] = parentId }
            if !topic.isEmpty { body["topic"] = topic }
            if !description.isEmpty { body["description"] = description }
            if !password.isEmpty { body["password"] = password }
            // `-1` is the protocol's "unlimited"; `0` would mean "no slots".
            if maxClients != 0 { body["maxClients"] = maxClients }
            return body

        case let .editChannel(channelId, name, topic, description, maxClients):
            var body: [String: Any] = ["channelId": channelId]
            if let name { body["name"] = name }
            if let topic { body["topic"] = topic }
            if let description { body["description"] = description }
            if let maxClients { body["maxClients"] = maxClients }
            return body

        case let .deleteChannel(channelId, force):
            var body: [String: Any] = ["channelId": channelId]
            if force { body["force"] = true }
            return body

        case let .moveClient(clientId, channelId, password):
            var body: [String: Any] = ["clientId": clientId, "channelId": channelId]
            if let password, !password.isEmpty { body["password"] = password }
            return body
        }
    }

    /// Whether this needs a channel the server would ask a password for.
    ///
    /// A kick, a ban and a group change do not; moving somebody into a protected
    /// channel does.
    var needsChannelPassword: Bool {
        if case .moveClient = self { return true }
        return false
    }
}
