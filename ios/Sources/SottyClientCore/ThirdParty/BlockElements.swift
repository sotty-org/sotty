// Block Elements | U+2580...U+259F
//
// Ported from Ghostty `src/font/sprite/draw/block.zig` and `Fraction` in `common.zig`
// (https://github.com/ghostty-org/ghostty, commit 765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb),
// by way of Sotty's Rust translation in `sotty/crates/sotty-render/src/sprite/block.rs`.
// Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. MIT License; the full text is in
// `LICENSE-ghostty` in this directory.
// Translated to Swift; differences from upstream are marked `Sotty:`.

enum BlockElements {
    private enum Align { case upper, lower, left, right }

    private static let light: UInt8 = 0x40, medium: UInt8 = 0x80, dark: UInt8 = 0xc0, on: UInt8 = 0xff

    static func draw(_ cp: UInt32, _ c: SpriteCanvas) {
        // Sotty: the 1/8 steps are ranges instead of one case per code point; the values are upstream's.
        switch cp {
        case 0x2580: block(c, .upper, 1, 0.5)
        case 0x2581...0x2587: block(c, .lower, 1, Double(cp - 0x2580) / 8)
        case 0x2588: full(c, on)
        case 0x2589...0x258f: block(c, .left, Double(0x2590 - cp) / 8, 1)
        case 0x2590: block(c, .right, 0.5, 1)
        case 0x2591: full(c, light)
        case 0x2592: full(c, medium)
        case 0x2593: full(c, dark)
        case 0x2594: block(c, .upper, 1, 0.125)
        case 0x2595: block(c, .right, 0.125, 1)
        // Quadrants: top left, top right, bottom left, bottom right.
        case 0x2596: quadrant(c, [false, false, true, false])
        case 0x2597: quadrant(c, [false, false, false, true])
        case 0x2598: quadrant(c, [true, false, false, false])
        case 0x2599: quadrant(c, [true, false, true, true])
        case 0x259a: quadrant(c, [true, false, false, true])
        case 0x259b: quadrant(c, [true, true, true, false])
        case 0x259c: quadrant(c, [true, true, false, true])
        case 0x259d: quadrant(c, [false, true, false, false])
        case 0x259e: quadrant(c, [false, true, true, false])
        case 0x259f: quadrant(c, [false, true, true, true])
        default: break
        }
    }

    private static func block(_ c: SpriteCanvas, _ align: Align, _ width: Double, _ height: Double) {
        let w = Int((Double(c.width) * width).rounded()), h = Int((Double(c.height) * height).rounded())
        let x = align == .right ? c.width - w : 0
        let y = align == .lower ? c.height - h : 0
        c.fillBox(x, y, x + w, y + h, on)
    }

    private static func full(_ c: SpriteCanvas, _ shade: UInt8) { c.fillBox(0, 0, c.width, c.height, shade) }

    /// Start coordinate, rounded from the far end so that [0, 1/2) and [1/2, 1) exactly cover odd sizes.
    private static func fracMin(_ f: Double, _ size: Int) -> Int { size - Int(((1 - f) * Double(size)).rounded()) }
    private static func fracMax(_ f: Double, _ size: Int) -> Int { Int((f * Double(size)).rounded()) }

    private static func quadrant(_ c: SpriteCanvas, _ q: [Bool]) {
        let (w, h) = (c.width, c.height)
        func fill(_ x0: Double, _ x1: Double, _ y0: Double, _ y1: Double) {
            c.fillBox(fracMin(x0, w), fracMin(y0, h), fracMax(x1, w), fracMax(y1, h), on)
        }
        if q[0] { fill(0, 0.5, 0, 0.5) }
        if q[1] { fill(0.5, 1, 0, 0.5) }
        if q[2] { fill(0, 0.5, 0.5, 1) }
        if q[3] { fill(0.5, 1, 0.5, 1) }
    }
}
