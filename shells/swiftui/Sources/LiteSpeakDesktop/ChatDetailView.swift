import SwiftUI

// MARK: - Chat

struct ChatDetailView: View {
    @EnvironmentObject private var model: SessionModel
    @FocusState private var composerFocused: Bool

    /// Whether the file panel is open.
    @AppStorage("showFiles") private var showsFiles = false

    private var channel: ChannelEntry? {
        model.conversationChannel
    }

    private var privatePeer: UserEntry? {
        model.openConversationPeer
    }

    var body: some View {
        VStack(spacing: 0) {
            channelHeader
            Divider()
            transcript
            if showsFiles {
                Divider()
                FilesPanel()
                    .frame(height: 260)
            }
            Divider()
            composer
        }
        .background(Color(nsColor: .textBackgroundColor))
        .onChange(of: model.phase) { _, phase in
            if phase == .session {
                composerFocused = true
            }
        }
        // Anything clicked outside the composer asks it to give up focus — a
        // channel, a person, or the blank space in either side column.
        .onChange(of: model.focusResignRequest) { _, _ in
            composerFocused = false
        }
        .onChange(of: showsFiles) { _, isShown in
            // The list is asked for when the panel opens, not on every tick:
            // the panel would otherwise re-list the channel forever.
            if isShown {
                model.listFiles()
            }
        }
        .onChange(of: model.visibleFilesChannelID) { _, _ in
            if showsFiles {
                model.listFiles()
            }
        }
    }

    @ViewBuilder
    private var channelHeader: some View {
        if let privatePeer {
            HStack(spacing: 10) {
                Avatar(name: privatePeer.name, talking: privatePeer.talking, size: 30)

                VStack(alignment: .leading, spacing: 2) {
                    Text(privatePeer.name)
                        .font(.title3.weight(.semibold))
                        .lineLimit(1)
                    Text("Direct messages")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }

                Spacer()

                Button("Back to channel") { model.closePrivateConversation() }
                    .controlSize(.small)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
        } else {
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(channel?.displayName ?? "No channel")
                        .font(.title2.weight(.semibold))

                    if let topic = channel?.topic, !topic.isEmpty {
                        Text(topic)
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    } else {
                        Text("No topic set")
                            .font(.callout)
                            .foregroundStyle(.tertiary)
                    }
                }

                Spacer()

                if channel?.id != model.snapshot.ownChannelId, let channel {
                    Button("Join") { model.join(channel) }
                        .controlSize(.small)
                }

                Button {
                    showsFiles.toggle()
                } label: {
                    Label("Files", systemImage: "folder")
                        .labelStyle(.iconOnly)
                }
                .controlSize(.small)
                .help("Show the files of this channel")
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
        }
    }

    private var transcript: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    if model.visibleMessages.isEmpty {
                        EmptyTranscript()
                            .padding(.top, 40)
                    }

                    ForEach(groupedMessages, id: \.day) { group in
                        DaySeparator(day: group.day)
                        ForEach(group.messages) { message in
                            MessageRow(message: message, isOwn: message.isMine)
                        }
                    }

