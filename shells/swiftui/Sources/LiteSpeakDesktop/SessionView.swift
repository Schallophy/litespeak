import SwiftUI

/// The main window: one full-width top bar, then the three columns.
///
/// **Not a `NavigationSplitView`.** That container puts a sidebar-toggle button in
/// the toolbar and splits the toolbar into per-column sections, so the top bar
/// changes shape as the columns resize and the window carries a control this
/// layout does not want. A plain `VStack` with the toolbar attached to the root
/// view gives one continuous bar across the whole window, and the columns below
/// are an `HSplitView`, which is the same resizable layout without the container's
/// own chrome.
struct SessionView: View {
    @EnvironmentObject private var model: SessionModel
    @AppStorage("showDetails") private var showDetails = true
    @State private var showConnectionInfo = false
    @State private var showRename = false

    /// The toolbar mirrors the member row's precedence: device off, then the
    /// mute button, then the plain capture / volume mark.
    private var microphoneIcon: PackIcon {
        if !model.snapshot.inputHardwareEnabled { return .hardwareInputMuted }
        if model.snapshot.inputMuted { return .inputMuted }
        return .capture
    }

    /// The microphone button's tooltip: why it is not working, if it is not.
    private var microphoneHelp: String {
        if let problem = model.microphoneProblem { return problem }
        return model.isMicrophoneMuted ? "Unmute the microphone" : "Mute the microphone"
    }

    private var speakerIcon: PackIcon {
        if !model.snapshot.outputHardwareEnabled { return .hardwareOutputMuted }
        if model.snapshot.outputMuted { return .outputMuted }
        return .volume
    }

    var body: some View {
        HSplitView {
            SidebarView()
                .frame(minWidth: 240, idealWidth: 280, maxWidth: 380, maxHeight: .infinity)

            ChatDetailView()
                .frame(minWidth: 420, idealWidth: 620, maxWidth: .infinity, maxHeight: .infinity)

            if showDetails {
                DetailsPane()
                    .frame(minWidth: 250, idealWidth: 300, maxWidth: 420, maxHeight: .infinity)
            }
        }
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                // The same pack marks the Android shell's mic bar draws, on the
                // same dark plate: the pack's colours are baked in and it was
                // drawn for a dark client, so a tinted SF Symbol would be a
                // different picture for the same state.
                Button {
                    model.toggleMicrophone()
                } label: {
                    PackIconView(icon: microphoneIcon, size: 18)
                        .padding(4)
                        .background(IconPlate.color)
                        .clipShape(RoundedRectangle(cornerRadius: 5, style: .continuous))
                }
                .help(microphoneHelp)

                Button {
                    model.toggleSpeaker()
                } label: {
                    PackIconView(icon: speakerIcon, size: 18)
                        .padding(4)
                        .background(IconPlate.color)
                        .clipShape(RoundedRectangle(cornerRadius: 5, style: .continuous))
                }
                .help(model.isSpeakerMuted ? "Unmute the speaker" : "Mute the speaker")

                Menu {
                    Section(model.serverTitle) {
                        Text(model.preferences.address)
                        if model.isOnline {
                            Text("\(model.snapshot.server.clientsOnline) of \(model.snapshot.server.maxClients) online")
                        }
                    }

                    Divider()

                    Toggle("Away", isOn: Binding(
                        get: { model.snapshot.away },
                        set: { model.setAway($0) }
                    ))

                    Divider()

                    Button("Copy server address") { model.copyServerAddress() }
                    Button("Connection info…") { showConnectionInfo = true }
                    Button("Leave server") { model.leave() }
                } label: {
                    Label("Server", systemImage: "ellipsis.circle")
                }
            }
        }
        .navigationTitle(model.serverTitle)
        .navigationSubtitle(model.connectionState.label)
        .sheet(item: $model.passwordPrompt) { channel in
            PasswordSheet(channel: channel) { password in
                model.join(channel, password: password)
            }
        }
        .sheet(isPresented: $showConnectionInfo) {
            ConnectionInfoSheet()
                .environmentObject(model)
        }
        .sheet(isPresented: $showRename) {
            RenameSheet(current: model.ownDisplayName) { name in
                model.setNickname(name)
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: .renameNickname)) { _ in
            showRename = true
        }
    }
}

/// The right column: the selected person, or the channel when nobody is picked.
struct DetailsPane: View {
    @EnvironmentObject private var model: SessionModel

    var body: some View {
        Group {
            if let user = model.selectedUser {
                UserDetails(user: user, isOwn: user.id == model.snapshot.ownClientId)
            } else if let channel = model.focusedChannel {
                ChannelDetails(channel: channel)
            } else {
                ContentUnavailableView(
                    "Nothing selected",
                    systemImage: "person.crop.circle",
                    description: Text("Pick a person or a channel.")
                )
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(nsColor: .windowBackgroundColor))
        .overlay(alignment: .leading) {
            Rectangle()
                .fill(.separator)
                .frame(width: 1)
        }
    }
}
