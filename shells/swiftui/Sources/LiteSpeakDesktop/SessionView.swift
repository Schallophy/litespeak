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

    /// The strip's height, and it is the window's title bar height.
    ///
    /// The window is given a unified title bar (see `WindowConfigurator`),
    /// because that is what moves the traffic lights off the cramped default
    /// placement. A unified bar is 52pt tall and insets the content by exactly
    /// that much, so the strip is 52pt too: it covers the inset exactly, and
    /// the strip and the system's bar are the same strip.
    private let topBarHeight: CGFloat = 52

    /// The traffic lights' centre line, from the window's top edge — the middle
    /// of a unified title bar. The system draws the lights there, so the strip's
    /// contents are aligned to it rather than to the middle of the strip.
    private let trafficLightCentre: CGFloat = 26

    /// The side columns' widths. They do not depend on what is in them, and they
    /// do not change when the window is resized: the middle column takes the
    /// difference.
    private let sidebarWidth: CGFloat = 280
    private let detailsWidth: CGFloat = 300

    var body: some View {
        HSplitView {
            // The side columns are pinned by `maxWidth`, which is the only one
            // of the three width hints `HSplitView` honours: measured against a
            // range of window sizes, `minWidth` and `idealWidth` made no
            // difference at all, while `maxWidth` held the column exactly. The
            // middle column is left unbounded, so it takes up the rest and is
            // the only one that changes when the window does.
            SidebarView()
                .frame(maxWidth: sidebarWidth, maxHeight: .infinity)

            ChatDetailView()
                .frame(maxWidth: .infinity, maxHeight: .infinity)

            if showDetails {
                DetailsPane()
                    .frame(maxWidth: detailsWidth, maxHeight: .infinity)
            }
        }
        // `safeAreaInset` rather than a `VStack`: `HSplitView` is an AppKit
        // control and lays itself out across the whole of whatever it is given,
        // so inside a stack it simply covers the strip instead of sitting below
        // it. An inset is what actually reserves the height — the columns are
        // laid out in the space that is left, and the strip is drawn above them.
        .safeAreaInset(edge: .top, spacing: 0) {
            topBar
        }
        // The window keeps a title bar's safe area even with the bar hidden,
        // which would push the strip down and leave a gap above it. The strip
        // is the top of the window, so the whole stack starts at y=0 and the
        // system's traffic lights are drawn over the strip's left end.
        // The strip is the window's top: it covers the unified bar's inset
        // rather than sitting below it.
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
                // Room for the traffic lights. With a unified title bar they
                // are 19pt in and 14pt across, 13pt apart, so the zoom button's
                // right edge is at 19 + 14*3 + 13*2 = 87pt. The title starts
                // clear of that, with the gap a title bar leaves.
                Spacer().frame(width: 99)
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
        // The strip is the window's own bar, so it is painted rather than left
        // to the title bar's material: the title bar is transparent here.
        .background(Color(nsColor: .windowBackgroundColor))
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
