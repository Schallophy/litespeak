import SwiftUI

// Native macOS look: semantic colours only, so light and dark mode both work and
// nothing fights the system accent. The one custom colour is the brand accent,
// used for selection and the "speaking" ring.
enum Theme {
    /// The height of the bars along the bottom of the window — the sidebar's
    /// footer and the chat column's composer.
    ///
    /// They are one line across the window, so their top edges have to agree.
    /// Fixing the height is what keeps them equal: the two bars hold different
    /// things (a member row and a text field), and sizing each to its contents
    /// left them a few points apart.
    static let footerHeight: CGFloat = 52
}

extension Color {
    static let litespeakAccent = Color(nsColor: .litespeakAccent)
}

extension NSColor {
    /// A muted amber that reads as a voice client rather than a stock accent.
    /// Resolves per appearance so the same token works in light and dark.
    static let litespeakAccent = NSColor(name: "LiteSpeakAccent") { appearance in
        let isDark = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
        return isDark
            ? NSColor(srgbRed: 0.85, green: 0.66, blue: 0.33, alpha: 1)
            : NSColor(srgbRed: 0.62, green: 0.42, blue: 0.10, alpha: 1)
    }
}

/// A circular avatar with initials, coloured from a fixed palette.
///
/// The palette is the Android shell's: the colour is a stable function of the
/// name, so the same person is the same colour in both clients and in every
/// session, without the server or the account being consulted.
struct Avatar: View {
    let name: String
    var talking = false
    var away = false
    var size: CGFloat = 28

    private static let palette: [Color] = [
        Color(hex: 0x3E7CB1),
        Color(hex: 0x5B8C5A),
        Color(hex: 0x9C6B3F),
        Color(hex: 0x7A5FA8),
        Color(hex: 0xB05A6D),
        Color(hex: 0x3F8C8C),
        Color(hex: 0x8A7B3F),
    ]

    private var initials: String {
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        guard let first = trimmed.first else { return "?" }
        // A CJK name is already one "letter" per character; one reads better
        // than two at this size.
        let count = first.unicodeScalars.first.map { $0.value > 0x2E80 } == true ? 1 : 2
        return String(trimmed.prefix(count)).uppercased()
    }

    private var fill: Color {
        // `hashValue` is seeded per process in Swift, so the colour would change
        // on every launch. Sum the scalars instead: stable, and close enough to
        // a hash for a seven-entry palette.
        let sum = name.unicodeScalars.reduce(0) { ($0 &+ Int($1.value)) % 4096 }
        return Self.palette[sum % Self.palette.count]
    }

    var body: some View {
        ZStack {
            Circle().fill(fill.opacity(away ? 0.45 : 0.9))
            Text(initials)
                .font(.system(size: size * 0.38, weight: .semibold, design: .rounded))
                .foregroundStyle(.white)
        }
        .frame(width: size, height: size)
        .overlay(
            Circle().strokeBorder(
                talking ? Color.litespeakAccent : .white.opacity(0.12),
                lineWidth: talking ? 2.2 : 1
            )
        )
        .animation(.easeOut(duration: 0.22), value: talking)
        .accessibilityLabel(name)
    }
}

/// The one mark a member row shows.
///
/// The order is the Android shell's, which is the desktop client's legend:
/// away first, then the output side, then the input side. A switched-off device
/// outranks the mute button, because the device is the harder fact — pressing
/// mute would not bring the audio back. When neither side is wrong the slot
/// holds the player ball: bright while talking, dim otherwise.
///
/// The marks themselves are the TeamSpeak icon pack (`PackIcon`), not SF Symbols:
/// `mic.slash` and `speaker.slash` are one silhouette in two tints, which is
/// exactly the difference the pack exists to draw.
enum MemberStatusKind {
    case away
    case outputDeviceOff
    case outputMuted
    case inputDeviceOff
    case inputMuted
    case speaking
    case idle

    var icon: PackIcon? {
        switch self {
        case .away: return .away
        case .outputDeviceOff: return .hardwareOutputMuted
        case .outputMuted: return .outputMuted
        case .inputDeviceOff: return .hardwareInputMuted
        case .inputMuted: return .inputMuted
        case .speaking, .idle: return nil
        }
    }

    var label: String {
        switch self {
        case .away: return "Away"
        case .outputDeviceOff: return "Speaker device off"
        case .outputMuted: return "Speaker muted"
        case .inputDeviceOff: return "Microphone device off"
        case .inputMuted: return "Microphone muted"
        case .speaking: return "Speaking"
        case .idle: return "Idle"
        }
    }
}

struct MemberStatusBadge: View {
    let member: UserEntry
    var size: CGFloat = 20

    private var kind: MemberStatusKind {
        member.statusKind
    }

    var body: some View {
        Group {
            if let icon = kind.icon {
                // The pack's mute marks are grey-and-red on transparent, drawn
                // for a dark client. On the window they need no plate: the
                // surrounding surface is already dark in the default theme, and
                // the red cross carries the state in light mode.
                PackIconView(icon: icon, size: size)
            } else {
                PackIconView(
                    icon: playerIcon(talking: kind == .speaking, commander: member.isChannelCommander),
                    size: size
                )
            }
        }
        .frame(width: size, height: size)
        .accessibilityLabel(kind.label)
    }

    private func playerIcon(talking: Bool, commander: Bool) -> PackIcon {
        switch (commander, talking) {
        case (true, true): return .playerCommanderOn
        case (true, false): return .playerCommanderOff
        case (false, true): return .playerOn
        case (false, false): return .playerOff
        }
    }
}

/// The player ball on its own, for places that are not a member row.
struct PlayerBall: View {
    let talking: Bool
    var commander = false
    var size: CGFloat = 20

    var body: some View {
        PackIconView(
            icon: {
                switch (commander, talking) {
                case (true, true): return .playerCommanderOn
                case (true, false): return .playerCommanderOff
                case (false, true): return .playerOn
                case (false, false): return .playerOff
                }
            }(),
            size: size
        )
    }
}

/// A small status dot, for places that are not a member row.
struct StatusDot: View {
    let color: Color

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: 7, height: 7)
    }
}

extension Color {
    init(hex: UInt32) {
        self.init(
            .sRGB,
            red: Double((hex >> 16) & 0xFF) / 255,
            green: Double((hex >> 8) & 0xFF) / 255,
            blue: Double(hex & 0xFF) / 255,
            opacity: 1
        )
    }
}
