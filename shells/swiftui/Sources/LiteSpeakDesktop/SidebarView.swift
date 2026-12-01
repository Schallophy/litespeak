import SwiftUI

// MARK: - Sidebar

/// The channel tree with the people inside each channel, which is the screen a
/// voice client is actually used from: who is where, who is muted, who is
/// talking. Rows are dense on purpose so a 30-channel server fits without
/// endless scrolling.
///
/// **Channels do not collapse.** A collapsed channel hides the people in it,
/// which is the one thing this column exists to answer, and the server's own
/// order is short enough to scan. A sub-channel is drawn indented instead, so
/// the hierarchy is still legible without a control that can hide members.
///
/// **The highlight is per row, not per section.** A `List(selection:)` marks the
/// selected channel and every member drawn under it, so the whole block lights
/// up as if the people were part of the selection. The rows below own their own
/// background and the channel selection is drawn on the channel row alone.
struct SidebarView: View {
    @EnvironmentObject private var model: SessionModel

    // Which admin sheet is open, if any. One at a time, because they all act on
    // a person or a channel that the user just picked.
    @State private var moderating: UserEntry?
    @State private var moving: UserEntry?
    @State private var grouping: UserEntry?
    @State private var describing: UserEntry?
    @State private var editingChannel: ChannelEntry?
    @State private var creatingIn: ChannelEntry?
    @State private var deletingChannel: ChannelEntry?

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                header

                ForEach(model.snapshot.channelRows) { row in
                    let members = model.members(of: row.channel.id)

                    channelRow(row, memberCount: members.count)

                    ForEach(members) { member in
                        memberRow(member, depth: row.depth)
                    }
                }
            }
            .padding(.horizontal, 8)
            .padding(.bottom, 8)
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .safeAreaInset(edge: .bottom, spacing: 0) {
            SidebarFooter()
        }
        .sheet(item: $moderating) { user in
            ModerateSheet(user: user).environmentObject(model)
        }
        .sheet(item: $moving) { user in
            MoveClientSheet(user: user).environmentObject(model)
        }
        .sheet(item: $grouping) { user in
            GroupSheet(user: user).environmentObject(model)
        }
        .sheet(item: $describing) { user in
            DescriptionSheet(user: user).environmentObject(model)
        }
        .sheet(item: $editingChannel) { channel in
            ChannelEditorSheet(editing: channel, parent: nil).environmentObject(model)
        }
        .sheet(item: $creatingIn) { channel in
            ChannelEditorSheet(editing: nil, parent: channel).environmentObject(model)
        }
        .confirmationDialog(
            deletingChannel.map { "Delete \($0.displayName)?" } ?? "Delete channel?",
            isPresented: Binding(
                get: { deletingChannel != nil },
                set: { if !$0 { deletingChannel = nil } }
            ),
            presenting: deletingChannel
        ) { channel in
            Button("Delete", role: .destructive) {
                model.run(.deleteChannel(channelId: channel.id, force: false))
            }
            // The server refuses to delete an occupied channel, so the force
            // path is a second, explicit choice rather than the default.
            Button("Delete and move everyone out", role: .destructive) {
                model.run(.deleteChannel(channelId: channel.id, force: true))
            }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("A channel with people in it needs the second option.")
        }
    }

    private var header: some View {
        HStack {
            Text("Channels")
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
            Spacer()
            Text("\(model.snapshot.channels.count)")
                .font(.caption)
                .foregroundStyle(.tertiary)
                .monospacedDigit()
        }
        .padding(.horizontal, 6)
        .padding(.top, 10)
        .padding(.bottom, 4)
    }

    /// One channel row with its menu actions attached.
    ///
    /// Pulled out of the `ForEach` because the whole list with four closures
    /// inline is more than the type checker will accept in one expression.
    private func channelRow(_ row: ChannelRow, memberCount: Int) -> some View {
        ChannelRowView(
            row: row,
            memberCount: memberCount,
            isCurrent: row.channel.id == model.snapshot.ownChannelId,
            // Only one thing is ever "selected" for the details column: a person
            // or a channel. Tinting both at once would say the pane is showing
            // two things.
            isSelected: model.selectedUserID == nil && row.channel.id == model.selectedChannelID,
            isPending: row.channel.id == model.pendingChannelID,
            onJoin: { model.join(row.channel) },
            onSelect: { model.selectChannel(row.channel.id) },
            onNewChannel: { creatingIn = $0 },
            onEditChannel: { editingChannel = $0 },
            onDeleteChannel: { deletingChannel = $0 }
        )
    }

    private func memberRow(_ member: UserEntry, depth: Int) -> some View {
        MemberListRow(
            member: member,
            depth: depth,
            isSelected: member.id == model.selectedUserID,
            isOwn: member.id == model.snapshot.ownClientId,
            onSelect: { model.selectUser(member.id) },
            onModerate: { moderating = $0 },
            onMove: { moving = $0 },
            onGroups: { grouping = $0 },
            onDescription: { describing = $0 }
        )
    }
}

