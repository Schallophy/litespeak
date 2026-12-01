import SwiftUI

/// The glass button style, where it exists.
///
/// The style is macOS 26 and the app runs on macOS 14, so it cannot simply be
/// applied. On an older system the button keeps the ordinary look, which is
/// what the system draws for every app there anyway.
struct GlassButtonStyleIfAvailable: ViewModifier {
    func body(content: Content) -> some View {
        if #available(macOS 26, *) {
            content.buttonStyle(.glass)
        } else {
            content
        }
    }
}
