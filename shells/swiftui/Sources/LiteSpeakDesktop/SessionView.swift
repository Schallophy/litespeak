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
        // The title bar is a band of its own across the top, and the title
        // sits below it in the head of the left column — the arrangement the
        // official client uses.
        //
        // The title is therefore *not* a navigation title: SwiftUI would put
        // one in the toolbar, and the sidebar's header already carries it. A
        // hidden toolbar background would let the columns run up under the
        // traffic lights instead, which is a different arrangement.
        //
        // The band is an explicit colour rather than the `.bar` material: the
        // material is translucent, so on a flat window it renders the colour of
        // whatever is behind it, and the band disappears into the columns. The
        // columns below use three different backgrounds, and the band has to
        // be a fourth thing that reads as "above them".
        .toolbarBackground(ToolbarBand.color, for: .windowToolbar)
        .toolbarColorScheme(.dark, for: .windowToolbar)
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
