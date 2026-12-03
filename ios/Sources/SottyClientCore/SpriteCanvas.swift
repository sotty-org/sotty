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

    /// Pixels [x0, x1) x [y0, y1) of a sprite, y down.
    struct Box { let x0, y0, x1, y1: Int }

    /// What a character draws in a box of `width` x `height` device pixels.
    enum Shape {
        /// Boxes that all have one coverage value: lines, blocks, shades and braille. They are filled
        /// as rectangles, which costs far less than a mask.
        case boxes([Box], coverage: UInt8)
        /// Rounded corners and diagonals: an antialiased coverage bitmap of the part with partial
        /// coverage, row 0 at its top, placed at `at` in the cell, and the fully covered pixels around
        /// it as boxes. Drawing an image costs in proportion to its area, and the straight ends of a
        /// rounded corner are most of the cell.
        case bitmap(CGImage, at: Box, full: [Box])
    }

    static func shape(_ cp: UInt32, width: Int, height: Int, thickness: Int) -> Shape? {
        guard let canvas = draw(cp, width: width, height: height, thickness: thickness) else { return nil }
        if let boxes = canvas.boxes { return .boxes(boxes, coverage: canvas.boxCoverage) }
        let (partial, full) = canvas.split()
        guard let partial else { return .boxes(full, coverage: 255) }
        return canvas.image()?.cropping(to: CGRect(x: partial.x0, y: partial.y0, width: partial.x1 - partial.x0, height: partial.y1 - partial.y0))
            .map { .bitmap($0, at: partial, full: full) }
    }

    /// Draws `cp` into a canvas of the box's size in device pixels.
    static func render(_ cp: UInt32, width: Int, height: Int, thickness: Int) -> CGImage? {
        draw(cp, width: width, height: height, thickness: thickness)?.image()
    }

    private static func draw(_ cp: UInt32, width: Int, height: Int, thickness: Int) -> SpriteCanvas? {
        guard let canvas = SpriteCanvas(width: width, height: height) else { return nil }
        switch cp {
        case 0x2500...0x257f: BoxDrawing.draw(cp, canvas, thickness: thickness)
        case 0x2580...0x259f: BlockElements.draw(cp, canvas)
        case 0x2800...0x28ff: Braille.draw(cp, canvas)
        default: return nil
        }
        return canvas
    }

    /// The box with its edges rounded to whole device pixels, with its size in pixels. Neighbouring
    /// cells share their rounded edge, so they meet without a seam or an overlap.
    static func pixelBox(_ box: CGRect, toDevice: CGAffineTransform, toUser: CGAffineTransform) -> (rect: CGRect, width: Int, height: Int)? {
        let device = box.applying(toDevice).standardized
        let x0 = device.minX.rounded(), x1 = device.maxX.rounded(), y0 = device.minY.rounded(), y1 = device.maxY.rounded()
        guard x1 > x0, y1 > y0 else { return nil }
        let rect = CGRect(x: x0, y: y0, width: x1 - x0, height: y1 - y0).applying(toUser).standardized
        return (rect, Int(x1 - x0), Int(y1 - y0))
    }

    /// A copy of a coverage bitmap in one color, premultiplied, with its rows in reverse order: the
    /// painter's contexts have a top-left origin, where an image's first row lands at the bottom of
    /// the rect it is drawn in.
    static func tinted(_ coverage: CGImage, rgb: UInt32) -> CGImage? {
        let (w, h) = (coverage.width, coverage.height)
        guard let gray = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w,
                                   space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue),
              let rgba = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 4 * w,
                                   space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
              let src = gray.data?.bindMemory(to: UInt8.self, capacity: w * h),
              let dst = rgba.data?.bindMemory(to: UInt8.self, capacity: 4 * w * h) else { return nil }
        gray.draw(coverage, in: CGRect(x: 0, y: 0, width: w, height: h))
        let channels = [UInt32((rgb >> 16) & 255), UInt32((rgb >> 8) & 255), UInt32(rgb & 255)]
        for y in 0..<h {
            for x in 0..<w {
                let a = UInt32(src[y * w + x]), o = 4 * ((h - 1 - y) * w + x)
                for i in 0..<3 { dst[o + i] = UInt8((channels[i] * a + 127) / 255) }
                dst[o + 3] = UInt8(a)
            }
        }
        return rgba.makeImage()
    }
}

