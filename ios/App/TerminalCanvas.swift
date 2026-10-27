import SwiftUI
import UIKit
import KelpClientCore

struct TerminalCanvas: UIViewRepresentable {
    let state: TerminalState?
    let geometryChanged: (Geometry) -> Void
    var tapped: () -> Void = {}
    func makeUIView(context: Context) -> TerminalGridView { TerminalGridView() }
    func updateUIView(_ view: TerminalGridView, context: Context) {
        view.geometryChanged = geometryChanged; view.tapped = tapped; view.state = state
    }
}

final class TerminalGridView: UIView {
    var state: TerminalState? { didSet { updateAccessibility(); setNeedsDisplay() } }
    var geometryChanged: ((Geometry) -> Void)?
    var tapped: (() -> Void)?
    private var lastGeometry: Geometry?
    private let painter = TerminalPainter()
    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = true; backgroundColor = UIColor(red: 0.067, green: 0.071, blue: 0.086, alpha: 1)
        isAccessibilityElement = true; accessibilityLabel = "Terminal Output"; accessibilityTraits = .staticText
        accessibilityHint = "Use the keyboard button to type after taking control."
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(didTap)))
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    @objc private func didTap() { tapped?() }
    override func layoutSubviews() {
        super.layoutSubviews()
        let size = painter.metrics.geometry(in: bounds.size, displayScale: window?.screen.scale ?? traitCollection.displayScale)
        if size != lastGeometry { lastGeometry = size; DispatchQueue.main.async { [weak self] in self?.geometryChanged?(size) } }
    }
    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext() else { return }
        painter.draw(state, in: bounds, context: context)
    }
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
