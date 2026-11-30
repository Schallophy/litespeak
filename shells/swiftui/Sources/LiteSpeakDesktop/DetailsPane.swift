import SwiftUI

// MARK: - Details

/// Details for the selected person, in the shape the Android shell's user sheet
/// uses: who they are, what they are wearing, and the actions a client can take
/// against them.
struct UserDetails: View {
    @EnvironmentObject private var model: SessionModel
    let user: UserEntry
    let isOwn: Bool

    @State private var pokeText = ""
    @State private var volume: Double = 1.0
    @State private var volumeLoaded = false

    /// The same precedence the row uses: a switched-off device outranks the mute
    /// button, and an open device gets the pack's plain capture / volume mark.
    private var microphoneIcon: PackIcon {
        if !user.inputHardwareEnabled { return .hardwareInputMuted }
        if user.inputMuted { return .inputMuted }
        return .capture
    }

    private var speakerIcon: PackIcon {
        if !user.outputHardwareEnabled { return .hardwareOutputMuted }
        if user.outputMuted { return .outputMuted }
        return .volume
    }

    private var channelName: String? {
        model.snapshot.channel(user.channelId)?.displayName
    }

    private var titles: [GroupEntry] {
        model.snapshot.groups(of: user)
    }

    private var stateLine: String {
        if user.away {
            return user.awayMessage.isEmpty ? "Away" : user.awayMessage
        }
        if user.talking {
            return "Speaking"
        }
        return "Available"
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                header
                details
                audio
                groups
                if !user.description.isEmpty {
                    section("Description") {
                        Text(user.description)
                            .textSelection(.enabled)
                    }
                }
                if !isOwn {
                    actions
                }
            }
            .padding(16)
        }
        .onAppear {
            guard !volumeLoaded else { return }
            volumeLoaded = true
            volume = model.userVolume(clientId: user.id)
        }
        .onChange(of: user.id) { _, _ in
            volumeLoaded = false
            volume = model.userVolume(clientId: user.id)
            volumeLoaded = true
        }
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 12) {
            Avatar(name: user.name, talking: user.talking, away: user.away, size: 44)

            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(user.name)
                        .font(.title3.weight(.semibold))
                        .lineLimit(1)
                    if isOwn {
                        Text("you")
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    }
                }
                Text(stateLine)
                    .font(.caption)
                    .foregroundStyle(user.away ? .orange : .secondary)
                    .lineLimit(2)
                if let channelName {
                    Text(channelName)
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                }
            }

            Spacer(minLength: 0)
        }
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: 6) {
            if let version = user.versionSummary {
                // `3.6.2 [Stable] Windows`, as the official client prints it.
                detailRow("Version", version, copyable: true)
            }
            if user.connectedSince > 0 {
                // A duration that ticks: the start time is a timestamp, and a
                // row frozen at "since 19:45" makes the reader do the
                // subtraction. `TimelineView` redraws once a second without the
                // model publishing anything.
                TimelineView(.periodic(from: .now, by: 1)) { context in
                    detailRow("Online since", UserEntry.onlineDuration(
                        since: user.connectedSince,
                        at: context.date
                    ))
                }
            }
            detailRow("Unique ID", user.uid.isEmpty ? "Unknown" : user.uid, mono: true, copyable: true)
            if user.databaseId != 0 {
                detailRow("Database ID", "\(user.databaseId)", mono: true)
            }
            detailRow("Client ID", "\(user.id)", mono: true)
        }
    }

    private var audio: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 14) {
                HStack(spacing: 6) {
                    PackIconView(icon: microphoneIcon, size: 18)
                    Text(user.microphoneSummary)
                        .font(.callout)
                        .foregroundStyle(user.microphoneIsOff ? .red : .secondary)
                }
                Spacer()
                HStack(spacing: 6) {
                    PackIconView(icon: speakerIcon, size: 18)
                    Text(user.speakerSummary)
                        .font(.callout)
                        .foregroundStyle(user.outputMuted ? .red : .secondary)
                }
            }

            if !isOwn {
                VStack(alignment: .leading, spacing: 2) {
                    HStack {
                        Text("Volume")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Spacer()
                        Text("\(Int((volume * 100).rounded()))%")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .monospacedDigit()
                    }
                    Slider(value: $volume, in: 0...2) { editing in
                        // Apply on release, not on every frame: the core takes a
                        // command per call and a drag would flood the channel.
                        if !editing {
                            model.setUserVolume(clientId: user.id, volume: Float(volume))
                        }
                    }
                    Text("Only affects what you hear. Stored per person on this device.")
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                }
            }
        }
    }

    @ViewBuilder
    private var groups: some View {
        if !titles.isEmpty {
            section("Groups") {
                FlowLayout(spacing: 5) {
                    ForEach(titles) { group in
                        GroupChip(group: group)
                    }
                }
            }
        }

        if isOwn {
            Toggle(isOn: Binding(
                get: { user.isChannelCommander },
                set: { model.setChannelCommander($0) }
            )) {
                VStack(alignment: .leading, spacing: 1) {
                    Text("Channel commander")
                    Text("Talk to commanders in other channels")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .toggleStyle(.switch)
            .controlSize(.small)
        } else if user.isChannelCommander {
            Label("Channel commander", systemImage: "star.fill")
                .font(.callout)
                .foregroundStyle(.orange)
        }
        if user.isPrioritySpeaker {
            Label("Priority speaker", systemImage: "bolt.fill")
                .font(.callout)
                .foregroundStyle(.yellow)
        }
        if user.recording {
            Label("Recording", systemImage: "record.circle")
                .font(.callout)
                .foregroundStyle(.red)
        }
    }

    private var actions: some View {
        VStack(alignment: .leading, spacing: 8) {
            Divider()

            HStack(spacing: 8) {
                Button {
                    model.startPrivateConversation(with: user)
                } label: {
                    Label("Message", systemImage: "bubble.left")
                }
                .disabled(user.clientType != 0)

                Button {
                    model.poke(clientId: user.id, message: pokeText)
                    pokeText = ""
                } label: {
                    Label("Poke", systemImage: "hand.point.right")
                }
                .disabled(user.clientType != 0)
            }

            TextField("Poke message (optional)", text: $pokeText)
                .textFieldStyle(.roundedBorder)
                .font(.callout)
        }
    }

    private func section<Content: View>(
        _ title: String,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title)
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
            content()
        }
    }

    private func detailRow(_ label: String, _ value: String, mono: Bool = false, copyable: Bool = false) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(label)
                .font(.caption2)
                .foregroundStyle(.tertiary)
            Text(value)
                .font(mono ? .system(.caption, design: .monospaced) : .callout)
                .textSelection(.enabled)
                .lineLimit(2)
                .truncationMode(.middle)
                .contextMenu {
                    if copyable {
                        Button("Copy") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(value, forType: .string)
                        }
                    }
                }
        }
    }
}

