import SwiftUI

/// The band the title bar is drawn on.
///
/// The official client draws the top of the window as a strip that is a shade
/// lighter than the columns below it, so the strip reads as "above them" and
/// the traffic lights have something to sit on.
///
/// It is a plain colour and not the `.bar` material because the material is
/// translucent: on a flat window it renders whatever is behind it, and the
/// three columns below use three different backgrounds, so the strip would
/// vanish into whichever one happened to be under it.
enum ToolbarBand {
    /// The colour of the band.
    ///
    /// Two steps above the window background in dark mode, which is what the
    /// official client shows: enough to see, not enough to look like a
    /// separate window.
    static let color = Color(nsColor: NSColor(name: nil) { appearance in
        let isDark = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
        if isDark {
            return NSColor(srgbRed: 0x2A / 255, green: 0x2A / 255, blue: 0x2E / 255, alpha: 1)
        }
        return NSColor(srgbRed: 0xE8 / 255, green: 0xE8 / 255, blue: 0xEA / 255, alpha: 1)
    })
}