                    Color.clear.frame(height: 1).id("bottom")
                }
                .padding(.horizontal, 20)
                .padding(.bottom, 12)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .onChange(of: model.visibleMessages.count) { _, _ in
                withAnimation(.easeOut(duration: 0.15)) {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            }
            .onChange(of: model.openConversationWith) { _, _ in
                proxy.scrollTo("bottom", anchor: .bottom)
            }
            .onAppear {
                proxy.scrollTo("bottom", anchor: .bottom)
            }
            // Clicking the transcript — a message or the empty space below the
            // last one — takes the focus off the composer. `simultaneousGesture`
            // rather than `gesture` so the scroll view still handles dragging.
            .simultaneousGesture(
                TapGesture().onEnded { model.resignComposerFocus() }
            )
        }
    }

    private var composer: some View {
        // Centred, not bottom-aligned: the field grows upward as the message
        // gets longer, and the button should stay on the bar's centre line
        // rather than follow the field's bottom edge down.
        HStack(alignment: .center, spacing: 8) {
            TextField(
                privatePeer.map { "Message \($0.name)" } ?? "Message",
                text: $model.draft,
                axis: .vertical
            )
                .textFieldStyle(.plain)
                .lineLimit(1...6)
                .focused($composerFocused)
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(Color(nsColor: .controlBackgroundColor))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(composerFocused ? Color.litespeakAccent : .clear, lineWidth: 1)
                )
                .onSubmit(send)

            Button(action: send) {
                Image(systemName: "arrow.up.circle.fill")
                    .font(.title2)
                    // A fixed box, so the button is centred on the bar rather
                    // than on whatever height the field currently has. The field
                    // grows upward as the message gets longer; the button stays
                    // on the bar's centre line.
                    .frame(width: 30, height: 30)
            }
            .buttonStyle(.plain)
            .foregroundStyle(canSend ? Color.litespeakAccent : Color.secondary)
            .disabled(!canSend)
            .help("Send")
        }
        .padding(.horizontal, 16)
        // The same fixed height as the sidebar's footer: the two bars sit at the
        // bottom of their columns, and their top edges have to line up.
        .frame(height: Theme.footerHeight)
        .background(.bar)
        // Drawn for the same reason as the sidebar's: the material's own edge is
        // not reliable against a different background, and the two bars have to
        // read as one line.
        .overlay(alignment: .top) {
            Rectangle()
                .fill(.separator)
                .frame(height: 1)
        }
    }

    private var canSend: Bool {
        !model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private func send() {
        guard canSend else { return }
        model.send()
    }

    struct MessageGroup {
        let day: Date
        var messages: [ChatMessage]
    }

    private var groupedMessages: [MessageGroup] {
        var groups: [MessageGroup] = []
        let calendar = Calendar.current
        for message in model.visibleMessages {
            let day = calendar.startOfDay(for: message.timestamp ?? message.receivedAt)
            if let last = groups.last, calendar.isDate(last.day, inSameDayAs: day) {
                groups[groups.count - 1].messages.append(message)
            } else {
                groups.append(MessageGroup(day: day, messages: [message]))
            }
        }
        return groups
    }
}

struct EmptyTranscript: View {
    @EnvironmentObject private var model: SessionModel

    var body: some View {
        VStack(spacing: 8) {
            Image(systemName: "bubble.left.and.bubble.right")
                .font(.system(size: 28))
                .foregroundStyle(.tertiary)
            Text("No messages yet")
                .font(.headline)
                .foregroundStyle(.secondary)
            if let peer = model.openConversationPeer {
                Text("Messages with \(peer.name) appear here.")
                    .font(.callout)
                    .foregroundStyle(.tertiary)
            } else if let channel = model.conversationChannel {
                Text("Messages in \(channel.displayName) appear here.")
                    .font(.callout)
                    .foregroundStyle(.tertiary)
            }
        }
        .frame(maxWidth: .infinity)
    }
}

struct DaySeparator: View {
    let day: Date

    var body: some View {
        HStack(spacing: 8) {
            Rectangle().fill(.separator).frame(height: 1)
            Text(day, format: .dateTime.weekday(.wide).month().day())
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize()
            Rectangle().fill(.separator).frame(height: 1)
        }
        .padding(.vertical, 10)
    }
}

struct MessageRow: View {
    let message: ChatMessage
    let isOwn: Bool

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            if isOwn { Spacer(minLength: 60) }

            if !isOwn {
                Avatar(name: message.sender, size: 26)
            }

            VStack(alignment: isOwn ? .trailing : .leading, spacing: 3) {
                HStack(spacing: 6) {
                    if !isOwn {
                        Text(message.sender)
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                    }
                    Text(message.displayTime)
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                        .monospacedDigit()
                }

                Text(message.text)
                    .textSelection(.enabled)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(isOwn
                                  ? Color.litespeakAccent.opacity(0.16)
                                  : Color(nsColor: .controlBackgroundColor))
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .strokeBorder(message.isPoke ? Color.orange.opacity(0.6) : .clear, lineWidth: 1)
                    )
                    .frame(maxWidth: 460, alignment: isOwn ? .trailing : .leading)
            }

            if !isOwn { Spacer(minLength: 60) }
        }
        .padding(.vertical, 4)
        .frame(maxWidth: .infinity, alignment: isOwn ? .trailing : .leading)
    }
}