/// One group title. The stock server's groups all have a bundled picture, and
/// the desktop client draws that rather than the name; the text only appears for
/// a custom group this build has no icon for, where it is the only identifier
/// there is.
struct GroupChip: View {
    let group: GroupEntry

    var body: some View {
        if let icon = group.packIcon {
            PackIconView(icon: icon, size: 16)
                .help(group.name)
                .accessibilityLabel(group.name)
        } else {
            Text(group.name)
                .font(.caption)
                .padding(.horizontal, 7)
                .padding(.vertical, 3)
                .background(Capsule().fill(Color.secondary.opacity(0.14)))
        }
    }
}

/// What the inspector shows when no person is selected: the channel itself.
struct ChannelDetails: View {
    let channel: ChannelEntry

    var body: some View {
        List {
            Section("Channel") {
                LabeledContent("Name", value: channel.displayName)
                if !channel.topic.isEmpty {
                    LabeledContent("Topic", value: channel.topic)
                }
                if let capacity = channel.capacityDescription {
                    LabeledContent("Slots", value: capacity)
                }
                if channel.neededTalkPower > 0 {
                    LabeledContent("Talk power", value: "\(channel.neededTalkPower)")
                }
                if channel.hasPassword {
                    Label("Password protected", systemImage: "lock.fill")
                }
                if channel.isPrivate {
                    Label("Private channel", systemImage: "eye.slash")
                }
            }
        }
        .listStyle(.inset)
    }
}

/// A wrapping row of chips. `HStack` would clip a long group list; the
/// alternatives are a `Grid` with a fixed column count (wrong for variable-width
/// titles) or this, which measures each chip and wraps when the width runs out.
struct FlowLayout: Layout {
    var spacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let maxWidth = proposal.width ?? .infinity
        var rowWidth: CGFloat = 0
        var rowHeight: CGFloat = 0
        var totalHeight: CGFloat = 0

        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if rowWidth > 0, rowWidth + spacing + size.width > maxWidth {
                totalHeight += rowHeight + spacing
                rowWidth = 0
                rowHeight = 0
            }
            rowWidth += (rowWidth > 0 ? spacing : 0) + size.width
            rowHeight = max(rowHeight, size.height)
        }
        return CGSize(width: maxWidth == .infinity ? rowWidth : maxWidth, height: totalHeight + rowHeight)
    }

    func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        var x = bounds.minX
        var y = bounds.minY
        var rowHeight: CGFloat = 0

        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > bounds.minX, x + size.width > bounds.maxX {
                x = bounds.minX
                y += rowHeight + spacing
                rowHeight = 0
            }
            subview.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
        }
    }
}