/// An 8-bit coverage bitmap with the origin at the top-left corner of the cell, y down. Whole-pixel
/// boxes write pixels directly; curves and diagonals are antialiased by CoreGraphics. Drawing is
/// clipped to the cell.
final class SpriteCanvas {
    let width: Int, height: Int
    private let context: CGContext
    private let stride: Int
    /// The boxes drawn so far while the canvas holds nothing else: no path was drawn and every box
    /// set the same nonzero value. Nil once that no longer holds.
    private(set) var boxes: [Sprite.Box]? = []
    private(set) var boxCoverage: UInt8 = 0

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
        if boxes != nil {
            if value != 0, boxes!.isEmpty || value == boxCoverage { boxes!.append(Sprite.Box(x0: x0, y0: y0, x1: x1, y1: y1)); boxCoverage = value } else { boxes = nil }
        }
        let bytes = data.bindMemory(to: UInt8.self, capacity: stride * height)
        for y in y0..<y1 { (bytes + y * stride + x0).update(repeating: value, count: x1 - x0) }
    }

    /// Antialiased fill, painted over what is there.
    func fill(_ path: CGPath) { boxes = nil; context.addPath(path); context.fillPath() }

    func stroke(_ path: CGPath, width: CGFloat, cap: CGLineCap = .butt) {
        boxes = nil
        context.setLineWidth(width); context.setLineCap(cap)
        context.addPath(path); context.strokePath()
    }

    func line(_ x0: CGFloat, _ y0: CGFloat, _ x1: CGFloat, _ y1: CGFloat, width: CGFloat) {
        let path = CGMutablePath(); path.move(to: CGPoint(x: x0, y: y0)); path.addLine(to: CGPoint(x: x1, y: y1))
        stroke(path, width: width)
    }

    func image() -> CGImage? { context.makeImage() }

    /// The smallest box around the pixels with partial coverage, nil when there are none, and the
    /// fully covered pixels outside it as boxes: runs along each row, a run joined onto the one above
    /// it when it covers the same columns.
    func split() -> (partial: Sprite.Box?, full: [Sprite.Box]) {
        guard let data = context.data else { return (nil, []) }
        let bytes = data.bindMemory(to: UInt8.self, capacity: stride * height)
        var (px0, py0, px1, py1) = (width, height, 0, 0)
        for y in 0..<height {
            for x in 0..<width where bytes[y * stride + x] != 0 && bytes[y * stride + x] != 255 {
                px0 = min(px0, x); px1 = max(px1, x + 1); py0 = min(py0, y); py1 = max(py1, y + 1)
            }
        }
        let partial = px1 > px0 ? Sprite.Box(x0: px0, y0: py0, x1: px1, y1: py1) : nil
        var full: [Sprite.Box] = []
        var above: [Int] = []
        for y in 0..<height {
            var row: [Int] = []
            func add(_ x0: Int, _ x1: Int) {
                guard x1 > x0 else { return }
                if let i = above.first(where: { full[$0].x0 == x0 && full[$0].x1 == x1 }) {
                    full[i] = Sprite.Box(x0: x0, y0: full[i].y0, x1: x1, y1: y + 1); row.append(i)
                } else {
                    full.append(Sprite.Box(x0: x0, y0: y, x1: x1, y1: y + 1)); row.append(full.count - 1)
                }
            }
            var x = 0
            while x < width {
                guard bytes[y * stride + x] == 255 else { x += 1; continue }
                var end = x + 1
                while end < width, bytes[y * stride + end] == 255 { end += 1 }
                if let p = partial, (p.y0..<p.y1).contains(y), x < p.x1, end > p.x0 {
                    add(x, p.x0); add(p.x1, end)
                } else {
                    add(x, end)
                }
                x = end
            }
            above = row
        }
        return (partial, full)
    }
}
