import SwiftUI

// MARK: - Sidebar

/// The channel tree with the people inside each channel, which is the screen a
/// voice client is actually used from: who is where, who is muted, who is
/// talking. Rows are dense on purpose so a 30-channel server fits without
/// endless scrolling.
///
/// A channel with children gets a disclosure chevron that collapses its
/// descendants; its own members stay visible either way, so a collapsed channel
/// still answers "is anybody in there".
struct SidebarView: View {
    @EnvironmentObject private var model: SessionModel
    @State private var collapsed: Set<Int64> = []

    /// The tree minus everything below a collapsed channel. `channelTree` is a
    /// pre-order list, so one pass with a "skip until depth drops" marker is
    /// enough — no recursion and no rebuilding the parent map.
    private var visibleRows: [ChannelRow] {
        let rows = model.snapshot.channelRows
        var result: [ChannelRow] = []
        var skipBelowDepth = -1
        for row in rows {
            if skipBelowDepth >= 0 && row.depth > skipBelowDepth { continue }
            skipBelowDepth = -1
            result.append(row)
            if collapsed.contains(row.channel.id) {
                skipBelowDepth = row.depth
            }
        }
        return result
    }

    private func hasChildren(_ channel: ChannelEntry) -> Bool {
        model.snapshot.channels.contains { $0.parentId == channel.id }
    }

    var body: some View {
        List(selection: $model.selectedChannelID) {
            Section {
                ForEach(visibleRows) { row in
                    let members = model.members(of: row.channel.id)

                    ChannelRowView(
                        row: row,
                        memberCount: members.count,
                        isCurrent: row.channel.id == model.snapshot.ownChannelId,
                        isPending: row.channel.id == model.pendingChannelID,
                        hasChildren: hasChildren(row.channel),
                        isExpanded: !collapsed.contains(row.channel.id),
                        onToggleExpand: { toggle(row.channel.id) },
                        onJoin: { model.join(row.channel) }
                    )
                    .tag(row.channel.id)

                    ForEach(members) { member in
                        MemberListRow(
                            member: member,
                            depth: row.depth,
                            isSelected: member.id == model.selectedUserID,
                            isOwn: member.id == model.snapshot.ownClientId
                        ) {
                            model.selectUser(member.id)
                        }
                    }
                }
            } header: {
                HStack {
                    Text("Channels")
                    Spacer()
                    Text("\(model.snapshot.channels.count)")
                        .foregroundStyle(.tertiary)
                        .monospacedDigit()
                }
            }
        }
        .listStyle(.sidebar)
        .onChange(of: model.snapshot.ownChannelId) { _, value in
            // Opening the channel you are in is what makes the tree useful the
            // moment you land somewhere new.
            if let value { collapsed.remove(value) }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            SidebarFooter()
        }
    }

    private func toggle(_ id: Int64) {
        if collapsed.contains(id) {
            collapsed.remove(id)
        } else {
            collapsed.insert(id)
        }
    }
}

struct ChannelRowView: View {
    let row: ChannelRow
    let memberCount: Int
    let isCurrent: Bool
    let isPending: Bool
    let hasChildren: Bool
    let isExpanded: Bool
    let onToggleExpand: () -> Void
    let onJoin: () -> Void

    var body: some View {
        HStack(spacing: 6) {
            Color.clear.frame(width: CGFloat(max(row.depth, 0)) * 14, height: 1)

            if hasChildren {
                Button(action: onToggleExpand) {
                    Image(systemName: "chevron.right")
                        .font(.system(size: 9, weight: .bold))
                        .rotationEffect(.degrees(isExpanded ? 90 : 0))
                        .foregroundStyle(.secondary)
                        .frame(width: 10)
                }
                .buttonStyle(.plain)
            } else {
                Color.clear.frame(width: 10)
            }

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
        .padding(.vertical, 2)
        .contentShape(Rectangle())
        .contextMenu {
            Button("Join channel", action: onJoin)
            if row.channel.hasPassword {
                Text("Password protected")
                    .disabled(true)
            }
        }
        .onTapGesture(count: 2, perform: onJoin)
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
        .padding(.leading, 4)
        .contentShape(Rectangle())
        .listRowBackground(isSelected ? Color.litespeakAccent.opacity(0.14) : Color.clear)
        .onTapGesture(perform: onSelect)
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
