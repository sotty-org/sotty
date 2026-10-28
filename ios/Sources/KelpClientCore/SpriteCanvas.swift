import CoreGraphics

/// Box drawing, block elements and braille are drawn from code instead of a font: font glyphs do not
/// fill the terminal cell, so blocks leave gaps at the top and bottom of the cell and lines do not meet.
enum Sprite {
    static func covers(_ cp: UInt32) -> Bool { (0x2500...0x259f).contains(cp) || (0x2800...0x28ff).contains(cp) }

    /// Light line thickness in device pixels: the font's underline thickness, at least one pixel.
    /// Heavy lines are twice that.
    static func lineThickness(underline: CGFloat, deviceScale: CGFloat) -> Int {
        max(1, Int((underline * deviceScale).rounded()))
    }

    /// Draws `cp` into a canvas of the box's size in device pixels.
    static func render(_ cp: UInt32, width: Int, height: Int, thickness: Int) -> CGImage? {
        guard let canvas = SpriteCanvas(width: width, height: height) else { return nil }
        switch cp {
        case 0x2500...0x257f: BoxDrawing.draw(cp, canvas, thickness: thickness)
        case 0x2580...0x259f: BlockElements.draw(cp, canvas)
        case 0x2800...0x28ff: Braille.draw(cp, canvas)
        default: return nil
        }
        return canvas.image()
    }

    /// The box with its edges rounded to whole device pixels, with its size in pixels. Neighbouring
    /// cells share their rounded edge, so they meet without a seam or an overlap.
    static func pixelBox(_ box: CGRect, _ context: CGContext) -> (rect: CGRect, width: Int, height: Int)? {
        let toDevice = context.userSpaceToDeviceSpaceTransform
        let device = box.applying(toDevice).standardized
        let x0 = device.minX.rounded(), x1 = device.maxX.rounded(), y0 = device.minY.rounded(), y1 = device.maxY.rounded()
        guard x1 > x0, y1 > y0 else { return nil }
        let rect = CGRect(x: x0, y: y0, width: x1 - x0, height: y1 - y0).applying(toDevice.inverted()).standardized
        return (rect, Int(x1 - x0), Int(y1 - y0))
    }

    /// Fills the box with the context's fill color through the canvas coverage, one canvas pixel per
    /// device pixel.
    static func draw(_ image: CGImage, in rect: CGRect, context: CGContext) {
        context.saveGState(); defer { context.restoreGState() }
        // Image row 0 is the top of the cell. The painter's contexts have a top-left origin, where a
        // mask's first row lands at the bottom of the rect, so mirror the rect vertically first.
        context.translateBy(x: 0, y: rect.minY + rect.maxY); context.scaleBy(x: 1, y: -1)
        context.clip(to: rect, mask: image)
        context.fill(rect)
    }
}

/// An 8-bit coverage bitmap with the origin at the top-left corner of the cell, y down. Whole-pixel
/// boxes write pixels directly; curves and diagonals are antialiased by CoreGraphics. Drawing is
/// clipped to the cell.
final class SpriteCanvas {
    let width: Int, height: Int
    private let context: CGContext
    private let stride: Int

    init?(width: Int, height: Int) {
        guard width > 0, height > 0,
              let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                                      space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue),
              context.data != nil else { return nil }
        self.width = width; self.height = height; self.context = context; stride = context.bytesPerRow
        context.translateBy(x: 0, y: CGFloat(height)); context.scaleBy(x: 1, y: -1)
        context.setFillColor(gray: 1, alpha: 1); context.setStrokeColor(gray: 1, alpha: 1)
        context.setShouldAntialias(true)
    }

    /// Sets [x0, x1) x [y0, y1) to `value`, replacing what is there. Parts outside the cell are dropped.
    func fillBox(_ x0: Int, _ y0: Int, _ x1: Int, _ y1: Int, _ value: UInt8 = 255) {
        let (x0, x1) = (min(max(x0, 0), width), min(max(x1, 0), width))
        let (y0, y1) = (min(max(y0, 0), height), min(max(y1, 0), height))
        guard x1 > x0, y1 > y0, let data = context.data else { return }
        let bytes = data.bindMemory(to: UInt8.self, capacity: stride * height)
        for y in y0..<y1 { (bytes + y * stride + x0).update(repeating: value, count: x1 - x0) }
    }

    /// Antialiased fill, painted over what is there.
    func fill(_ path: CGPath) { context.addPath(path); context.fillPath() }

    func stroke(_ path: CGPath, width: CGFloat, cap: CGLineCap = .butt) {
        context.setLineWidth(width); context.setLineCap(cap)
        context.addPath(path); context.strokePath()
    }

    func line(_ x0: CGFloat, _ y0: CGFloat, _ x1: CGFloat, _ y1: CGFloat, width: CGFloat) {
        let path = CGMutablePath(); path.move(to: CGPoint(x: x0, y: y0)); path.addLine(to: CGPoint(x: x1, y: y1))
        stroke(path, width: width)
    }

    func image() -> CGImage? { context.makeImage() }
}
