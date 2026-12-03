import SwiftUI
import SottyClientCore

/// Draws a tab's split layout from the host's normalized rectangles and marks the phone's pane.
struct PaneMap: View {
    enum Style { case thumbnail, header, sheet }
    let tab: TabSummary
    let focused: UInt64?
    var style: Style = .thumbnail
    var home: String? = nil
    var select: ((UInt64) -> Void)? = nil
    var body: some View {
        GeometryReader { geometry in
            let size = geometry.size
            ZStack(alignment: .topLeading) {
                ForEach(tab.panes) { pane in
                    let frame = rect(pane.rect, in: size)
                    // Only the sheet selects panes; elsewhere a tap must reach the enclosing button or link.
                    if let select {
                        cell(pane, hot: pane.terminal == focused)
                            .frame(width: frame.width, height: frame.height)
                            .offset(x: frame.minX, y: frame.minY)
                            .onTapGesture { if !pane.exited { select(pane.terminal) } }
                    } else {
                        cell(pane, hot: pane.terminal == focused)
                            .frame(width: frame.width, height: frame.height)
                            .offset(x: frame.minX, y: frame.minY)
                            .allowsHitTesting(false)
                    }
                }
            }
        }
        .padding(style == .thumbnail ? 3 : 0)
        .background(style == .thumbnail ? Theme.thumbnail : .clear, in: RoundedRectangle(cornerRadius: 5))
        .accessibilityElement(children: style == .sheet ? .contain : .ignore)
        .accessibilityLabel(style == .sheet ? "" : "\(tab.panes.count) \(tab.panes.count == 1 ? "pane" : "panes")")
    }
    private var gap: CGFloat { style == .sheet ? 6 : 2 }
    private func rect(_ r: PaneRect, in size: CGSize) -> CGRect {
        CGRect(x: r.x * size.width, y: r.y * size.height, width: r.width * size.width, height: r.height * size.height)
            .insetBy(dx: gap / 2, dy: gap / 2)
    }
    @ViewBuilder private func cell(_ pane: PaneSummary, hot: Bool) -> some View {
        let radius: CGFloat = style == .sheet ? 8 : (style == .header ? 3 : 2)
        let shape = RoundedRectangle(cornerRadius: radius)
        ZStack(alignment: .topLeading) {
            shape.fill(hot ? (style == .thumbnail ? Color(rgb: 0x2f3d37) : Theme.accentDim) : (style == .sheet ? Theme.thumbnail : Theme.paneFill))
            shape.strokeBorder(hot ? Theme.accent : Theme.paneStroke, lineWidth: style == .sheet ? 1.5 : 1)
            if style == .sheet {
                VStack(alignment: .leading, spacing: 2) {
                    Text(pane.title.isEmpty ? "Terminal" : pane.title).font(.system(size: 12, weight: .semibold)).foregroundStyle(Theme.text)
                    if let cwd = TabLayout.displayPath(pane.cwd, home: home) {
                        Text(cwd).font(.system(size: 11).monospaced()).foregroundStyle(Theme.text2).truncationMode(.middle)
                    }
                    if pane.exited { Text("Exited").font(.system(size: 11)).foregroundStyle(Theme.text3) }
                }
                .lineLimit(1).padding(8)
            }
        }
        .opacity(pane.exited ? 0.4 : 1)
        .contentShape(shape)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(pane.title.isEmpty ? "Terminal" : pane.title)
        .accessibilityValue(TabLayout.displayPath(pane.cwd, home: home) ?? "")
        .accessibilityAddTraits(hot ? [.isButton, .isSelected] : .isButton)
    }
}
