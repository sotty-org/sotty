// Braille Patterns | U+2800...U+28FF
//
// Ported from Ghostty `src/font/sprite/draw/braille.zig`
// (https://github.com/ghostty-org/ghostty, commit 765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb),
// by way of Sotty's Rust translation in `sotty/crates/sotty-render/src/sprite/braille.rs`.
// Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. MIT License; the full text is in
// `LICENSE-ghostty` in this directory.
// Translated to Swift.

enum Braille {
    /// Bits of the code point's low byte, in Unicode order: the left column top to bottom is bits
    /// 0, 1, 2, 6; the right column is bits 3, 4, 5, 7.
    private static let left = [0, 1, 2, 6], right = [3, 4, 5, 7]

    static func draw(_ cp: UInt32, _ c: SpriteCanvas) {
        let (width, height) = (c.width, c.height)
        var w = min(width / 4, height / 8)
        var xSpacing = width / 4, ySpacing = height / 8
        var xMargin = xSpacing / 2, yMargin = ySpacing / 2
        var xLeft = width - 2 * xMargin - xSpacing - 2 * w
        var yLeft = height - 2 * yMargin - 3 * ySpacing - 4 * w

        // First make sure dots are not zero-sized.
        if xLeft >= 2, yLeft >= 4, w == 0 { w += 1; xLeft -= 2; yLeft -= 4 }
        // Then non-zero margins.
        if xLeft >= 2, xMargin == 0 { xMargin = 1; xLeft -= 2 }
        if yLeft >= 2, yMargin == 0 { yMargin = 1; yLeft -= 2 }
        // Then wider spacing between dots.
        if xLeft >= 1 { xSpacing += 1; xLeft -= 1 }
        if yLeft >= 3 { ySpacing += 1; yLeft -= 3 }
        // Then wider margins.
        if xLeft >= 2 { xMargin += 1; xLeft -= 2 }
        if yLeft >= 2 { yMargin += 1; yLeft -= 2 }
        // Finally bigger dots.
        if xLeft >= 2, yLeft >= 4 { w += 1 }

        let x = [xMargin, xMargin + w + xSpacing]
        let y = (0..<4).map { yMargin + $0 * (w + ySpacing) }
        let bits = cp & 0xff
        for (col, positions) in [left, right].enumerated() {
            for (row, bit) in positions.enumerated() where bits & (1 << bit) != 0 {
                c.fillBox(x[col], y[row], x[col] + w, y[row] + w)
            }
        }
    }
}
