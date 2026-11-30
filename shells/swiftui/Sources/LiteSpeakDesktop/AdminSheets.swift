import SwiftUI

// MARK: - Moderation sheets

/// Kick, ban or complain about one person.
///
/// The three are one sheet because they are the same shape: a reason, and for a
/// ban a duration. The official client splits them across a context menu and a
/// dialog each; a single sheet with a segmented picker is fewer clicks and keeps
/// the reason field shared.
struct ModerateSheet: View {
    enum Action: String, CaseIterable, Identifiable {
        case kickFromChannel = "Kick from channel"
        case kickFromServer = "Kick from server"
        case ban = "Ban"
        case complain = "Complain"

        var id: String { rawValue }

        /// Only a ban carries a duration, so the picker hides it otherwise.
        var hasDuration: Bool { self == .ban }
    }

    @EnvironmentObject private var model: SessionModel
    @Environment(\.dismiss) private var dismiss

    let user: UserEntry
    @State private var action: Action = .kickFromChannel
    @State private var reason = ""
    @State private var duration = Duration.hour

    /// The durations a ban dialog offers. `0` is the protocol's "permanent".
    enum Duration: Int, CaseIterable, Identifiable {
        case fiveMinutes = 300
        case hour = 3600
        case day = 86400
        case week = 604800
        case permanent = 0

        var id: Int { rawValue }

        var label: String {
            switch self {
            case .fiveMinutes: return "5 minutes"
            case .hour: return "1 hour"
            case .day: return "1 day"
            case .week: return "1 week"
            case .permanent: return "Permanent"
            }
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(user.name)
                .font(.title3.weight(.semibold))

            Picker("Action", selection: $action) {
                ForEach(Action.allCases) { choice in
                    Text(choice.rawValue).tag(choice)
                }
            }
            .pickerStyle(.radioGroup)

            if action.hasDuration {
                Picker("For", selection: $duration) {
                    ForEach(Duration.allCases) { choice in
                        Text(choice.label).tag(choice)
                    }
                }
            }

            VStack(alignment: .leading, spacing: 4) {
                Text(action == .complain ? "Complaint" : "Reason")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                TextField(action == .complain ? "What happened?" : "Optional", text: $reason)
                    .textFieldStyle(.roundedBorder)
            }

            if action == .complain {
                Text("A complaint is recorded against this person. It does not remove them.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(action.rawValue, action: apply)
                    .keyboardShortcut(.defaultAction)
                    .disabled(action == .complain && reason.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 400)
    }

    private func apply() {
        let text = reason.trimmingCharacters(in: .whitespacesAndNewlines)
        switch action {
        case .kickFromChannel:
            model.run(.kick(clientId: user.id, fromServer: false, message: text))
        case .kickFromServer:
            model.run(.kick(clientId: user.id, fromServer: true, message: text))
        case .ban:
            model.run(.ban(clientId: user.id, seconds: duration.rawValue, reason: text))
        case .complain:
            model.run(.complain(clientDbId: user.databaseId, message: text))
        }
        dismiss()
    }
}

/// Move somebody into another channel.
///
/// Moving is what the server calls it, but a moderator's reason for doing it is
/// almost always a kick from the channel they are in, so the sheet offers the
/// default channel as one click and the whole tree below.
struct MoveClientSheet: View {
    @EnvironmentObject private var model: SessionModel
    @Environment(\.dismiss) private var dismiss

    let user: UserEntry
    @State private var destination: Int64 = 0
    @State private var password = ""

    /// The channels in tree order, indented by depth, so a sub-channel reads as
    /// belonging to its parent.
    private var rows: [ChannelRow] {
        model.snapshot.channelRows.filter { $0.channel.id != user.channelId }
    }

    private var needsPassword: Bool {
        model.snapshot.channel(destination)?.hasPassword ?? false
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Move \(user.name)")
                .font(.title3.weight(.semibold))

            Picker("Channel", selection: $destination) {
                ForEach(rows) { row in
                    Text(String(repeating: "  ", count: max(row.depth, 0)) + row.channel.displayName)
                        .tag(row.channel.id)
                }
            }

            if needsPassword {
                SecureField("Channel password", text: $password)
                    .textFieldStyle(.roundedBorder)
            }

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Move", action: move)
                    .keyboardShortcut(.defaultAction)
                    .disabled(destination == 0)
            }
        }
        .padding(20)
        .frame(width: 400)
        .onAppear {
            // Default to the server's own default channel, which is where a
            // "kick from channel" lands anyway.
            if destination == 0 {
                destination = model.snapshot.channels.first { $0.isDefault }?.id
                    ?? rows.first?.channel.id ?? 0
            }
        }
    }

    private func move() {
        model.run(.moveClient(
            clientId: user.id,
            channelId: destination,
            password: password.isEmpty ? nil : password
        ))
        dismiss()
    }
}

/// Give a member a server group or move them to another channel group.
///
/// Server groups are additive (a member can hold many) and channel groups are
/// exclusive (one at a time), which is why the two lists behave differently:
/// adding a held server group is pointless, while moving to the channel group
/// somebody already has is the same as doing nothing.
struct GroupSheet: View {
    enum Kind: String, CaseIterable, Identifiable {
        case server = "Server group"
        case channel = "Channel group"
        var id: String { rawValue }
    }

    @EnvironmentObject private var model: SessionModel
    @Environment(\.dismiss) private var dismiss

    let user: UserEntry
    @State private var kind: Kind = .server
    @State private var serverGroup: Int64 = 0
    @State private var channelGroup: Int64 = 0

    private var serverChoices: [GroupEntry] {
        model.assignableServerGroups(for: user)
    }

