// Box Drawing | U+2500...U+257F
//
// Ported from Ghostty `src/font/sprite/draw/box.zig` and `common.zig`
// (https://github.com/ghostty-org/ghostty, commit 765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb),
// by way of Sotty's Rust translation in `sotty/crates/sotty-render/src/sprite/box_drawing.rs`.
// Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. MIT License; the full text is in
// `LICENSE-ghostty` in this directory.
// Translated to Swift and CoreGraphics; differences from upstream are marked `Sotty:`.

import CoreGraphics

enum BoxDrawing {
    private enum Style { case none, light, heavy, double }

    /// A classic line character: the style from the center to each edge.
    private struct Lines { var up: Style, right: Style, down: Style, left: Style }

    private enum Corner { case tl, tr, bl, br }

    /// `thickness` is the light line in pixels; heavy is twice that.
    static func draw(_ cp: UInt32, _ c: SpriteCanvas, thickness: Int) {
        let N = Style.none, L = Style.light, H = Style.heavy, D = Style.double
        func lines(_ up: Style, _ right: Style, _ down: Style, _ left: Style) -> Lines { Lines(up: up, right: right, down: down, left: left) }
        let light = thickness, heavy = 2 * thickness
        // Sotty: upstream has one switch case per code point; the line characters are a table of
        // (up, right, down, left) with upstream's values.
        let l: Lines
        switch cp {
        case 0x2500: l = lines(N, L, N, L)
        case 0x2501: l = lines(N, H, N, H)
        case 0x2502: l = lines(L, N, L, N)
        case 0x2503: l = lines(H, N, H, N)
        case 0x2504: return dashHorizontal(c, 3, light, max(4, light))
        case 0x2505: return dashHorizontal(c, 3, heavy, max(4, light))
        case 0x2506: return dashVertical(c, 3, light, max(4, light))
        case 0x2507: return dashVertical(c, 3, heavy, max(4, light))
        case 0x2508: return dashHorizontal(c, 4, light, max(4, light))
        case 0x2509: return dashHorizontal(c, 4, heavy, max(4, light))
        case 0x250a: return dashVertical(c, 4, light, max(4, light))
        case 0x250b: return dashVertical(c, 4, heavy, max(4, light))
        case 0x250c: l = lines(N, L, L, N)
        case 0x250d: l = lines(N, H, L, N)
        case 0x250e: l = lines(N, L, H, N)
        case 0x250f: l = lines(N, H, H, N)
        case 0x2510: l = lines(N, N, L, L)
        case 0x2511: l = lines(N, N, L, H)
        case 0x2512: l = lines(N, N, H, L)
        case 0x2513: l = lines(N, N, H, H)
        case 0x2514: l = lines(L, L, N, N)
        case 0x2515: l = lines(L, H, N, N)
        case 0x2516: l = lines(H, L, N, N)
        case 0x2517: l = lines(H, H, N, N)
        case 0x2518: l = lines(L, N, N, L)
        case 0x2519: l = lines(L, N, N, H)
        case 0x251a: l = lines(H, N, N, L)
        case 0x251b: l = lines(H, N, N, H)
        case 0x251c: l = lines(L, L, L, N)
        case 0x251d: l = lines(L, H, L, N)
        case 0x251e: l = lines(H, L, L, N)
        case 0x251f: l = lines(L, L, H, N)
        case 0x2520: l = lines(H, L, H, N)
        case 0x2521: l = lines(H, H, L, N)
        case 0x2522: l = lines(L, H, H, N)
        case 0x2523: l = lines(H, H, H, N)
        case 0x2524: l = lines(L, N, L, L)
        case 0x2525: l = lines(L, N, L, H)
        case 0x2526: l = lines(H, N, L, L)
        case 0x2527: l = lines(L, N, H, L)
        case 0x2528: l = lines(H, N, H, L)
        case 0x2529: l = lines(H, N, L, H)
        case 0x252a: l = lines(L, N, H, H)
        case 0x252b: l = lines(H, N, H, H)
        case 0x252c: l = lines(N, L, L, L)
        case 0x252d: l = lines(N, L, L, H)
        case 0x252e: l = lines(N, H, L, L)
        case 0x252f: l = lines(N, H, L, H)
        case 0x2530: l = lines(N, L, H, L)
        case 0x2531: l = lines(N, L, H, H)
        case 0x2532: l = lines(N, H, H, L)
        case 0x2533: l = lines(N, H, H, H)
        case 0x2534: l = lines(L, L, N, L)
        case 0x2535: l = lines(L, L, N, H)
        case 0x2536: l = lines(L, H, N, L)
        case 0x2537: l = lines(L, H, N, H)
        case 0x2538: l = lines(H, L, N, L)
        case 0x2539: l = lines(H, L, N, H)
        case 0x253a: l = lines(H, H, N, L)
        case 0x253b: l = lines(H, H, N, H)
        case 0x253c: l = lines(L, L, L, L)
        case 0x253d: l = lines(L, L, L, H)
        case 0x253e: l = lines(L, H, L, L)
        case 0x253f: l = lines(L, H, L, H)
        case 0x2540: l = lines(H, L, L, L)
        case 0x2541: l = lines(L, L, H, L)
        case 0x2542: l = lines(H, L, H, L)
        case 0x2543: l = lines(H, L, L, H)
        case 0x2544: l = lines(H, H, L, L)
        case 0x2545: l = lines(L, L, H, H)
        case 0x2546: l = lines(L, H, H, L)
        case 0x2547: l = lines(H, H, L, H)
        case 0x2548: l = lines(L, H, H, H)
        case 0x2549: l = lines(H, L, H, H)
        case 0x254a: l = lines(H, H, H, L)
        case 0x254b: l = lines(H, H, H, H)
        case 0x254c: return dashHorizontal(c, 2, light, light)
        case 0x254d: return dashHorizontal(c, 2, heavy, heavy)
        case 0x254e: return dashVertical(c, 2, light, heavy)
        case 0x254f: return dashVertical(c, 2, heavy, heavy)
        case 0x2550: l = lines(N, D, N, D)
        case 0x2551: l = lines(D, N, D, N)
        case 0x2552: l = lines(N, D, L, N)
        case 0x2553: l = lines(N, L, D, N)
        case 0x2554: l = lines(N, D, D, N)
        case 0x2555: l = lines(N, N, L, D)
        case 0x2556: l = lines(N, N, D, L)
        case 0x2557: l = lines(N, N, D, D)
        case 0x2558: l = lines(L, D, N, N)
        case 0x2559: l = lines(D, L, N, N)
        case 0x255a: l = lines(D, D, N, N)
        case 0x255b: l = lines(L, N, N, D)
        case 0x255c: l = lines(D, N, N, L)
        case 0x255d: l = lines(D, N, N, D)
        case 0x255e: l = lines(L, D, L, N)
        case 0x255f: l = lines(D, L, D, N)
        case 0x2560: l = lines(D, D, D, N)
        case 0x2561: l = lines(L, N, L, D)
        case 0x2562: l = lines(D, N, D, L)
        case 0x2563: l = lines(D, N, D, D)
        case 0x2564: l = lines(N, D, L, D)
        case 0x2565: l = lines(N, L, D, L)
        case 0x2566: l = lines(N, D, D, D)
        case 0x2567: l = lines(L, D, N, D)
        case 0x2568: l = lines(D, L, N, L)
        case 0x2569: l = lines(D, D, N, D)
        case 0x256a: l = lines(L, D, L, D)
        case 0x256b: l = lines(D, L, D, L)
        case 0x256c: l = lines(D, D, D, D)
        case 0x256d: return arc(c, .br, light)
        case 0x256e: return arc(c, .bl, light)
        case 0x256f: return arc(c, .tl, light)
        case 0x2570: return arc(c, .tr, light)
        case 0x2571: return diagonalUpperRightToLowerLeft(c, light)
        case 0x2572: return diagonalUpperLeftToLowerRight(c, light)
        case 0x2573:
            diagonalUpperRightToLowerLeft(c, light)
            return diagonalUpperLeftToLowerRight(c, light)
        case 0x2574: l = lines(N, N, N, L)
        case 0x2575: l = lines(L, N, N, N)
        case 0x2576: l = lines(N, L, N, N)
        case 0x2577: l = lines(N, N, L, N)
        case 0x2578: l = lines(N, N, N, H)
        case 0x2579: l = lines(H, N, N, N)
        case 0x257a: l = lines(N, H, N, N)
        case 0x257b: l = lines(N, N, H, N)
        case 0x257c: l = lines(N, H, N, L)
        case 0x257d: l = lines(L, N, H, N)
        case 0x257e: l = lines(N, L, N, H)
        case 0x257f: l = lines(H, N, L, N)
        default: return
        }
        linesChar(c, l, light: light, heavy: heavy)
    }

