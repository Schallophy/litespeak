import SwiftUI

// MARK: - Inspector

struct InspectorView: View {
    @EnvironmentObject private var model: SessionModel

    var body: some View {
        List {
            Section {
                ForEach(model.focusedMembers) { member in
                    MemberRow(member: member, isOwn: member.id == model.snapshot.ownClientId)
                }
            } header: {
                HStack {
                    Text("In this channel")
                    Spacer()
                    Text("\(model.focusedMembers.count)")
                        .foregroundStyle(.tertiary)
                        .monospacedDigit()
                }
            }

            if let channel = model.focusedChannel {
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

            if !model.ownServerGroupNames.isEmpty {
                Section("Your groups") {
                    ForEach(model.ownServerGroupNames, id: \.self) { name in
                        Text(name)
                    }
                }
            }
        }
        .listStyle(.inset)
        .navigationTitle("Members")
    }
}

struct MemberRow: View {
    let member: UserEntry
    let isOwn: Bool

    var body: some View {
        HStack(spacing: 8) {
            Avatar(name: member.name, talking: member.talking, size: 26)

            VStack(alignment: .leading, spacing: 1) {
                HStack(spacing: 4) {
                    Text(member.name)
                        .lineLimit(1)
                    if isOwn {
                        Text("you")
                            .font(.caption2)
                            .foregroundStyle(.tertiary)
                    }
                }
                if member.away, !member.awayMessage.isEmpty {
                    Text(member.awayMessage)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }

            Spacer(minLength: 4)

            if member.isPrioritySpeaker {
                Image(systemName: "bolt.fill")
                    .font(.caption2)
                    .foregroundStyle(.yellow)
                    .help("Priority speaker")
            }
            if member.isChannelCommander {
                Image(systemName: "star.fill")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .help("Channel commander")
            }
            if member.recording {
                Image(systemName: "record.circle")
                    .font(.caption2)
                    .foregroundStyle(.red)
                    .help("Recording")
            }
            StatusDot(state: member.status)
        }
        .contextMenu {
            if !isOwn {
                Button("Poke…") {}
                    .disabled(true)
            }
            if member.awayMessage.isEmpty {
                Text("Available")
            } else {
                Text(member.awayMessage)
            }
        }
    }
}