    private var channelChoices: [GroupEntry] {
        model.assignableChannelGroups(for: user)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Groups for \(user.name)")
                .font(.title3.weight(.semibold))

            Picker("Kind", selection: $kind) {
                ForEach(Kind.allCases) { choice in
                    Text(choice.rawValue).tag(choice)
                }
            }
            .pickerStyle(.segmented)

            switch kind {
            case .server:
                if serverChoices.isEmpty {
                    Text("This member already holds every server group you can give.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    Picker("Group", selection: $serverGroup) {
                        ForEach(serverChoices) { group in
                            Text(group.name).tag(group.id)
                        }
                    }
                }
            case .channel:
                if channelChoices.isEmpty {
                    Text("This member is in the only channel group available.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    Picker("Group", selection: $channelGroup) {
                        ForEach(channelChoices) { group in
                            Text(group.name).tag(group.id)
                        }
                    }
                }
            }

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Apply", action: apply)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canApply)
            }
        }
        .padding(20)
        .frame(width: 400)
        .onAppear {
            if serverGroup == 0 { serverGroup = serverChoices.first?.id ?? 0 }
            if channelGroup == 0 { channelGroup = channelChoices.first?.id ?? 0 }
        }
    }

    private var canApply: Bool {
        switch kind {
        case .server: return serverGroup != 0
        case .channel: return channelGroup != 0
        }
    }

    private func apply() {
        switch kind {
        case .server:
            model.run(.addServerGroup(groupId: serverGroup, clientDbId: user.databaseId))
        case .channel:
            // A channel group belongs to one channel, and the group list is
            // server-wide. The member's current channel is the one their group
            // applies to, which is also the one the official client edits.
            model.run(.setChannelGroup(
                clientDbId: user.databaseId,
                channelId: user.channelId,
                groupId: channelGroup
            ))
        }
        dismiss()
    }
}

/// Change somebody's description.
///
/// Separate from the rest because it is not moderation: `client_db_edit` needs
/// `b_client_modify_description`, which ordinary members often have, and the
/// result is visible to everyone rather than an action against a person.
struct DescriptionSheet: View {
    @EnvironmentObject private var model: SessionModel
    @Environment(\.dismiss) private var dismiss

    let user: UserEntry
    @State private var text = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Description for \(user.name)")
                .font(.title3.weight(.semibold))

            TextEditor(text: $text)
                .font(.body)
                .frame(height: 110)
                .padding(4)
                .background(
                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                        .stroke(.separator)
                )

            Text("\(text.count) / 200")
                .font(.caption)
                .foregroundStyle(text.count > 200 ? .red : .secondary)
                .monospacedDigit()

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Save", action: save)
                    .keyboardShortcut(.defaultAction)
                    .disabled(text.count > 200)
            }
        }
        .padding(20)
        .frame(width: 440)
        .onAppear { text = user.description }
    }

    private func save() {
        model.run(.setDescription(clientDbId: user.databaseId, description: text))
        dismiss()
    }
}

/// Create a channel, or edit the one selected.
///
/// One form for both because the fields are the same; `editing == nil` is a new
/// channel. The server distinguishes them by command, not by which fields are
/// filled, so the caller passes which one it wants.
struct ChannelEditorSheet: View {
    @EnvironmentObject private var model: SessionModel
    @Environment(\.dismiss) private var dismiss

    /// `nil` creates a channel under `parent`.
    let editing: ChannelEntry?
    let parent: ChannelEntry?

    @State private var name = ""
    @State private var topic = ""
    @State private var description = ""
    @State private var password = ""
    @State private var maxClients = -1

    private var isNew: Bool { editing == nil }

    private var title: String {
        if let editing { return "Edit \(editing.displayName)" }
        if let parent { return "New channel in \(parent.displayName)" }
        return "New channel"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(title)
                .font(.title3.weight(.semibold))

            VStack(alignment: .leading, spacing: 10) {
                labelledField("Name", text: $name)
                labelledField("Topic", text: $topic)
                labelledField("Description", text: $description)
                if isNew {
                    labelledField("Password (optional)", text: $password, secure: true)
                }
                VStack(alignment: .leading, spacing: 3) {
                    Text("Slots")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    TextField("−1 = unlimited", value: $maxClients, format: .number)
                        .textFieldStyle(.roundedBorder)
                }
            }

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(isNew ? "Create" : "Save", action: save)
                    .keyboardShortcut(.defaultAction)
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 440)
        .onAppear {
            guard let editing else { return }
            name = editing.displayName
            topic = editing.topic
            maxClients = editing.maxClients
            // The snapshot carries the topic but not the description, so an edit
            // starts with an empty description box. Passing it only when the
            // user types keeps an untouched edit from blanking a description
            // that is already there.
        }
    }

    private func save() {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if let editing {
            model.run(.editChannel(
                channelId: editing.id,
                name: trimmed,
                topic: topic,
                description: description.isEmpty ? nil : description,
                maxClients: maxClients
            ))
        } else {
            model.run(.createChannel(
                parentId: parent?.id,
                name: trimmed,
                topic: topic,
                description: description,
                password: password,
                maxClients: maxClients
            ))
        }
        dismiss()
    }

    /// A caption above a field.
    ///
    /// A `Form` with `.grouped` style right-aligns the value against the label,
    /// which reads badly for a topic that is a sentence: the label and the text
    /// end up on opposite edges of the row with a gap between them.
    private func labelledField(
        _ title: String,
        text: Binding<String>,
        secure: Bool = false
    ) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(title)
                .font(.caption)
                .foregroundStyle(.secondary)
            if secure {
                SecureField("", text: text)
                    .textFieldStyle(.roundedBorder)
            } else {
                TextField("", text: text)
                    .textFieldStyle(.roundedBorder)
            }
        }
    }
}
