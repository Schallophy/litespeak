import SwiftUI

/// Three columns whose widths are fixed, and which the user can drag.
///
/// **Not `HSplitView`.** It takes no width parameters — `init(content:)` is its
/// only initialiser — and the `NSSplitView` underneath honours exactly one of
/// the three width hints: `maxWidth`. That pins the upper bound and nothing
/// else, so shrinking the window crushed the sidebar to 100pt; and pinning the
/// lower bound too (`minWidth == maxWidth`) makes the column undraggable. The
/// two things wanted here — a fixed width, and a draggable divider — cannot be
/// expressed to it.
///
/// A plain `HStack` with explicit widths does both. The side columns have a
/// width that only a drag changes; the middle column is given everything else.
/// The dividers are drawn and dragged here rather than being the system's.
struct ColumnsView<Sidebar: View, Middle: View, Details: View>: View {
    @Binding var sidebarWidth: CGFloat
    @Binding var detailsWidth: CGFloat
    let minimumSidebarWidth: CGFloat
    let minimumMiddleWidth: CGFloat
    let minimumDetailsWidth: CGFloat
    let maximumSidebarWidth: CGFloat
    let maximumDetailsWidth: CGFloat

    @ViewBuilder let sidebar: () -> Sidebar
    @ViewBuilder let middle: () -> Middle
    @ViewBuilder let details: () -> Details

    /// The divider being dragged, and where it started.
    @State private var drag: Drag?

    private struct Drag {
        let divider: Int
        let startWidth: CGFloat
    }

    var body: some View {
        GeometryReader { proxy in
            let total = proxy.size.width
            let widths = resolved(for: total)

            HStack(spacing: 0) {
                sidebar()
                    .frame(width: widths.sidebar)

                divider(at: 0, widths: widths, total: total)

                middle()
                    .frame(maxWidth: .infinity)

                divider(at: 1, widths: widths, total: total)

                details()
                    .frame(width: widths.details)
            }
            .frame(width: total, height: proxy.size.height, alignment: .leading)
            .coordinateSpace(name: "columns")
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// The two side widths, reduced together when the window is too narrow to
    /// hold them at their set widths and still leave the middle its minimum.
    private func resolved(for total: CGFloat) -> (sidebar: CGFloat, details: CGFloat) {
        let wanted = sidebarWidth + detailsWidth
        let room = total - minimumMiddleWidth
        guard wanted > room, wanted > 0 else {
            return (sidebarWidth, detailsWidth)
        }
        let scale = max(0, room) / wanted
        return (sidebarWidth * scale, detailsWidth * scale)
    }

    private func divider(at index: Int, widths: (sidebar: CGFloat, details: CGFloat),
                         total: CGFloat) -> some View {
        Rectangle()
            .fill(.separator)
            .frame(width: 1)
            .frame(maxHeight: .infinity)
            .contentShape(Rectangle().inset(by: -3))
            .onHover { inside in
                if inside { NSCursor.resizeLeftRight.push() } else { NSCursor.pop() }
            }
            .gesture(
                DragGesture(coordinateSpace: .named("columns"))
                    .onChanged { value in
                        if drag == nil {
                            drag = Drag(divider: index,
                                        startWidth: index == 0 ? widths.sidebar : widths.details)
                        }
                        guard let drag, drag.divider == index else { return }
                        apply(drag: drag, translation: value.translation.width, total: total)
                    }
                    .onEnded { _ in drag = nil }
            )
    }

    private func apply(drag: Drag, translation: CGFloat, total: CGFloat) {
        // The first divider moves the sidebar's right edge; the second moves the
        // details pane's left edge, which is the same gesture in the other
        // direction.
        let signed = drag.divider == 0 ? translation : -translation
        let proposed = drag.startWidth + signed
        let other = drag.divider == 0 ? detailsWidth : sidebarWidth
        let room = total - minimumMiddleWidth - other

        switch drag.divider {
        case 0:
            sidebarWidth = min(max(proposed, minimumSidebarWidth), min(maximumSidebarWidth, max(minimumSidebarWidth, room)))
        default:
            detailsWidth = min(max(proposed, minimumDetailsWidth), min(maximumDetailsWidth, max(minimumDetailsWidth, room)))
        }
    }
}
