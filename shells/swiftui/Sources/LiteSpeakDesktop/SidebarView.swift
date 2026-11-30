import SwiftUI

// MARK: - Sidebar

struct SidebarView: View {
    @EnvironmentObject private var model: SessionModel
    @State private var expanded: Set<Int64> = []
    @State private var filter = ""
    @State private var showOnlyCurrentChannel = false

    private var membersByChannel: [Int64: [UserEntry]] {
        model.snapshot.membersByChannel()
    }

    var body: some View {
        List(selection: $model.selectedChannelID) {
            Section {
                ForEach(filteredRows) { row in
                    ChannelRowView(
                        row: row,
                        memberCount: model.snapshot.memberCount(of: row.channel.id),
                        isCurrent: row.channel.id == model.snapshot.ownChannelId,
                        isPending: row.channel.id == model.pendingChannelID,
                        members: membersByChannel[row.channel.id] ?? [],
                        isExpanded: expanded.contains(row.channel.id),
                        onToggleExpand: { toggle(row.channel.id) },
                        onJoin: { model.join(row.channel) }
                    )
                    .tag(row.channel.id)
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
        .searchable(text: $filter, placement: .sidebar, prompt: "Filter channels and members")
        .toolbar {
            ToolbarItem(placement: .automatic) {
                Toggle(isOn: $showOnlyCurrentChannel) {
                    Label("Current channel only", systemImage: "line.3.horizontal.decrease.circle")
                }
                .help("Show only the channel you are in")
            }
        }
        .onChange(of: model.snapshot.ownChannelId) { _, value in
            if let value { expanded.insert(value) }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            SidebarFooter()
        }
    }

    private var filteredRows: [ChannelRow] {
        var rows = model.snapshot.channelRows
        if showOnlyCurrentChannel, let current = model.snapshot.ownChannelId {
            // Keep the current channel's ancestors so its indentation still
            // reads as a tree rather than a lone row at depth 3.
            let ancestors = ancestorIDs(of: current)
            rows = rows.filter { $0.channel.id == current || ancestors.contains($0.channel.id) }
        }
        let query = filter.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { return rows }
        return rows.filter {
            $0.channel.name.localizedCaseInsensitiveContains(query)
                || (membersByChannel[$0.channel.id] ?? []).contains {
                    $0.name.localizedCaseInsensitiveContains(query)
                }
        }
    }

    private func ancestorIDs(of id: Int64) -> Set<Int64> {
        var result: Set<Int64> = []
        var current = model.snapshot.channel(id)
        while let parentID = current?.parentId, parentID != 0, !result.contains(parentID) {
            result.insert(parentID)
            current = model.snapshot.channel(parentID)
        }
        return result
    }

    private func toggle(_ id: Int64) {
        if expanded.contains(id) {
            expanded.remove(id)
        } else {
            expanded.insert(id)
        }
    }
}

struct ChannelRowView: View {
    let row: ChannelRow
    let memberCount: Int
    let isCurrent: Bool
    let isPending: Bool
    let members: [UserEntry]
    let isExpanded: Bool
    let onToggleExpand: () -> Void
    let onJoin: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 6) {
                Color.clear.frame(width: CGFloat(max(row.depth, 0)) * 12, height: 1)

                if !members.isEmpty {
                    Button(action: onToggleExpand) {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 9, weight: .bold))
                            .rotationEffect(.degrees(isExpanded ? 90 : 0))
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                } else {
                    Color.clear.frame(width: 9)
                }

                Image(systemName: row.channel.hasPassword ? "lock.fill" : "bubble.left.and.bubble.right")
                    .font(.system(size: 11))
                    .foregroundStyle(isCurrent ? Color.litespeakAccent : .secondary)
                    .frame(width: 14)

                Text(row.channel.displayName)
                    .lineLimit(1)
                    .fontWeight(isCurrent ? .semibold : .regular)

                if isPending {
                    ProgressView()
                        .controlSize(.mini)
                }

                Spacer(minLength: 4)

                if memberCount > 0 {
                    Text("\(memberCount)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                }
            }

            if isExpanded {
                ForEach(members) { member in
                    HStack(spacing: 6) {
                        Color.clear.frame(width: CGFloat(max(row.depth, 0)) * 12 + 23, height: 1)
                        StatusDot(state: member.status)
                        Text(member.name)
                            .font(.callout)
                            .foregroundStyle(member.away ? .secondary : .primary)
                            .lineLimit(1)
                    }
                    .padding(.vertical, 1)
                }
            }
        }
        .padding(.vertical, 2)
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
                Image(systemName: "mic.slash.fill")
                    .foregroundStyle(.red)
                    .help("Microphone muted")
            }
            if model.isSpeakerMuted {
                Image(systemName: "speaker.slash.fill")
                    .foregroundStyle(.red)
                    .help("Speaker muted")
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(.bar)
        .contextMenu {
            Button("Change nickname…") {
                NotificationCenter.default.post(name: .renameNickname, object: nil)
            }
            Button("Copy identity") { model.copyIdentity() }
                .disabled(model.identity == nil)
        }
    }
}

