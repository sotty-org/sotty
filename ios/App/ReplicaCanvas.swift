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
/// wheel (full-screen apps) and the phone can type. Between whole lines the text follows the finger:
/// the Metal layer is moved by the part of the drag not yet worth a line, and by lines sent to the
/// program until its screen shows them. A flick keeps scrolling and slows down the way a scroll view
/// does; a touch stops it; at rest the text glides onto a whole line.
final class ReplicaView: UIView, UIGestureRecognizerDelegate {
    var replica: RustReplica? {
        didSet { carried = 0; unseen = 0; stalled = false; momentum = nil; if let renderer { sotty_view_invalidate(renderer) } }
    }
    var geometryChanged: ((Geometry) -> Void)?
    var tapped: (() -> Void)?
    var swiped: ((Int) -> Void)?
    var wheel: ((Int, Int, Int) -> Void)?
    private let canvas = CAMetalLayer()
    private var renderer: OpaquePointer?
    private var link: CADisplayLink?
    private var lastGeometry: Geometry?
    private var dragging = false
    /// The drag not yet worth a whole line, in points; dragging down is positive and shows older lines.
    private var carried: CGFloat = 0
    /// Lines sent to the program as wheel input that its screen has not shown yet (at most two shown
    /// ahead), and when it last caught up or fell behind.
    private var unseen = 0
    private var sentAt: CFTimeInterval = 0
    /// The program stopped following the wheel (the top of its history, or it ignores it): no running
    /// ahead until its screen moves again.
    private var stalled = false
    /// Longer than a slow link's round trip, short enough that a stuck lead does not linger.
    private static let patience: CFTimeInterval = 0.5
    /// Where the finger last scrolled: wheel input names the cell under it.
    private var lastPoint = CGPoint.zero
    /// After a flick: points per second, where the finger left, and when it last moved.
    private var momentum: (velocity: CGFloat, point: CGPoint, at: CFTimeInterval)?
    /// The share of its velocity a flick keeps per millisecond, as in a scroll view.
    private static let deceleration = UIScrollView.DecelerationRate.normal.rawValue
    private static let movingRate = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
    private static let restingRate = CAFrameRateRange(minimum: 30, maximum: 60, preferred: 60)
    /// Below this many points per second a flick has stopped.
    private static let restingSpeed: CGFloat = 20

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = true; clipsToBounds = true
        backgroundColor = UIColor(red: 0.067, green: 0.071, blue: 0.086, alpha: 1)
        layer.addSublayer(canvas)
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
    private var lineHeight: CGFloat { renderer.map { max(1, sotty_view_line_height($0) / scale) } ?? 16 }
    /// Drags go to the program rather than the replica's history.
    private var remote: Bool { wheel != nil && replica.map { sotty_replica_wants_wheel($0.raw) } == true }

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
        CATransaction.begin(); CATransaction.setDisableActions(true)
        canvas.bounds = bounds; canvas.position = CGPoint(x: bounds.midX, y: bounds.midY); canvas.contentsScale = scale
        CATransaction.commit()
        let (width, height) = (UInt32(bounds.width * scale), UInt32(bounds.height * scale))
        if let renderer {
            sotty_view_resize(renderer, width, height, scale)
        } else {
            renderer = "Menlo".withCString { sotty_view_new(Unmanaged.passUnretained(canvas).toOpaque(), width, height, scale, $0, 13) }
            // Frames reach the screen with the layer's move in the same transaction, never a frame apart.
            if let renderer { sotty_view_set_present_with_transaction(renderer, true) }
        }
        guard let renderer else { return }
        var (cols, rows, cellWidth, cellHeight): (UInt16, UInt16, UInt16, UInt16) = (0, 0, 0, 0)
        sotty_view_grid(renderer, &cols, &rows, &cellWidth, &cellHeight)
        let size = Geometry(cols: Int(cols), rows: Int(rows), cellWidth: Int(cellWidth), cellHeight: Int(cellHeight))
        if size != lastGeometry { lastGeometry = size; DispatchQueue.main.async { [weak self] in self?.geometryChanged?(size) } }
    }

    @objc private func tick() {
        if let flick = momentum { coast(flick) } else if !dragging { settle() }
        // ProMotion rate while the text moves under the finger or coasts; the usual rate at rest.
        let moving = dragging || momentum != nil || carried != 0 || unseen != 0
        let rate = moving ? Self.movingRate : Self.restingRate
        if link?.preferredFrameRateRange != rate { link?.preferredFrameRateRange = rate }
        guard let renderer, let replica else { return }
        let drew = sotty_view_draw(renderer, replica.raw)
        var (offset, history, background): (UInt32, UInt32, UInt32) = (0, 0, 0)
        sotty_view_status(renderer, &offset, &history, &background)
        if drew {
            let color = UIColor(red: CGFloat(background >> 16 & 0xff) / 255, green: CGFloat(background >> 8 & 0xff) / 255,
                                blue: CGFloat(background & 0xff) / 255, alpha: 1)
            if backgroundColor != color { backgroundColor = color }
            let moved = unseen != 0 || stalled ? Int(sotty_view_moved(renderer)) : 0
            if moved != 0 { stalled = false }
            if moved != 0, moved.signum() == unseen.signum() {
                unseen = abs(moved) >= abs(unseen) ? 0 : unseen - moved
                sentAt = CACurrentMediaTime()
            }
        }
        // The program did not follow: the text goes back.
        if unseen != 0, CACurrentMediaTime() - sentAt > Self.patience { unseen = 0; stalled = true }
        // The replica's history ends both ways; there is nothing to show past either end.
        if !remote, (offset == 0 && carried < 0) || (offset >= history && carried > 0) { carried = 0 }
        let shift = carried + CGFloat(unseen) * lineHeight
        guard canvas.transform.m42 != shift else { return }
        CATransaction.begin(); CATransaction.setDisableActions(true)
        canvas.transform = CATransform3DMakeTranslation(0, shift, 0)
        CATransaction.commit()
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        momentum = nil
        super.touchesBegan(touches, with: event)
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
        lastPoint = gesture.location(in: self)
        dragging = gesture.state == .began || gesture.state == .changed
        scroll(by: gesture.translation(in: self).y, at: lastPoint)
        gesture.setTranslation(.zero, in: self)
        guard gesture.state == .ended else { return }
        let velocity = gesture.velocity(in: self).y
        if abs(velocity) > Self.restingSpeed { momentum = (velocity, lastPoint, CACurrentMediaTime()) }
    }

    /// One display frame of a flick: the distance covered since the last frame at the decaying speed.
    private func coast(_ flick: (velocity: CGFloat, point: CGPoint, at: CFTimeInterval)) {
        let now = CACurrentMediaTime()
        let ms = CGFloat(now - flick.at) * 1000
        let velocity = flick.velocity * pow(Self.deceleration, ms)
        momentum = abs(velocity) < Self.restingSpeed ? nil : (velocity, flick.point, now)
        scroll(by: (flick.velocity + velocity) / 2 * ms / 1000, at: flick.point)
    }

    /// One display frame at rest: the part of a line left over glides to the nearer whole line.
    private func settle() {
        guard carried != 0 else { return }
        let target = (carried / lineHeight).rounded() * lineHeight
        let rest = target - carried
        if abs(rest) < 0.5 { carried = target; scroll(by: 0, at: lastPoint) } else { scroll(by: rest * 0.3, at: lastPoint) }
    }

    /// Adds a drag; each whole line in it scrolls the replica or goes to the program.
    private func scroll(by points: CGFloat, at point: CGPoint) {
        guard let renderer, let replica else { return }
        carried += points
        let line = lineHeight
        let lines = Int(carried / line)
        guard lines != 0 else { return }
        carried -= CGFloat(lines) * line
        if let wheel, sotty_replica_wants_wheel(replica.raw) {
            var (col, row): (UInt16, UInt16) = (0, 0)
            // The cell under the finger in the moved canvas.
            sotty_view_cell_at(renderer, point.x * scale, (point.y - canvas.transform.m42) * scale, &col, &row)
            wheel(lines, Int(col), Int(row))
            guard !stalled else { return }
            if unseen.signum() != lines.signum() { unseen = 0; sentAt = CACurrentMediaTime() }
            unseen = max(-2, min(2, unseen + lines))
        } else {
            sotty_replica_scroll(replica.raw, Int32(clamping: lines))
        }
    }
}
