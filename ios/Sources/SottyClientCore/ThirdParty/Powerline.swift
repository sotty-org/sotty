// Powerline | U+E0B0...U+E0BF
//
// Ported from Ghostty `src/font/sprite/draw/powerline.zig`
// (https://github.com/ghostty-org/ghostty, commit 765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb),
// by way of Sotty's Rust translation in `sotty/crates/sotty-render/src/sprite/powerline.rs`.
// Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. MIT License; the full text is in
// `LICENSE-ghostty` in this directory.
// Translated to Swift and CoreGraphics; differences from upstream are marked `Sotty:`.
// Upstream also implements U+E0D2 and U+E0D4; they are not ported.

import CoreGraphics

enum Powerline {
    static func contains(_ cp: UInt32) -> Bool { (0xe0b0...0xe0bf).contains(cp) }

    /// Cubic Bézier coefficient approximating a quarter circle.
    private static let arc: CGFloat = (2.0.squareRoot() - 1) * 4 / 3

    /// Sotty: draws vector paths into a CoreGraphics context with a top-left origin, filled and
    /// stroked with the context's current colors, instead of rasterizing into an 8-bit canvas.
    /// `box` is the glyph's cells; `cell` is one cell, used by the diagonals as upstream does.
    static func draw(_ cp: UInt32, in cellBox: CGRect, cell: CGSize, lineWidth: CGFloat, context: CGContext) {
        let box = snapped(cellBox, context)
        let (w, h) = (box.width, box.height)
        context.saveGState(); defer { context.restoreGState() }
        context.translateBy(x: box.minX, y: box.minY)
        switch cp {
        case 0xe0b0: triangle(context, (0, 0), (w, h / 2), (0, h))
        case 0xe0b1: chevron(context, w, h, lineWidth)
        case 0xe0b2: triangle(context, (w, 0), (0, h / 2), (w, h))
        case 0xe0b3: flipHorizontal(context, w); chevron(context, w, h, lineWidth)
        case 0xe0b4: halfCircle(context, w, h)
        case 0xe0b5: halfCircleOutline(context, w, h, lineWidth)
        case 0xe0b6: flipHorizontal(context, w); halfCircle(context, w, h)
        case 0xe0b7: flipHorizontal(context, w); halfCircleOutline(context, w, h, lineWidth)
        case 0xe0b8: triangle(context, (0, 0), (w, h), (0, h))
        case 0xe0b9, 0xe0bf: diagonalUpperLeftToLowerRight(context, cell, lineWidth)
        case 0xe0ba: triangle(context, (w, 0), (w, h), (0, h))
        case 0xe0bb, 0xe0bd: diagonalUpperRightToLowerLeft(context, cell, lineWidth)
        case 0xe0bc: triangle(context, (0, 0), (w, 0), (0, h))
        case 0xe0be: triangle(context, (0, 0), (w, 0), (w, h))
        default: break
        }
    }

    /// Sotty: cells have fractional widths here. Backgrounds are filled without antialiasing, so
    /// they end on whole device pixels; moving the box edges to the same pixels keeps the flat
    /// side of a separator flush with the neighboring background instead of leaving a hairline.
    private static func snapped(_ box: CGRect, _ c: CGContext) -> CGRect {
        let toDevice = c.userSpaceToDeviceSpaceTransform
        let device = box.applying(toDevice)
        let rounded = CGRect(x: device.minX.rounded(), y: device.minY.rounded(), width: 0, height: 0)
        let size = CGSize(width: device.maxX.rounded() - rounded.minX, height: device.maxY.rounded() - rounded.minY)
        guard size.width > 0, size.height > 0 else { return box }
        return CGRect(origin: rounded.origin, size: size).applying(toDevice.inverted())
    }

    /// Sotty: mirrors the coordinate system around the cell's vertical center line before drawing,
    /// where upstream reverses each row of the finished canvas.
    private static func flipHorizontal(_ c: CGContext, _ w: CGFloat) {
        c.translateBy(x: w, y: 0); c.scaleBy(x: -1, y: 1)
    }

    private static func triangle(_ c: CGContext, _ a: (CGFloat, CGFloat), _ b: (CGFloat, CGFloat), _ d: (CGFloat, CGFloat)) {
        c.move(to: CGPoint(x: a.0, y: a.1))
        c.addLine(to: CGPoint(x: b.0, y: b.1))
        c.addLine(to: CGPoint(x: d.0, y: d.1))
        c.closePath()
        c.fillPath()
    }

    private static func chevron(_ c: CGContext, _ w: CGFloat, _ h: CGFloat, _ thickness: CGFloat) {
        c.move(to: .zero)
        c.addLine(to: CGPoint(x: w, y: h / 2))
        c.addLine(to: CGPoint(x: 0, y: h))
        c.setLineWidth(thickness); c.setLineCap(.butt)
        c.strokePath()
    }

    private static func halfCirclePath(_ w: CGFloat, _ h: CGFloat, inset: CGFloat, close: Bool) -> CGPath {
        let r = min(w, h / 2) - inset
        let p = CGMutablePath()
        p.move(to: CGPoint(x: 0, y: inset))
        p.addCurve(to: CGPoint(x: r, y: inset + r), control1: CGPoint(x: r * arc, y: inset), control2: CGPoint(x: r, y: inset + r - r * arc))
        p.addLine(to: CGPoint(x: r, y: h - inset - r))
        p.addCurve(to: CGPoint(x: 0, y: h - inset), control1: CGPoint(x: r, y: h - inset - r + r * arc), control2: CGPoint(x: r * arc, y: h - inset))
        if close { p.closeSubpath() }
        return p
    }

    private static func halfCircle(_ c: CGContext, _ w: CGFloat, _ h: CGFloat) {
        c.addPath(halfCirclePath(w, h, inset: 0, close: true)); c.fillPath()
    }

    /// Sotty: upstream strokes only the inside of the path. Insetting the path by half the line
    /// width and stroking it centered gives the same result.
    private static func halfCircleOutline(_ c: CGContext, _ w: CGFloat, _ h: CGFloat, _ thickness: CGFloat) {
        c.addPath(halfCirclePath(w, h, inset: thickness / 2, close: false))
        c.setLineWidth(thickness); c.setLineCap(.butt)
        c.strokePath()
    }

    /// Runs slightly past the corners with the same slope so diagonals in adjacent cells join.
    private static func diagonalUpperRightToLowerLeft(_ c: CGContext, _ cell: CGSize, _ thickness: CGFloat) {
        let (w, h) = (cell.width, cell.height)
        let sx = min(w / h, 1), sy = min(h / w, 1)
        line(c, from: CGPoint(x: w + 0.5 * sx, y: -0.5 * sy), to: CGPoint(x: -0.5 * sx, y: h + 0.5 * sy), thickness)
    }

    private static func diagonalUpperLeftToLowerRight(_ c: CGContext, _ cell: CGSize, _ thickness: CGFloat) {
        let (w, h) = (cell.width, cell.height)
        let sx = min(w / h, 1), sy = min(h / w, 1)
        line(c, from: CGPoint(x: -0.5 * sx, y: -0.5 * sy), to: CGPoint(x: w + 0.5 * sx, y: h + 0.5 * sy), thickness)
    }

    private static func line(_ c: CGContext, from: CGPoint, to: CGPoint, _ thickness: CGFloat) {
        c.move(to: from); c.addLine(to: to)
        c.setLineWidth(thickness); c.setLineCap(.butt)
        c.strokePath()
    }
}
