import AppKit
import SwiftUI

/// A background that drags the window when the user drags it.
///
/// The title bar normally does this, and this app hides the title bar to lay the
/// window out from its top edge — so the strip that replaces it has to take the
/// job over, or the window could only be moved by its edges.
///
/// `WindowDragGesture` does this on macOS 15 and later; the app runs on 14, so
/// the drag is started through AppKit instead.
struct WindowDragArea: NSViewRepresentable {
    func makeNSView(context: Context) -> DragView {
        DragView()
    }

    func updateNSView(_ view: DragView, context: Context) {}

    final class DragView: NSView {
        override func mouseDown(with event: NSEvent) {
            // A double click zooms the window, which is what the title bar does
            // and what a bar standing in for it has to keep doing. `performDrag`
            // would swallow the second click, so it is handled first.
            if event.clickCount == 2 {
                window?.zoom(nil)
                return
            }
            // `performDrag` takes over the rest of the gesture, so the window
            // follows the pointer until the button is released.
            window?.performDrag(with: event)
        }
    }
}