struct ChannelRowView: View {
    let row: ChannelRow
    let memberCount: Int
    /// The channel this client is in. Drawn with the accent bar and colour.
    let isCurrent: Bool
    /// The channel the details column is showing. Drawn with a highlight.
    let isSelected: Bool
    let isPending: Bool
    let onJoin: () -> Void
    let onSelect: () -> Void

    /// The three channel actions are closures rather than model calls so the row
    /// stays a value: it is drawn once per channel and rebuilding it whenever
    /// the model changes would defeat the point of a cheap row.
    var onNewChannel: (ChannelEntry) -> Void = { _ in }
    var onEditChannel: (ChannelEntry) -> Void = { _ in }
    var onDeleteChannel: (ChannelEntry) -> Void = { _ in }

    var body: some View {
        HStack(spacing: 6) {
            Color.clear.frame(width: CGFloat(max(row.depth, 0)) * 14, height: 1)

            // A bar marks the channel you are actually in; colour alone would
            // disappear against the selection highlight.
            RoundedRectangle(cornerRadius: 1)
                .fill(isCurrent ? Color.litespeakAccent : .clear)
                .frame(width: 2, height: 14)

            if row.channel.hasPassword {
                Image(systemName: "lock.fill")
                    .font(.system(size: 9))
                    .foregroundStyle(.secondary)
            }

            Text(row.channel.displayName)
                .lineLimit(1)
                .fontWeight(isCurrent ? .semibold : .regular)
                .foregroundStyle(isCurrent ? Color.litespeakAccent : .primary)

            if isPending {
                ProgressView()
                    .controlSize(.mini)
            }

            Spacer(minLength: 4)

            if memberCount > 0 {
                Text("\(memberCount)")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(Capsule().fill(Color.secondary.opacity(0.15)))
            }
        }
        .padding(.vertical, 3)
        .padding(.horizontal, 6)
        .background(
            RoundedRectangle(cornerRadius: 5, style: .continuous)
                .fill(isSelected ? Color.litespeakAccent.opacity(0.18) : .clear)
        )
        .contentShape(Rectangle())
        // Double click joins, single click selects. Order matters: the
        // double-tap gesture has to be attached first so SwiftUI delays the
        // single tap instead of firing it immediately. Composing them with
        // `exclusively(before:)` does *not* work — the single tap cannot begin
        // until the double-tap has failed, which is after the touch is over, so
        // the row looked inert.
        .onTapGesture(count: 2, perform: onJoin)
        .onTapGesture(perform: onSelect)
        .contextMenu {
            Button("Join channel", action: onJoin)
            if row.channel.hasPassword {
                Text("Password protected")
                    .disabled(true)
            }
            Divider()
            Button("New sub-channel…") {
                onNewChannel(row.channel)
            }
            Button("Edit channel…") {
                onEditChannel(row.channel)
            }
            Button("Delete channel…") {
                onDeleteChannel(row.channel)
            }
            .disabled(row.channel.isDefault)
        }
        .help(row.channel.topic.isEmpty ? "" : row.channel.topic)
    }
}

