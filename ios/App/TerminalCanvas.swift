import SwiftUI
import UIKit
import KelpClientCore

struct TerminalCanvas: UIViewRepresentable {
    let state: TerminalState?
    let geometryChanged: (Geometry) -> Void
    func makeUIView(context: Context) -> TerminalGridView { TerminalGridView() }
    func updateUIView(_ view: TerminalGridView, context: Context) { view.geometryChanged = geometryChanged; view.state = state }
}

final class TerminalGridView: UIView {
    var state: TerminalState? { didSet { updateAccessibility(); setNeedsDisplay() } }
    var geometryChanged: ((Geometry) -> Void)?
    private var lastGeometry: Geometry?
    private let fontSize: CGFloat = 13
    private var font: UIFont { UIFont.monospacedSystemFont(ofSize: fontSize, weight: .regular) }
    private var cell: CGSize { CGSize(width: ceil(("M" as NSString).size(withAttributes: [.font: font]).width), height: ceil(font.lineHeight)) }
    override init(frame: CGRect) {
        super.init(frame: frame); isOpaque = true; backgroundColor = .black
        isAccessibilityElement = true; accessibilityLabel = "Terminal Output"; accessibilityTraits = .staticText
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    override func layoutSubviews() {
        super.layoutSubviews()
        let scale = window?.screen.scale ?? traitCollection.displayScale
        let size = Geometry(cols: Int(bounds.width / cell.width), rows: Int(bounds.height / cell.height), cellWidth: Int((cell.width * scale).rounded()), cellHeight: Int((cell.height * scale).rounded()))
        if size != lastGeometry { lastGeometry = size; DispatchQueue.main.async { [weak self] in self?.geometryChanged?(size) } }
    }
    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext() else { return }
        let background = state.map { color($0.background) } ?? .black
        context.setFillColor(background.cgColor); context.fill(bounds)
        guard let state else { return }
        // Scale a read-only view to fit; only the explicit controller can resize the real PTY.
        let scale = min(1, min(bounds.width / (CGFloat(state.cols) * cell.width), bounds.height / (CGFloat(state.rows) * cell.height)))
        context.saveGState(); context.scaleBy(x: scale, y: scale)
        for (row, glyphs) in state.lines.enumerated() {
            for glyph in glyphs {
                let box = CGRect(x: CGFloat(glyph.col) * cell.width, y: CGFloat(row) * cell.height, width: CGFloat(glyph.width) * cell.width, height: cell.height)
                let inverse = glyph.flags & 8 != 0
                let foreground = color(inverse ? glyph.bg : glyph.fg)
                context.setFillColor(color(inverse ? glyph.fg : glyph.bg).cgColor); context.fill(box)
                var font = UIFont.monospacedSystemFont(ofSize: fontSize, weight: glyph.flags & 1 != 0 ? .bold : .regular)
                if glyph.flags & 2 != 0, let descriptor = font.fontDescriptor.withSymbolicTraits(.traitItalic) { font = UIFont(descriptor: descriptor, size: fontSize) }
                var attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: foreground]
                if glyph.flags & 4 != 0 { attributes[.underlineStyle] = NSUnderlineStyle.single.rawValue }
                if glyph.flags & 16 != 0 { attributes[.strikethroughStyle] = NSUnderlineStyle.single.rawValue }
                // Host coordinates and width are authoritative; Unicode shaping never advances the next cell.
                context.saveGState(); context.clip(to: box)
                (glyph.text as NSString).draw(at: box.origin, withAttributes: attributes)
                context.restoreGState()
            }
        }
        if state.cursor.visible {
            let box = CGRect(x: CGFloat(state.cursor.col) * cell.width, y: CGFloat(state.cursor.row) * cell.height, width: cell.width, height: cell.height)
            context.setStrokeColor(color(state.foreground).cgColor); context.setLineWidth(1); context.stroke(box.insetBy(dx: 0.5, dy: 0.5))
        }
        context.restoreGState()
    }
    private func color(_ rgb: UInt32) -> UIColor { UIColor(red: CGFloat((rgb >> 16) & 255) / 255, green: CGFloat((rgb >> 8) & 255) / 255, blue: CGFloat(rgb & 255) / 255, alpha: 1) }
    private func updateAccessibility() {
        accessibilityValue = state?.lines.map { glyphs in
            var line = "", column = 0
            for glyph in glyphs {
                line += String(repeating: " ", count: max(0, glyph.col - column)) + glyph.text
                column = glyph.col + glyph.width
            }
            return line
        }.joined(separator: "\n")
    }
}
