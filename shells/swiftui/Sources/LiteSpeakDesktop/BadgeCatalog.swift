import AppKit
import SwiftUI

/// The myTeamSpeak badges a member announced, drawn the way the official client
/// draws them.
///
/// The artwork is the same set the Android shell ships: 91 SVGs keyed by badge
/// UUID, fetched from the myTeamSpeak CDN and checked in so a client can draw
/// them offline. A member's `signedBadges` is a list of those UUIDs, so the
/// lookup needs no table — the file name *is* the id.
///
/// The names are the one thing no protocol message carries: `client_signed_badges`
/// is UUIDs only. They come from the same list endpoint the artwork does, and
/// `scripts/fetch-badge-names.py` writes them into the bundle.
enum BadgeCatalog {
    /// Badge UUID to display name, loaded once.
    private static let names: [String: String] = {
        guard let url = Bundle.module.url(
            forResource: "badge-names",
            withExtension: "json",
            subdirectory: nil
        ), let data = try? Data(contentsOf: url),
           let decoded = try? JSONDecoder().decode([String: String].self, from: data)
        else { return [:] }
        return decoded
    }()

    /// Loaded artwork, by UUID. `NSImage` keeps the vector, so one instance
    /// draws crisply at 16 pt and at 32 pt.
    private static var cache: [String: NSImage] = [:]

    static func image(for uuid: String) -> NSImage? {
        if let cached = cache[uuid] { return cached }

        // Three badges cannot be expressed as vectors upstream and are checked in
        // as PNGs under the same name; try the SVG first, then the raster.
        for ext in ["svg", "png"] {
            if let url = Bundle.module.url(
                forResource: uuid,
                withExtension: ext,
                subdirectory: "Badges"
            ), let image = NSImage(contentsOf: url) {
                cache[uuid] = image
                return image
            }
        }
        return nil
    }

    /// The badge's name, or `nil` when this build has no name for the UUID.
    static func name(for uuid: String) -> String? {
        let name = names[uuid]
        return (name?.isEmpty ?? true) ? nil : name
    }

    /// Whether a picture exists, so a caller can skip a UUID it cannot draw
    /// rather than leave a gap.
    static func hasArtwork(_ uuid: String) -> Bool {
        image(for: uuid) != nil
    }

    /// Every UUID this build has a name for. The test walks it to check the two
    /// imports agree; nothing at runtime needs the whole list.
    static var knownUUIDs: [String] {
        names.keys.sorted()
    }
}

struct BadgeIcon: View {
    let uuid: String
    var size: CGFloat = 16

    var body: some View {
        if let image = BadgeCatalog.image(for: uuid) {
            Image(nsImage: image)
                .resizable()
                .interpolation(.high)
                .aspectRatio(contentMode: .fit)
                .frame(width: size, height: size)
                .accessibilityLabel(BadgeCatalog.name(for: uuid) ?? "Badge")
        }
    }
}

/// One badge with its name, as the official client's "Badge Showcase" lists it.
///
/// A UUID with no artwork is skipped rather than drawn as a placeholder: the
/// badge is still real, this build just has no picture for it, and an empty box
/// next to named badges reads as a broken row.
struct BadgeRow: View {
    let uuid: String

    var body: some View {
        if let image = BadgeCatalog.image(for: uuid) {
            HStack(spacing: 8) {
                Image(nsImage: image)
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(contentMode: .fit)
                    .frame(width: 20, height: 20)
                Text(BadgeCatalog.name(for: uuid) ?? uuid)
                    .font(.callout)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            .help(BadgeCatalog.name(for: uuid) ?? uuid)
        }
    }
}
