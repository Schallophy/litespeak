import SwiftUI

// MARK: - Sheets

struct PasswordSheet: View {
    let channel: ChannelEntry
    let onJoin: (String) -> Void

    @Environment(\.dismiss) private var dismiss
    @FocusState private var focused: Bool
    @State private var password = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(channel.displayName)
                .font(.title3.weight(.semibold))
            Text("This channel is password protected.")
                .foregroundStyle(.secondary)

            SecureField("Channel password", text: $password)
                .textFieldStyle(.roundedBorder)
                .focused($focused)
                .onSubmit(join)

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Join", action: join)
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 360)
        .onAppear { focused = true }
    }

    private func join() {
        let value = password
        dismiss()
        onJoin(value)
    }
}

struct RenameSheet: View {
    /// What is being renamed. The title says so, because "Rename" alone does
    /// not say whether it is a nickname or a file.
    var title = "Nickname"
    let current: String
    let onRename: (String) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @FocusState private var focused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(title)
                .font(.title3.weight(.semibold))
            TextField(current, text: $name)
                .textFieldStyle(.roundedBorder)
                .focused($focused)
                .onSubmit(rename)

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Rename", action: rename)
                    .keyboardShortcut(.defaultAction)
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 360)
        .onAppear {
            name = current
            focused = true
        }
    }

    private func rename() {
        let value = name.trimmingCharacters(in: .whitespaces)
        guard !value.isEmpty else { return }
        dismiss()
        onRename(value)
    }
}

/// Asks for the name of a directory to create.
struct NewDirectorySheet: View {
    let onCreate: (String) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @FocusState private var focused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("New folder")
                .font(.title3.weight(.semibold))
            TextField("name", text: $name)
                .textFieldStyle(.roundedBorder)
                .focused($focused)
                .onSubmit(create)

            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("Create", action: create)
                    .keyboardShortcut(.defaultAction)
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 360)
        .onAppear { focused = true }
    }

    private func create() {
        let value = name.trimmingCharacters(in: .whitespaces)
        guard !value.isEmpty else { return }
        dismiss()
        onCreate(value)
    }
}

struct ConnectionInfoSheet: View {
    @EnvironmentObject private var model: SessionModel

    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Connection")
                .font(.title3.weight(.semibold))

            Grid(alignment: .leading, horizontalSpacing: 18, verticalSpacing: 8) {
                row("Address", model.preferences.address)
                row("State", model.connectionState.label)
                row("Server", model.snapshot.server.name)
                row("Version", model.snapshot.server.version)
                row("Platform", model.snapshot.server.platform)
                row("Clients", "\(model.snapshot.server.clientsOnline) / \(model.snapshot.server.maxClients)")

                if model.snapshot.network.measured {
                    row("Round trip", "\(model.snapshot.network.rttMs) ms ± \(model.snapshot.network.rttDevMs) ms")
                    // Split the way the official client does it, because the two
                    // directions fail for different reasons and need different
                    // fixes: incoming loss is the network or a buffer that
                    // cannot keep up, outgoing loss is usually a packet too big
                    // for the path.
                    row("Packet loss in", String(format: "%.2f%%", model.snapshot.network.packetLossIn * 100))
                    row("Packet loss out", String(format: "%.2f%%", model.snapshot.network.packetLossOut * 100))
                }

                // The server's loss figure is about packets on the wire. This
                // one is about audio the device asked for and did not get, which
                // is what a listener actually notices — a packet can arrive and
                // still be too late to use.
                row("Playback gaps", String(format: "%.1f%%", model.playbackStarvation * 100))

                row("Your client id", model.snapshot.ownClientId.map(String.init) ?? "—")
                row("Your channel", model.snapshot.currentChannel?.displayName ?? "—")
                row("Identity", model.identity == nil ? "Not generated yet" : "Stored")
            }

            if !model.unhandledEventTypes.isEmpty {
                Divider()
                Text("Event types this build does not handle: \(model.unhandledEventTypes.joined(separator: ", "))")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }

            HStack {
                Spacer()
                Button("Done") { dismiss() }
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 420)
    }

    @ViewBuilder
    private func row(_ label: String, _ value: String) -> some View {
        GridRow {
            Text(label)
                .foregroundStyle(.secondary)
            Text(value)
                .textSelection(.enabled)
        }
    }
}
