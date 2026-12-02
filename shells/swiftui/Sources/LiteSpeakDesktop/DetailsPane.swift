import SwiftUI

// MARK: - Details

/// The selected person, laid out like the official client's info panel.
///
/// The official panel is a block of labelled facts with the client's own marks
/// beside them — the player ball and badge artwork on the left, the nickname on
/// the right, then `Version`, `Online since`, `Badge Showcase`, `Server Groups`,
/// `Channel Group` and the audio state. This keeps that order and that wording
/// so the same person reads the same in either client, while the surrounding
/// window stays the three-column layout rather than a single pane.
struct UserDetails: View {
    @EnvironmentObject private var model: SessionModel
    let user: UserEntry
    let isOwn: Bool

    @State private var pokeText = ""
    @State private var volume: Double = 1.0
    @State private var volumeLoaded = false

    // Which admin sheet is open. One at a time: each acts on the person this
    // pane is showing.
    @State private var moderating = false
    @State private var moving = false
    @State private var grouping = false
    @State private var describing = false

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

    private var badges: [String] {
        user.signedBadges.filter { BadgeCatalog.hasArtwork($0) }
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                header
                facts
                badgeShowcase
                serverGroups
                channelGroup
                flags
                audio
                if !user.description.isEmpty {
                    labelled("Description") {
                        Text(user.description)
                            .font(.callout)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                if !isOwn {
                    actions
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 14)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        // A click anywhere in this pane takes the focus off the composer, the
        // same as a click in the other two columns.
        .simultaneousGesture(
            TapGesture().onEnded { model.resignComposerFocus() }
        )
        .onAppear {
            guard !volumeLoaded else { return }
            volumeLoaded = true
            volume = model.userVolume(clientId: user.id)
        }
        .onChange(of: user.id) { _, _ in
            volume = model.userVolume(clientId: user.id)
            volumeLoaded = true
        }
        .sheet(isPresented: $moderating) {
            ModerateSheet(user: user).environmentObject(model)
        }
        .sheet(isPresented: $moving) {
            MoveClientSheet(user: user).environmentObject(model)
        }
        .sheet(isPresented: $grouping) {
            GroupSheet(user: user).environmentObject(model)
        }
        .sheet(isPresented: $describing) {
            DescriptionSheet(user: user).environmentObject(model)
        }
    }

    // MARK: Header

    /// The name with the client's own marks to its left, as the official panel
    /// opens: player ball, then the badges it wears.
    private var header: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                MemberStatusBadge(member: user, size: 22)
                Text(user.name)
                    .font(.title3.weight(.semibold))
                    .foregroundStyle(.link)
                    .lineLimit(1)
                if isOwn {
                    Text("you")
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                }
                Spacer(minLength: 0)
            }

            if !badges.isEmpty {
                HStack(spacing: 3) {
                    // The header strip is the official client's badge line: one
                    // picture per badge, names in the Badge Showcase below.
                    ForEach(badges, id: \.self) { uuid in
                        BadgeIcon(uuid: uuid, size: 16)
                    }
                }
            }

            if let channelName {
                HStack(spacing: 4) {
                    Image(systemName: "arrow.turn.down.right")
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                    Text(channelName)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
        }
    }

    // MARK: Facts

    private var facts: some View {
        VStack(alignment: .leading, spacing: 3) {
            if let version = user.versionSummary {
                // `3.6.2 [Stable] Windows`, as the official client prints it.
                fact("Version:", version, copyable: true)
            }
            if user.connectedSince > 0 {
                // A duration that ticks: the start time is a timestamp, and a
                // row frozen at a clock time makes the reader do the subtraction.
                TimelineView(.periodic(from: .now, by: 1)) { context in
                    fact("Online since:", UserEntry.onlineDuration(
                        since: user.connectedSince,
                        at: context.date
                    ))
                }
            }
            fact("Unique ID:", user.uid.isEmpty ? "Unknown" : user.uid, mono: true, copyable: true)
        }
    }

    // MARK: Badges

    @ViewBuilder
    private var badgeShowcase: some View {
        if !badges.isEmpty {
            labelled("Badge Showcase:") {
                VStack(alignment: .leading, spacing: 5) {
                    ForEach(badges, id: \.self) { uuid in
                        BadgeRow(uuid: uuid)
                    }
                }
            }
        }
    }

    // MARK: Groups

    @ViewBuilder
    private var serverGroups: some View {
        let groups = model.snapshot.serverGroups(of: user)
        if !groups.isEmpty {
            labelled("Server Groups:") {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(groups) { group in
                        // A moderator can take a server group away; the official
                        // client puts this in the member's context menu, and a
                        // right-click on the row that lists the groups is where
                        // someone looks for it.
                        GroupLine(group: group)
                            .contextMenu {
                                if !isOwn {
                                    Button("Remove \(group.name)") {
                                        model.run(.removeServerGroup(
                                            groupId: group.id,
                                            clientDbId: user.databaseId
                                        ))
                                    }
                                }
                            }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private var channelGroup: some View {
        if let group = model.snapshot.channelGroup(of: user) {
            labelled("Channel Group:") {
                GroupLine(group: group)
            }
        }
    }

    // MARK: Flags

    @ViewBuilder
    private var flags: some View {
        if user.isChannelCommander || user.isPrioritySpeaker || user.recording {
            VStack(alignment: .leading, spacing: 4) {
                if user.isChannelCommander {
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
        }

        if isOwn {
            // Two switches, because they are two facts. The flag makes this
            // client a *target*; it does not move this client's own voice. The
            // official client pairs the same flag with a whisper hotkey, and
            // calling the first one "talk to commanders" was simply wrong.
            Toggle(isOn: Binding(
                get: { user.isChannelCommander },
                set: { model.setChannelCommander($0) }
            )) {
                VStack(alignment: .leading, spacing: 1) {
                    Text("Channel commander")
                    Text("Other commanders can whisper to you")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .toggleStyle(.switch)
            .controlSize(.small)

            Toggle(isOn: Binding(
                get: { model.isWhisperingToCommanders },
                set: { model.setCommanderWhisper($0) }
            )) {
                VStack(alignment: .leading, spacing: 1) {
                    Text("Commander channel")
                    Text("Send your voice to commanders instead of this channel")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .toggleStyle(.switch)
            .controlSize(.small)
            .disabled(!user.isChannelCommander)
        }
    }

    // MARK: Audio

    /// The official panel's audio line: one mark, one sentence. The volume
    /// slider is ours — the server has no say in what you hear, and the official
    /// client puts it in a separate dialog.
    private var audio: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 6) {
                PackIconView(icon: microphoneIcon, size: 18)
                Text(user.microphoneSummary)
                    .font(.callout)
                    .foregroundStyle(user.microphoneIsOff ? .red : .primary)
                Spacer(minLength: 0)
            }
            HStack(spacing: 6) {
                PackIconView(icon: speakerIcon, size: 18)
                Text(user.speakerSummary)
                    .font(.callout)
                    .foregroundStyle(user.outputMuted ? .red : .primary)
                Spacer(minLength: 0)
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

    // MARK: Actions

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

            moderation
        }
    }

    /// The administrative actions the official client's member menu offers.
    ///
    /// Not hidden behind a permission check: the server decides per command and
    /// answers with its own wording, which lands in the banner. A client can be
    /// granted one of these without holding a group called "Admin", so guessing
    /// from the group list would hide a button that works.
    @ViewBuilder
    private var moderation: some View {
        Divider()

        HStack(spacing: 8) {
            Button("Kick, ban or complain…") { moderating = true }
            Button("Move to channel…") { moving = true }
            Button("Groups…") { grouping = true }
        }
        .controlSize(.small)

        Button("Edit description…") { describing = true }
            .controlSize(.small)
    }

    // MARK: Building blocks

    /// A label and its content, in the official panel's shape: the label is a
    /// quiet line above, the value sits under it.
    private func labelled<Content: View>(
        _ title: String,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title)
                .font(.callout.weight(.semibold))
                .foregroundStyle(.secondary)
            content()
        }
    }

    /// `Version:` and its value on one line, the label dimmed and the value
    /// selectable — the official panel prints them inline, not stacked.
    private func fact(
        _ label: String,
        _ value: String,
        mono: Bool = false,
        copyable: Bool = false
    ) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text(label)
                .font(.callout.weight(.semibold))
                .foregroundStyle(.secondary)
            Text(value)
                .font(mono ? .system(.callout, design: .monospaced) : .callout)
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
            Spacer(minLength: 0)
        }
    }
}

/// One group with its bundled picture, as the official panel lists them.
struct GroupLine: View {
    let group: GroupEntry

    var body: some View {
        HStack(spacing: 6) {
            if let icon = group.packIcon {
                PackIconView(icon: icon, size: 16)
            }
            Text(group.name)
                .font(.callout)
                .lineLimit(1)
        }
        .help(group.name)
    }
}

/// One group title as a chip. Kept for the channel pane, where several fit on a
/// line and a stacked list would waste the column.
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

/// What the details pane shows when no person is selected: the channel itself.
struct ChannelDetails: View {
    @EnvironmentObject private var model: SessionModel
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
        .simultaneousGesture(
            TapGesture().onEnded { model.resignComposerFocus() }
        )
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
