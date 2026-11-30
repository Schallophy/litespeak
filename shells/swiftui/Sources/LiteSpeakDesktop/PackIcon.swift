import AppKit
import SwiftUI

/// The TeamSpeak icon pack, as the Android shell draws it.
///
/// The artwork is not tintable: the blue ball, the grey microphone and the red
/// cross are baked into the path colours, and the pack was drawn for a dark
/// client. A SwiftUI `Image(systemName:)` cannot express them — `mic.slash` and
/// `speaker.slash` are the same silhouette in one tint, which is exactly the
/// difference the pack exists to make — so the shell ships the pack's own SVGs
/// and draws them at their own colours.
///
/// The files come from `shells/android/iconpack/dark.ts3_iconpack` via
/// `scripts/import-icons.sh`; both shells therefore show the same marks for the
/// same state. Do not add a hand-drawn icon here: a close approximation next to
/// the real ones reads as a mistake.
enum PackIcon: String, CaseIterable {
    case playerOn = "player_on"
    case playerOff = "player_off"
    case playerCommanderOn = "player_commander_on"
    case playerCommanderOff = "player_commander_off"
    case away
    case inputMuted = "input_muted"
    case outputMuted = "output_muted"
    case hardwareInputMuted = "hardware_input_muted"
    case hardwareOutputMuted = "hardware_output_muted"
    case capture
    case volume
    case group100 = "group_100"
    case group200 = "group_200"
    case group300 = "group_300"
    case group500 = "group_500"
    case group600 = "group_600"

    /// The SVG, loaded once. `NSImage` keeps the vector representation, so the
    /// same instance draws crisply at 14 pt and at 44 pt.
    var image: NSImage? {
        PackIcon.cache[rawValue] ?? load()
    }

    private func load() -> NSImage? {
        guard let url = Bundle.module.url(
            forResource: rawValue,
            withExtension: "svg",
            subdirectory: "Icons"
        ),
              let image = NSImage(contentsOf: url)
        else { return nil }
        PackIcon.cache[rawValue] = image
        return image
    }

    private static var cache: [String: NSImage] = [:]
}

/// One pack icon at a given size.
///
/// `interpolation(.high)` matters: without it AppKit samples the SVG's raster
/// fallback and the small marks look soft next to system text.
struct PackIconView: View {
    let icon: PackIcon
    var size: CGFloat = 20

    var body: some View {
        if let image = icon.image {
            Image(nsImage: image)
                .resizable()
                .interpolation(.high)
                .antialiased(true)
                .aspectRatio(contentMode: .fit)
                .frame(width: size, height: size)
        } else {
            // A missing file means the import script was not run. Draw nothing
            // rather than a placeholder: a wrong mark is worse than a gap, and
            // the gap is what the build check looks for.
            Color.clear
                .frame(width: size, height: size)
        }
    }
}

/// The dark plate the Android shell puts behind the pack icons.
///
/// The pack was drawn for a dark client, so on a light window its grey
/// microphone and pale ball wash out. Putting them on one fixed dark plate —
/// the same colour in both appearances — makes them read as badges rather than
/// as part of the surface, which is what they are.
enum IconPlate {
    static let color = Color(nsColor: NSColor(
        srgbRed: CGFloat(0x16) / 255,
        green: CGFloat(0x16) / 255,
        blue: CGFloat(0x18) / 255,
        alpha: 1
    ))
}
