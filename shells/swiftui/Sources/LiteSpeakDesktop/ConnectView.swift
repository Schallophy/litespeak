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
        case password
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
                        .onChange(of: model.preferences.address) { _, address in
                            // Each server has its own passwords, so switching
                            // the address swaps the whole set rather than
                            // leaving the previous server's password behind.
                            model.loadSecrets(for: address)
                        }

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

            LabeledContent("Password") {
                SecureField("server password", text: secretBinding(.serverPassword))
                    .textFieldStyle(.roundedBorder)
                    .focused($focusedField, equals: .password)
            }

            if model.showsAdvancedConnectFields {
                LabeledContent("Channel") {
                    TextField("default channel", text: $model.preferences.channel)
                        .textFieldStyle(.roundedBorder)
                }

                LabeledContent("Channel password") {
                    SecureField("channel password", text: secretBinding(.channelPassword))
                        .textFieldStyle(.roundedBorder)
                }

                LabeledContent("Privilege key") {
                    SecureField("privilege key", text: secretBinding(.privilegeKey))
                        .textFieldStyle(.roundedBorder)
                }
            }

            Button {
                model.showsAdvancedConnectFields.toggle()
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: "chevron.right")
                        .rotationEffect(.degrees(model.showsAdvancedConnectFields ? 90 : 0))
                        .foregroundStyle(.secondary)
                    Text("More options")
                }
                .font(.callout)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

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

    /// Binds a secret field to the model's secret dictionary.
    ///
    /// The model owns the value so the Keychain can fill it in after the form is
    /// already on screen; the field itself cannot own it, or that write would
    /// be lost.
    private func secretBinding(_ kind: SecretStore.Kind) -> Binding<String> {
        Binding(
            get: { model.secrets[kind] ?? "" },
            set: { model.setSecret($0, for: kind) }
        )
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