    private static func linesChar(_ c: SpriteCanvas, _ lines: Lines, light lightPx: Int, heavy heavyPx: Int) {
        let (cw, ch) = (c.width, c.height)

        let hLightTop = max(0, ch - lightPx) / 2
        let hLightBottom = hLightTop + lightPx
        let hHeavyTop = max(0, ch - heavyPx) / 2
        let hHeavyBottom = hHeavyTop + heavyPx
        let hDoubleTop = max(0, hLightTop - lightPx)
        let hDoubleBottom = hLightBottom + lightPx

        let vLightLeft = max(0, cw - lightPx) / 2
        let vLightRight = vLightLeft + lightPx
        let vHeavyLeft = max(0, cw - heavyPx) / 2
        let vHeavyRight = vHeavyLeft + heavyPx
        let vDoubleLeft = max(0, vLightLeft - lightPx)
        let vDoubleRight = vLightRight + lightPx

        let upBottom: Int
        if lines.left == .heavy || lines.right == .heavy {
            upBottom = hHeavyBottom
        } else if lines.left != lines.right || lines.down == lines.up {
            upBottom = lines.left == .double || lines.right == .double ? hDoubleBottom : hLightBottom
        } else if lines.left == .none && lines.right == .none {
            upBottom = hLightBottom
        } else {
            upBottom = hLightTop
        }
        let downTop: Int
        if lines.left == .heavy || lines.right == .heavy {
            downTop = hHeavyTop
        } else if lines.left != lines.right || lines.up == lines.down {
            downTop = lines.left == .double || lines.right == .double ? hDoubleTop : hLightTop
        } else if lines.left == .none && lines.right == .none {
            downTop = hLightTop
        } else {
            downTop = hLightBottom
        }
        let leftRight: Int
        if lines.up == .heavy || lines.down == .heavy {
            leftRight = vHeavyRight
        } else if lines.up != lines.down || lines.left == lines.right {
            leftRight = lines.up == .double || lines.down == .double ? vDoubleRight : vLightRight
        } else if lines.up == .none && lines.down == .none {
            leftRight = vLightRight
        } else {
            leftRight = vLightLeft
        }
        let rightLeft: Int
        if lines.up == .heavy || lines.down == .heavy {
            rightLeft = vHeavyLeft
        } else if lines.up != lines.down || lines.right == lines.left {
            rightLeft = lines.up == .double || lines.down == .double ? vDoubleLeft : vLightLeft
        } else if lines.up == .none && lines.down == .none {
            rightLeft = vLightLeft
        } else {
            rightLeft = vLightRight
        }

        let b = { (x0: Int, y0: Int, x1: Int, y1: Int) in c.fillBox(x0, y0, x1, y1) }
        switch lines.up {
        case .none: break
        case .light: b(vLightLeft, 0, vLightRight, upBottom)
        case .heavy: b(vHeavyLeft, 0, vHeavyRight, upBottom)
        case .double:
            let leftBottom = lines.left == .double ? hLightTop : upBottom
            let rightBottom = lines.right == .double ? hLightTop : upBottom
            b(vDoubleLeft, 0, vLightLeft, leftBottom)
            b(vLightRight, 0, vDoubleRight, rightBottom)
        }
        switch lines.right {
        case .none: break
        case .light: b(rightLeft, hLightTop, cw, hLightBottom)
        case .heavy: b(rightLeft, hHeavyTop, cw, hHeavyBottom)
        case .double:
            let topLeft = lines.up == .double ? vLightRight : rightLeft
            let bottomLeft = lines.down == .double ? vLightRight : rightLeft
            b(topLeft, hDoubleTop, cw, hLightTop)
            b(bottomLeft, hLightBottom, cw, hDoubleBottom)
        }
        switch lines.down {
        case .none: break
        case .light: b(vLightLeft, downTop, vLightRight, ch)
        case .heavy: b(vHeavyLeft, downTop, vHeavyRight, ch)
        case .double:
            let leftTop = lines.left == .double ? hLightBottom : downTop
            let rightTop = lines.right == .double ? hLightBottom : downTop
            b(vDoubleLeft, leftTop, vLightLeft, ch)
            b(vLightRight, rightTop, vDoubleRight, ch)
        }
        switch lines.left {
        case .none: break
        case .light: b(0, hLightTop, leftRight, hLightBottom)
        case .heavy: b(0, hHeavyTop, leftRight, hHeavyBottom)
        case .double:
            let topRight = lines.up == .double ? vLightLeft : leftRight
            let bottomRight = lines.down == .double ? vLightLeft : leftRight
            b(0, hDoubleTop, topRight, hLightTop)
            b(0, hLightBottom, bottomRight, hDoubleBottom)
        }
    }

