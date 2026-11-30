import SwiftUI

/// The main window: a native macOS three-pane layout, so the sidebar and the
/// inspector behave like every other Mac app (collapse, resize, keyboard focus).
struct SessionView: View {
    @EnvironmentObject private var model: SessionModel
    @State private var columnVisibility: NavigationSplitViewVisibility = .all
    @State private var showInspector = true
    @State private var showConnectionInfo = false
    @State private var showRename = false

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 220, ideal: 260, max: 340)
        } detail: {
            ChatDetailView()
        }
        .inspector(isPresented: $showInspector) {
            InspectorView()
                .inspectorColumnWidth(min: 220, ideal: 260, max: 360)
        }
        .toolbar {
            ToolbarItemGroup(placement: .navigation) {
                Button {
                    showInspector.toggle()
                } label: {
                    Label("Members", systemImage: "person.2")
                }
                .help("Show the people in this channel")
            }

            ToolbarItemGroup(placement: .primaryAction) {
                Button {
                    model.toggleMicrophone()
                } label: {
                    Label(
                        model.isMicrophoneMuted ? "Unmute" : "Mute",
                        systemImage: model.isMicrophoneMuted ? "mic.slash.fill" : "mic.fill"
                    )
                }
                .help(model.isMicrophoneMuted ? "Unmute the microphone" : "Mute the microphone")

                Button {
                    model.toggleSpeaker()
                } label: {
                    Label(
                        model.isSpeakerMuted ? "Unmute speaker" : "Mute speaker",
                        systemImage: model.isSpeakerMuted ? "speaker.slash.fill" : "speaker.wave.2.fill"
                    )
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
