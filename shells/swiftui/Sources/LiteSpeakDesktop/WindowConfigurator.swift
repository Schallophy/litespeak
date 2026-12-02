import AppKit
import SwiftUI

/// Gives the window a unified title bar, which is what puts the traffic lights
/// where they belong on a window with a bar of its own.
///
/// The lights sit at fixed offsets from the window's corner, and those offsets
/// come from the title bar's *style*: a plain title bar is 32pt with the lights
/// at 9,9, while a unified one is 52pt with them at 19,19. Moving the buttons by
/// hand is not an option — the system lays the title bar out again on every
/// resize and puts them straight back.
///
/// So the window gets a unified toolbar. It holds nothing: the strip in
/// `SessionView` is still the visible bar, and this one only exists so the
/// system chooses the roomier placement for the lights and the extra height
/// that goes with it.
struct WindowConfigurator {
    /// Applies once, to the window that can become key.
    ///
    /// Called from `didBecomeKey`, which is the first moment the window is
    /// there: the app delegate's launch callback runs before SwiftUI has
    /// created it, and a view's `onAppear` can run before it is laid out.
    static func applyToKeyWindow() {
        guard !hasApplied,
              let window = NSApp.windows.first(where: { $0.canBecomeKey }) else { return }
        hasApplied = true
        apply(to: window)
    }

    private static var hasApplied = false

    static func apply(to window: NSWindow) {
        window.titlebarAppearsTransparent = true
        // The title bar still draws its own title text otherwise, which would
        // sit behind the strip's own title.
        window.titleVisibility = .hidden
        window.styleMask.insert(.fullSizeContentView)

        let toolbar = NSToolbar(identifier: "litespeak.strip")
        toolbar.showsBaselineSeparator = false
        toolbar.displayMode = .iconOnly
        window.toolbar = toolbar
        window.toolbarStyle = .unified
    }
}
