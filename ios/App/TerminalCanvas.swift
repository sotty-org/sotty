import SwiftUI
import UIKit
import SottyClientCore

struct TerminalCanvas: UIViewRepresentable {
    let state: TerminalState?
    var painter: TerminalPainter? = nil
    var cursor: CursorStyle = .outline
    let geometryChanged: (Geometry) -> Void
    var tapped: () -> Void = {}
    /// +1 for the next pane (swipe left), -1 for the previous one.
    var swiped: (Int) -> Void = { _ in }
    func makeUIView(context: Context) -> TerminalGridView { TerminalGridView() }
    func updateUIView(_ view: TerminalGridView, context: Context) {
        view.geometryChanged = geometryChanged; view.tapped = tapped; view.swiped = swiped
        if let painter, view.painter !== painter { view.painter = painter }
        if view.state != state { view.state = state }
        if view.cursor != cursor { view.cursor = cursor }
    }
}

final class TerminalGridView: UIView {
    var state: TerminalState? { didSet { setNeedsDisplay() } }
    var cursor: CursorStyle = .outline { didSet { setNeedsDisplay() } }
    var geometryChanged: ((Geometry) -> Void)?
    var tapped: (() -> Void)?
    var swiped: ((Int) -> Void)?
    private var lastGeometry: Geometry?
    /// Replacing the painter (a font change) recomputes the grid, which sends a resize when controlling.
    var painter = TerminalPainter() { didSet { lastGeometry = nil; setNeedsLayout(); setNeedsDisplay() } }
    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = true; backgroundColor = UIColor(red: 0.067, green: 0.071, blue: 0.086, alpha: 1)
        isAccessibilityElement = true; accessibilityLabel = "Terminal Output"; accessibilityTraits = .staticText
        accessibilityHint = "Swipe left or right with three fingers to change panes. Take control to type."
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(didTap)))
        for direction in [UISwipeGestureRecognizer.Direction.left, .right] {
            let swipe = UISwipeGestureRecognizer(target: self, action: #selector(didSwipe(_:)))
            swipe.direction = direction
            addGestureRecognizer(swipe)
        }
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    @objc private func didTap() { tapped?() }
    @objc private func didSwipe(_ gesture: UISwipeGestureRecognizer) { swiped?(gesture.direction == .left ? 1 : -1) }
    override func accessibilityScroll(_ direction: UIAccessibilityScrollDirection) -> Bool {
        switch direction {
        case .left: swiped?(1); return true
        case .right: swiped?(-1); return true
        default: return false
        }
    }
    /// Built only when assistive technology reads it, not for every state the host sends.
    override var accessibilityValue: String? {
        get { state?.accessibleText }
        set {}
    }
    override func layoutSubviews() {
        super.layoutSubviews()
        let size = painter.metrics.geometry(in: bounds.size, displayScale: window?.screen.scale ?? traitCollection.displayScale)
        if size != lastGeometry { lastGeometry = size; DispatchQueue.main.async { [weak self] in self?.geometryChanged?(size) } }
    }
    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext() else { return }
        painter.draw(state, in: bounds, context: context, cursor: cursor)
    }
}
