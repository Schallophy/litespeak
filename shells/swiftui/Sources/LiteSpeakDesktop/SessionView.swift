import SwiftUI

/// The main window: one full-width top bar, then the three columns.
///
/// **Not a `NavigationSplitView`.** That container puts a sidebar-toggle button in
/// the toolbar and splits the toolbar into per-column sections, so the top bar
/// changes shape as the columns resize and the window carries a control this
/// layout does not want. The bar and the columns are both plain views here, so
/// the bar spans the window and the columns start below it.
///
/// **The top bar is not the system's toolbar either.** The system's toolbar is
/// a `fullSizeContentView` title bar: content runs underneath it, so the
/// columns' dividers run all the way to the top edge of the window and the bar
/// reads as three columns with traffic lights floating over them. The bar is
/// drawn here instead, which is what keeps it one strip across the whole width,
/// with a separator under it and the columns starting below that.
struct SessionView: View {
    @EnvironmentObject private var model: SessionModel
    @AppStorage("showDetails") private var showDetails = true
    @State private var showConnectionInfo = false
    @State private var showRename = false

    /// The strip's height.
    ///
    /// It is taller than the system's 32pt title bar, and the traffic lights
    /// stay where the system puts them: their centres are 16pt from the window's
    /// top edge. So the strip's contents are aligned to that same 16pt centre
    /// line rather than to the middle of a taller strip — otherwise the lights
    /// sit high above the title and the bar reads as misaligned.
    private let topBarHeight: CGFloat = 44

    /// The traffic lights' centre line, from the window's top edge. The system
    /// fixes this: a standard title bar is 32pt tall with the lights' centres
    /// at 16pt.
    private let trafficLightCentre: CGFloat = 16

    var body: some View {
        VStack(spacing: 0) {
            topBar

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
        }
        // The window keeps a title bar's safe area even with the bar hidden,
        // which would push the strip down and leave a gap above it. The strip
        // is the top of the window, so the whole stack starts at y=0 and the
        // system's traffic lights are drawn over the strip's left end.
        .ignoresSafeArea(edges: .top)
        .navigationTitle(model.serverTitle)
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

    /// One strip across the whole window, above all three columns.
    ///
    /// The traffic lights are drawn by the system over the left end of it, so
    /// the title starts clear of them. The strip is the window's drag handle —
    /// the title bar normally is, and a hidden title bar leaves nothing else.
    private var topBar: some View {
        ZStack {
            // The strip is the window's drag handle: the title bar normally is,
            // and it is hidden here so the window can start at its top edge.
            // A double click zooms, which is also the title bar's behaviour.
            WindowDragArea()

            HStack(spacing: 0) {
                // Room for the traffic lights. They are drawn by the system at
                // a fixed offset: the zoom button ends at x=69pt, so the title
                // starts a little clear of that. The spacing matches the gap
                // the system leaves in a standard title bar.
                Spacer().frame(width: 78)
                Text(model.serverTitle)
                    .font(.system(size: 13, weight: .semibold))
                    .lineLimit(1)
                    .truncationMode(.middle)

                if !model.connectionState.label.isEmpty {
                    Text(model.connectionState.label)
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .padding(.leading, 8)
                        .lineLimit(1)
                }

                Spacer(minLength: 12)

                serverMenu
                    .padding(.trailing, 12)
            }
            // Centre the row on the traffic lights' line, not on the strip's
            // own middle, so the title reads level with them.
            .frame(height: trafficLightCentre * 2, alignment: .center)
            .frame(height: topBarHeight, alignment: .top)
        }
        .frame(height: topBarHeight)
        .frame(maxWidth: .infinity)
        // A separator under the strip, which is what makes it read as a bar of
        // its own rather than as the top of the three columns.
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(.separator)
                .frame(height: 1)
        }
    }

    private var serverMenu: some View {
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
                .labelStyle(.iconOnly)
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .modifier(GlassButtonStyleIfAvailable())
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