/// One person under their channel.
///
/// The left slot is the status badge, not an avatar: the list is scanned for
/// "can I hear this person, and are they even here", and initials answer
/// neither. Speaking is told by the ball alone; colouring the name as well made
/// the row shout twice.
struct MemberListRow: View {
    let member: UserEntry
    let depth: Int
    let isSelected: Bool
    let isOwn: Bool
    let onSelect: () -> Void

    /// The actions the official client's member menu offers. They are closures
    /// so this row stays a plain value; `SidebarView` decides what each one opens.
    var onModerate: (UserEntry) -> Void = { _ in }
    var onMove: (UserEntry) -> Void = { _ in }
    var onGroups: (UserEntry) -> Void = { _ in }
    var onDescription: (UserEntry) -> Void = { _ in }

    var body: some View {
        HStack(spacing: 7) {
            Color.clear.frame(width: CGFloat(max(depth, 0)) * 14 + 16, height: 1)

            MemberStatusBadge(member: member, size: 24)

            Text(member.name)
                .lineLimit(1)
                .font(.callout)
                .foregroundStyle(member.away ? .secondary : .primary)

            if isOwn {
                Text("you")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
            }

            Spacer(minLength: 4)

            if member.isPrioritySpeaker {
                Image(systemName: "bolt.fill")
                    .font(.system(size: 9))
                    .foregroundStyle(.yellow)
                    .help("Priority speaker")
            }

            // Group titles are not repeated here. A 280 px rail has no room for
            // "Channel Admin" and "Server Admin" beside a name, and the details
            // pane is where a user goes to read them — the row keeps the marks
            // that change second to second, not the ones that never move.
        }
        .padding(.vertical, 2)
        .padding(.horizontal, 6)
        .background(
            RoundedRectangle(cornerRadius: 5, style: .continuous)
                .fill(isSelected ? Color.litespeakAccent.opacity(0.18) : .clear)
        )
        .contentShape(Rectangle())
        .onTapGesture(perform: onSelect)
        .contextMenu {
            // Your own row gets the self actions, not the moderation ones: the
            // server rejects a kick against yourself and the menu would be a
            // list of things that cannot work.
            if isOwn {
                Button("Change nickname…") {
                    NotificationCenter.default.post(name: .renameNickname, object: nil)
                }
                Button("Edit description…") { onDescription(member) }
            } else {
                Button("Message") { onSelect() }
                Divider()
                Button("Kick, ban or complain…") { onModerate(member) }
                Button("Move to channel…") { onMove(member) }
                Button("Groups…") { onGroups(member) }
                Button("Description…") { onDescription(member) }
            }
        }
        .help(member.away && !member.awayMessage.isEmpty ? member.awayMessage : member.name)
    }
}

struct SidebarFooter: View {
    @EnvironmentObject private var model: SessionModel

    var body: some View {
        HStack(spacing: 10) {
            Avatar(name: model.ownDisplayName, size: 26)

            VStack(alignment: .leading, spacing: 1) {
                Text(model.ownDisplayName)
                    .font(.callout.weight(.medium))
                    .lineLimit(1)
                Text(model.snapshot.currentChannel?.displayName ?? "No channel")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }

            Spacer()

            if model.isMicrophoneMuted {
                PackIconView(icon: .inputMuted, size: 16)
                    .help("Microphone muted")
            }
            if model.isSpeakerMuted {
                PackIconView(icon: .outputMuted, size: 16)
                    .help("Speaker muted")
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(.bar)
        .contentShape(Rectangle())
        .onTapGesture { model.selectUser(model.snapshot.ownClientId) }
        .contextMenu {
            Button("Change nickname…") {
                NotificationCenter.default.post(name: .renameNickname, object: nil)
            }
            Button("Copy identity") { model.copyIdentity() }
                .disabled(model.identity == nil)
        }
    }
}
