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
    let current: String
    let onRename: (String) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @FocusState private var focused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Nickname")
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
                    row("Packet loss", String(format: "%.1f%%", model.snapshot.network.packetLoss * 100))
                }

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
