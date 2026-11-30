import LiteSpeak
import SwiftUI

/// The first screen. A native macOS form: a label column, a field column, and a
/// footer with the library versions. Recent servers are a menu on the address
/// field rather than a separate list, because that is where a Mac user looks.
struct ConnectView: View {
    @EnvironmentObject private var model: SessionModel
    @FocusState private var focusedField: Field?

    private enum Field {
        case address
        case nickname
    }

    private var canConnect: Bool {
        !model.preferences.address.trimmingCharacters(in: .whitespaces).isEmpty
            && !model.preferences.nickname.trimmingCharacters(in: .whitespaces).isEmpty
    }

    var body: some View {
        VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 26) {
                header
                form
                if !recentServers.isEmpty {
                    recentList
                }
            }
            .frame(maxWidth: 480, alignment: .leading)
            .padding(.horizontal, 40)
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            Divider()
            footer
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .onAppear {
            focusedField = model.preferences.address.isEmpty ? .address : .nickname
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Connect")
                .font(.largeTitle.weight(.semibold))
            Text("Join a TeamSpeak 3 server.")
                .foregroundStyle(.secondary)
        }
    }

    private var form: some View {
        VStack(alignment: .leading, spacing: 16) {
            LabeledContent("Server") {
                HStack(spacing: 6) {
                    TextField("host or host:port", text: $model.preferences.address)
                        .textFieldStyle(.roundedBorder)
                        .focused($focusedField, equals: .address)
                        .onSubmit { focusedField = .nickname }

                    if !recentServers.isEmpty {
                        Menu {
                            ForEach(recentServers) { server in
                                Button("\(server.address) — \(server.nickname)") {
                                    model.preferences.address = server.address
                                    model.preferences.nickname = server.nickname
                                    focusedField = .nickname
                                }
                            }
                        } label: {
                            Image(systemName: "clock.arrow.circlepath")
                        }
                        .menuStyle(.borderlessButton)
                        .menuIndicator(.hidden)
                        .fixedSize()
                        .help("Recent servers")
                    }
                }
            }

            LabeledContent("Nickname") {
                TextField("your name", text: $model.preferences.nickname)
                    .textFieldStyle(.roundedBorder)
                    .focused($focusedField, equals: .nickname)
                    .onSubmit {
                        if canConnect { model.connect() }
                    }
            }

            HStack {
                Spacer()
                Button("Connect") {
                    model.connect()
                }
                .keyboardShortcut(.defaultAction)
                .disabled(!canConnect)
            }
        }
    }

    private var recentServers: [RecentServer] {
        model.preferences.recents
    }

    private var recentList: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Recent")
                .font(.headline)
                .foregroundStyle(.secondary)

            ForEach(recentServers) { server in
                Button {
                    model.preferences.address = server.address
                    model.preferences.nickname = server.nickname
                    model.connect()
                } label: {
                    HStack(spacing: 10) {
                        Image(systemName: "server.rack")
                            .foregroundStyle(.secondary)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(server.address)
                            Text(server.nickname)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Text(server.lastUsed, style: .relative)
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    }
                    .contentShape(Rectangle())
                    .padding(.vertical, 4)
                }
                .buttonStyle(.plain)
            }
        }
    }

    private var footer: some View {
        HStack {
            Text(model.connectionState.label)
                .foregroundStyle(model.connectionState == .offline ? .secondary : .primary)
            Spacer()
            Text(Self.buildLine)
                .font(.caption)
                .foregroundStyle(.secondary)
                .textSelection(.enabled)
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 10)
    }

    private static let buildLine: String = {
        let info = Bridge.info()
        let core = info["core"] as? String ?? "unknown core"
        let library = info["tsclientlib"] as? String ?? ""
        return library.isEmpty ? core : "core \(core) · tsclientlib \(library)"
    }()
}
