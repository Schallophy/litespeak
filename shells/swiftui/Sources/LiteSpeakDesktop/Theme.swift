import SwiftUI

// Native macOS look: semantic colours only, so light and dark mode both work and
// nothing fights the system accent. The one custom colour is the brand accent,
// used for selection and the "speaking" ring.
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

/// A circular avatar with the first letter of the name. Initials are enough at
/// this size and avoid a network fetch for every member.
struct Avatar: View {
    let name: String
    var talking = false
    var size: CGFloat = 28

    private var initial: String {
        name.first.map { String($0).uppercased() } ?? "?"
    }

    var body: some View {
        ZStack {
            Circle()
                .fill(talking ? Color.litespeakAccent.opacity(0.9) : Color.secondary.opacity(0.18))
            Text(initial)
                .font(.system(size: size * 0.42, weight: .semibold, design: .rounded))
                .foregroundStyle(talking ? Color.white : Color.primary)
        }
        .frame(width: size, height: size)
        .overlay(
            Circle()
                .strokeBorder(Color.litespeakAccent, lineWidth: talking ? 2 : 0)
        )
        .animation(.easeOut(duration: 0.12), value: talking)
        .accessibilityLabel(name)
    }
}

/// A small status dot for a member: speaking, muted, away or idle.
struct StatusDot: View {
    enum State {
        case speaking
        case muted
        case away
        case idle
    }

    let state: State

    private var color: Color {
        switch state {
        case .speaking: return .litespeakAccent
        case .muted: return .red
        case .away: return .orange
        case .idle: return .secondary
        }
    }

    private var label: String {
        switch state {
        case .speaking: return "Speaking"
        case .muted: return "Microphone muted"
        case .away: return "Away"
        case .idle: return "Idle"
        }
    }

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: 7, height: 7)
            .accessibilityLabel(label)
    }
}
