import SwiftUI

// MARK: - Chat

struct ChatDetailView: View {
    @EnvironmentObject private var model: SessionModel
    @FocusState private var composerFocused: Bool

    private var channel: ChannelEntry? {
        model.focusedChannel
    }

    var body: some View {
        VStack(spacing: 0) {
            channelHeader
            Divider()
            transcript
            Divider()
            composer
        }
        .background(Color(nsColor: .textBackgroundColor))
        .onChange(of: model.phase) { _, phase in
            if phase == .session {
                composerFocused = true
            }
        }
    }

    private var channelHeader: some View {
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
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 14)
    }

    private var transcript: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    if model.messages.isEmpty {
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
            .onChange(of: model.messages.count) { _, _ in
                withAnimation(.easeOut(duration: 0.15)) {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            }
            .onAppear {
                proxy.scrollTo("bottom", anchor: .bottom)
            }
        }
    }

    private var composer: some View {
        HStack(alignment: .bottom, spacing: 8) {
            TextField("Message", text: $model.draft, axis: .vertical)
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
            }
            .buttonStyle(.plain)
            .foregroundStyle(canSend ? Color.litespeakAccent : Color.secondary)
            .disabled(!canSend)
            .help("Send")
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(.bar)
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
        for message in model.messages {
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
            if let channel = model.focusedChannel {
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

