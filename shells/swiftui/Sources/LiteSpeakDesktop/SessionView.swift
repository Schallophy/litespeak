import SwiftUI

/// The main window: sidebar, chat, details.
///
/// A `NavigationSplitView` gives the sidebar, and the chat and the details pane
/// sit in an `HSplitView` beside it. The details pane is a plain view rather
/// than the system inspector on purpose: the inspector is built on a visual
/// effect material, which makes it the one part of the window that ignores the
/// rest of the layout when the app is asked to draw in a fixed appearance (an
/// offscreen render, a screenshot, a print), and it also owns its own collapse
/// animation. An `HSplitView` is the same resizable column without either.
struct SessionView: View {
    @EnvironmentObject private var model: SessionModel
    @State private var columnVisibility: NavigationSplitViewVisibility = .all
    @State private var showDetails = true
    @State private var showConnectionInfo = false
    @State private var showRename = false

    /// The toolbar mirrors the member row's precedence: device off, then the
    /// mute button, then the plain capture / volume mark.
    private var microphoneIcon: PackIcon {
        if !model.snapshot.inputHardwareEnabled { return .hardwareInputMuted }
        if model.snapshot.inputMuted { return .inputMuted }
        return .capture
    }

    private var speakerIcon: PackIcon {
        if !model.snapshot.outputHardwareEnabled { return .hardwareOutputMuted }
        if model.snapshot.outputMuted { return .outputMuted }
        return .volume
    }

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 240, ideal: 280, max: 380)
                .onChange(of: model.selectedChannelID) { _, value in
                    // Picking a channel is also "stop showing that person":
                    // the details pane answers one question at a time, and a
                    // channel row that leaves a person's details on screen
                    // reads as a bug.
                    if value != nil { model.clearUserSelection() }
                }
        } detail: {
            HSplitView {
                ChatDetailView()
                    .frame(minWidth: 420, idealWidth: 620, maxWidth: .infinity, maxHeight: .infinity)

                if showDetails {
                    DetailsPane()
                        .frame(minWidth: 250, idealWidth: 300, maxWidth: 420, maxHeight: .infinity)
                }
            }
        }
        .toolbar {
            ToolbarItemGroup(placement: .navigation) {
                Button {
                    showDetails.toggle()
                } label: {
                    Label("Details", systemImage: "sidebar.right")
                }
                .help("Show details for the selected person")
            }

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
                .help(model.isMicrophoneMuted ? "Unmute the microphone" : "Mute the microphone")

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
                    "Nobody selected",
                    systemImage: "person.crop.circle",
                    description: Text("Pick a person in the channel list.")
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
