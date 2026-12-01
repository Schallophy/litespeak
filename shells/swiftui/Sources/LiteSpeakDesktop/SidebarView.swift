import SwiftUI

// MARK: - Sidebar

/// The channel tree with the people inside each channel, which is the screen a
/// voice client is actually used from: who is where, who is muted, who is
/// talking. Rows are dense on purpose so a 30-server channel list fits without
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
/// background, and the selection is a neutral grey rather than the accent: it
/// says "this is what the right column is showing", which is a different fact
/// from "you are in this channel" — that one is the checkmark.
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
        GeometryReader { proxy in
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
                // The blank space below the last row is part of the column, so a
                // click there clears the selection instead of doing nothing.
                // Rows attach their own tap gestures, and a child gesture wins
                // over this one, so clicking a row still selects it.
                .frame(maxWidth: .infinity, minHeight: proxy.size.height, alignment: .top)
                .contentShape(Rectangle())
                .onTapGesture { model.clearSelection() }
            }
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
            badges: member.signedBadges.filter { BadgeCatalog.hasArtwork($0) },
            groupIcon: groupIcon(of: member),
            onSelect: { model.selectUser(member.id) },
            onModerate: { moderating = $0 },
            onMove: { moving = $0 },
            onGroups: { grouping = $0 },
            onDescription: { describing = $0 }
        )
    }

    /// The one mark the official client puts after a member's badges: the group
    /// they wear. The channel group is the more specific of the two, so it wins
    /// when both have an icon.
    private func groupIcon(of member: UserEntry) -> PackIcon? {
        model.snapshot.channelGroup(of: member)?.packIcon
            ?? model.snapshot.serverGroups(of: member).compactMap(\.packIcon).first
    }
}

struct ChannelRowView: View {
    let row: ChannelRow
    let memberCount: Int
    /// The channel this client is in. Drawn with the checkmark, the way the
    /// official client marks the channel you are sitting in.
    let isCurrent: Bool
    /// The channel the details column is showing. Drawn with a grey highlight.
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

            if row.channel.hasPassword {
                Image(systemName: "lock.fill")
                    .font(.system(size: 9))
                    .foregroundStyle(.secondary)
            }

            // Channels are bold the way the official client draws them: the tree
            // is read by scanning for a channel name, and the weight is what
            // separates one from the member rows underneath.
            Text(row.channel.displayName)
                .lineLimit(1)
                .font(.callout.weight(.semibold))
                .foregroundStyle(.primary)

            if isPending {
                ProgressView()
                    .controlSize(.mini)
            }

            Spacer(minLength: 4)

            if isCurrent {
                Image(systemName: "checkmark")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Color.litespeakAccent)
                    .help("You are in this channel")
            } else if memberCount > 0 {
                Text("\(memberCount)")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(Capsule().fill(Color.secondary.opacity(0.15)))
            }
        }
        .padding(.vertical, 4)
        .padding(.horizontal, 6)
        .background(RowSelection(isSelected: isSelected))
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

/// The grey fill a selected row wears.
///
/// Neutral rather than the accent, because the accent already means "you are
/// here" on the channel row. A selection is "the right column is showing this",
/// which is a different statement and should not look like the same one.
private struct RowSelection: View {
    let isSelected: Bool

    var body: some View {
        RoundedRectangle(cornerRadius: 5, style: .continuous)
            .fill(isSelected ? Color.secondary.opacity(0.22) : Color.clear)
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
    /// The myTeamSpeak badges this build has artwork for.
    let badges: [String]
    /// The group mark the official client draws after the badges.
    let groupIcon: PackIcon?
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

            // The official client ends a member row with the badges the person
            // signed and then one group mark. They are drawn here, not in the
            // details pane alone, because "who is this" is read off the row.
            ForEach(badges, id: \.self) { uuid in
                BadgeIcon(uuid: uuid, size: 15)
            }

            if let groupIcon {
                PackIconView(icon: groupIcon, size: 15)
                    .help("Group")
            }
        }
        .padding(.vertical, 3)
        .padding(.horizontal, 6)
        .background(RowSelection(isSelected: isSelected))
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