    // Sotty: the canvas ends at the cell edge, so the parts of a diagonal that upstream draws past the
    // corners are clipped. Diagonals in neighbouring cells still meet at the shared corner.
    private static func diagonalUpperRightToLowerLeft(_ c: SpriteCanvas, _ thickness: Int) {
        let (w, h) = (CGFloat(c.width), CGFloat(c.height))
        // Run slightly past the corners with the same slope, so diagonals in neighbouring cells join.
        let sx = min(w / h, 1), sy = min(h / w, 1)
        c.line(w + 0.5 * sx, -0.5 * sy, -0.5 * sx, h + 0.5 * sy, width: CGFloat(thickness))
    }

    private static func diagonalUpperLeftToLowerRight(_ c: SpriteCanvas, _ thickness: Int) {
        let (w, h) = (CGFloat(c.width), CGFloat(c.height))
        let sx = min(w / h, 1), sy = min(h / w, 1)
        c.line(-0.5 * sx, -0.5 * sy, w + 0.5 * sx, h + 0.5 * sy, width: CGFloat(thickness))
    }

    private static func arc(_ c: SpriteCanvas, _ corner: Corner, _ thick: Int) {
        let (w, h, t) = (CGFloat(c.width), CGFloat(c.height), CGFloat(thick))
        let cx = CGFloat(max(0, c.width - thick) / 2) + t / 2
        let cy = CGFloat(max(0, c.height - thick) / 2) + t / 2
        let r = min(w, h) / 2
        // How far the middle control points sit from the center.
        let s: CGFloat = 0.25
        let p = CGMutablePath()
        switch corner {
        case .tl:
            p.move(to: CGPoint(x: cx, y: 0)); p.addLine(to: CGPoint(x: cx, y: cy - r))
            p.addCurve(to: CGPoint(x: cx - r, y: cy), control1: CGPoint(x: cx, y: cy - s * r), control2: CGPoint(x: cx - s * r, y: cy))
            p.addLine(to: CGPoint(x: 0, y: cy))
        case .tr:
            p.move(to: CGPoint(x: cx, y: 0)); p.addLine(to: CGPoint(x: cx, y: cy - r))
            p.addCurve(to: CGPoint(x: cx + r, y: cy), control1: CGPoint(x: cx, y: cy - s * r), control2: CGPoint(x: cx + s * r, y: cy))
            p.addLine(to: CGPoint(x: w, y: cy))
        case .bl:
            p.move(to: CGPoint(x: cx, y: h)); p.addLine(to: CGPoint(x: cx, y: cy + r))
            p.addCurve(to: CGPoint(x: cx - r, y: cy), control1: CGPoint(x: cx, y: cy + s * r), control2: CGPoint(x: cx - s * r, y: cy))
            p.addLine(to: CGPoint(x: 0, y: cy))
        case .br:
            p.move(to: CGPoint(x: cx, y: h)); p.addLine(to: CGPoint(x: cx, y: cy + r))
            p.addCurve(to: CGPoint(x: cx + r, y: cy), control1: CGPoint(x: cx, y: cy + s * r), control2: CGPoint(x: cx + s * r, y: cy))
            p.addLine(to: CGPoint(x: w, y: cy))
        }
        c.stroke(p, width: t, cap: .butt)
        // Sotty: the antialiased stroke is not fully opaque at the cell edge and has a faint fringe
        // around it, so it would not meet ─ and │ cleanly. Make the two edge lines the arc touches
        // exactly like the straight lines: full inside the line width, empty outside.
        let (cw, ch) = (c.width, c.height)
        let vl = max(0, c.width - thick) / 2, ht = max(0, c.height - thick) / 2
        let up = corner == .tl || corner == .tr, left = corner == .tl || corner == .bl
        let y = up ? 0 : ch - 1
        c.fillBox(0, y, cw, y + 1, 0)
        c.fillBox(vl, y, vl + thick, y + 1, 255)
        let x = left ? 0 : cw - 1
        c.fillBox(x, 0, x + 1, ch, 0)
        c.fillBox(x, ht, x + 1, ht + thick, 255)
    }

