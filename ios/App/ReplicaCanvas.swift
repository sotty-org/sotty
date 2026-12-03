import SwiftUI
import UIKit
import SottyMobile
import SottyClientCore

/// A replica of one Mac terminal in the phone's Rust core (sotty's crates/sotty-mobile): the same
/// parser as the Mac, fed the host's stream in order.
@MainActor final class RustReplica: TerminalReplica {
    static let version = String(cString: sotty_replica_version())
    let raw = sotty_replica_new()!
    deinit { sotty_replica_free(raw) }
    var position: UInt64? { sotty_replica_ready(raw) ? sotty_replica_seq(raw) : nil }
    func apply(_ frame: MirrorFrame) -> Bool {
        func bytes(_ data: Data, _ body: (UnsafePointer<UInt8>?, UInt) -> Bool) -> Bool {
            data.withUnsafeBytes { body($0.bindMemory(to: UInt8.self).baseAddress, UInt($0.count)) }
        }
        switch frame {
        case .snapshot(let seq, let data, let width, let height):
            return bytes(data) { sotty_replica_snapshot(raw, $0, $1, seq, UInt16(clamping: width), UInt16(clamping: height)) }
        case .output(let seq, let data):
            return bytes(data) { sotty_replica_output(raw, $0, $1, seq) }
        case .digest(let seq, let value):
            return sotty_replica_check(raw, seq, value)
        case .resize(let seq, let cols, let rows, let width, let height):
            return sotty_replica_resize(raw, UInt16(clamping: cols), UInt16(clamping: rows), UInt16(clamping: width),
                                        UInt16(clamping: height), seq)
        }
    }
}

struct ReplicaCanvas: UIViewRepresentable {
    let replica: RustReplica
    let geometryChanged: (Geometry) -> Void
    var tapped: () -> Void = {}
    /// +1 for the next pane (swipe left), -1 for the previous one.
    var swiped: (Int) -> Void = { _ in }
    /// Sends a drag to the program as wheel input (lines, col, row); nil while the phone cannot type.
    var wheel: ((Int, Int, Int) -> Void)?
    func makeUIView(context: Context) -> ReplicaView { ReplicaView() }
    func updateUIView(_ view: ReplicaView, context: Context) {
        view.geometryChanged = geometryChanged; view.tapped = tapped; view.swiped = swiped; view.wheel = wheel
        if view.replica !== replica { view.replica = replica }
    }
}

/// Draws a replica with the Mac's renderer on a Metal layer, once per display refresh when it changed.
/// A vertical drag scrolls the replica's own history, or goes to the program when it asked for the
/// wheel (full-screen apps) and the phone can type.
final class ReplicaView: UIView, UIGestureRecognizerDelegate {
    override class var layerClass: AnyClass { CAMetalLayer.self }
    var replica: RustReplica? { didSet { carried = 0; if let renderer { sotty_view_invalidate(renderer) } } }
    var geometryChanged: ((Geometry) -> Void)?
    var tapped: (() -> Void)?
    var swiped: ((Int) -> Void)?
    var wheel: ((Int, Int, Int) -> Void)?
    private var renderer: OpaquePointer?
    private var link: CADisplayLink?
    private var lastGeometry: Geometry?
    private var carried: CGFloat = 0

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = true; backgroundColor = UIColor(red: 0.067, green: 0.071, blue: 0.086, alpha: 1)
        isAccessibilityElement = true; accessibilityLabel = "Terminal Output"; accessibilityTraits = .staticText
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(didTap)))
        for direction in [UISwipeGestureRecognizer.Direction.left, .right] {
            let swipe = UISwipeGestureRecognizer(target: self, action: #selector(didSwipe(_:)))
            swipe.direction = direction
            addGestureRecognizer(swipe)
        }
        let pan = UIPanGestureRecognizer(target: self, action: #selector(didPan(_:)))
        pan.delegate = self
        addGestureRecognizer(pan)
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    deinit { if let renderer { sotty_view_free(renderer) } }

    private var scale: CGFloat { window?.screen.scale ?? traitCollection.displayScale }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        link?.invalidate(); link = nil
        guard window != nil else { return }
        // The display link holds its target; it is invalidated when the view leaves the window.
        let link = CADisplayLink(target: self, selector: #selector(tick))
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.width > 0, bounds.height > 0 else { return }
        layer.contentsScale = scale
        let (width, height) = (UInt32(bounds.width * scale), UInt32(bounds.height * scale))
        if let renderer {
            sotty_view_resize(renderer, width, height, scale)
        } else {
            renderer = "Menlo".withCString { sotty_view_new(Unmanaged.passUnretained(layer).toOpaque(), width, height, scale, $0, 13) }
        }
        guard let renderer else { return }
        var (cols, rows, cellWidth, cellHeight): (UInt16, UInt16, UInt16, UInt16) = (0, 0, 0, 0)
        sotty_view_grid(renderer, &cols, &rows, &cellWidth, &cellHeight)
        let size = Geometry(cols: Int(cols), rows: Int(rows), cellWidth: Int(cellWidth), cellHeight: Int(cellHeight))
        if size != lastGeometry { lastGeometry = size; DispatchQueue.main.async { [weak self] in self?.geometryChanged?(size) } }
    }

    @objc private func tick() {
        guard let renderer, let replica else { return }
        guard sotty_view_draw(renderer, replica.raw) else { return }
        var (offset, history, background): (UInt32, UInt32, UInt32) = (0, 0, 0)
        sotty_view_status(renderer, &offset, &history, &background)
        let color = UIColor(red: CGFloat(background >> 16 & 0xff) / 255, green: CGFloat(background >> 8 & 0xff) / 255,
                            blue: CGFloat(background & 0xff) / 255, alpha: 1)
        if backgroundColor != color { backgroundColor = color }
    }

    @objc private func didTap() { tapped?() }
    @objc private func didSwipe(_ gesture: UISwipeGestureRecognizer) { swiped?(gesture.direction == .left ? 1 : -1) }

    /// Only vertical drags scroll; horizontal ones are left to the pane swipes.
    override func gestureRecognizerShouldBegin(_ gesture: UIGestureRecognizer) -> Bool {
        guard let pan = gesture as? UIPanGestureRecognizer else { return super.gestureRecognizerShouldBegin(gesture) }
        let velocity = pan.velocity(in: self)
        return abs(velocity.y) > abs(velocity.x)
    }

    @objc private func didPan(_ gesture: UIPanGestureRecognizer) {
        guard let renderer, let replica else { return }
        if gesture.state == .began { carried = 0 }
        carried += gesture.translation(in: self).y
        gesture.setTranslation(.zero, in: self)
        let line = max(1, sotty_view_line_height(renderer) / scale)
        // Dragging down shows older lines: positive.
        let lines = Int(carried / line)
        guard lines != 0 else { return }
        carried -= CGFloat(lines) * line
        if let wheel, sotty_replica_wants_wheel(replica.raw) {
            let point = gesture.location(in: self)
            var (col, row): (UInt16, UInt16) = (0, 0)
            sotty_view_cell_at(renderer, point.x * scale, point.y * scale, &col, &row)
            wheel(lines, Int(col), Int(row))
        } else {
            sotty_replica_scroll(replica.raw, Int32(clamping: lines))
        }
    }
}