    /// Horizontal dashes: even dashes and gaps when tiled, half a gap at each end.
    private static func dashHorizontal(_ c: SpriteCanvas, _ count: Int, _ thick: Int, _ desiredGap: Int) {
        let w = c.width, gapCount = count
        if w < count + gapCount {
            // Too few pixels for dashes: a solid line.
            let y = max(0, c.height - thick) / 2
            return c.fillBox(0, y, w, y + thick)
        }
        let gap = min(desiredGap, w / (2 * count))
        let totalDash = w - gapCount * gap
        let dash = totalDash / count
        var extra = totalDash % count
        let y = max(0, c.height - thick) / 2
        var x = gap / 2
        for _ in 0..<count {
            var x1 = x + dash
            if extra > 0 { extra -= 1; x1 += 1 }
            c.fillBox(x, y, x1, y + thick)
            x = x1 + gap
        }
    }

    /// Vertical dashes: a whole gap at the bottom, so they join the solid lines above and below.
    private static func dashVertical(_ c: SpriteCanvas, _ count: Int, _ thick: Int, _ desiredGap: Int) {
        let h = c.height, gapCount = count
        if h < count + gapCount {
            let x = max(0, c.width - thick) / 2
            return c.fillBox(x, 0, x + thick, h)
        }
        let gap = min(desiredGap, h / (2 * count))
        let totalDash = h - gapCount * gap
        let dash = totalDash / count
        var extra = totalDash % count
        let x = max(0, c.width - thick) / 2
        var y = 0
        for _ in 0..<count {
            var y1 = y + dash
            if extra > 0 { extra -= 1; y1 += 1 }
            c.fillBox(x, y, x + thick, y1)
            y = y1 + gap
        }
    }
}
