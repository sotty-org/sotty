import XCTest
import CoreGraphics
import CoreText
import ImageIO
import UniformTypeIdentifiers
@testable import SottyClientCore

/// Offscreen bitmap at 3x with a top-left origin, as on the phone.
private struct Bitmap {
    let width: Int, height: Int, scale = 3
    let context: CGContext
    init(width: Int, height: Int) {
        self.width = width; self.height = height
        context = CGContext(data: nil, width: width * 3, height: height * 3, bitsPerComponent: 8, bytesPerRow: width * 3 * 4,
                            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
        context.translateBy(x: 0, y: CGFloat(height * 3)); context.scaleBy(x: 3, y: -3)
    }
    /// RGB at a point in points.
    func pixel(_ x: CGFloat, _ y: CGFloat) -> [UInt8] {
        let px = min(width * scale - 1, max(0, Int(x * CGFloat(scale)))), py = min(height * scale - 1, max(0, Int(y * CGFloat(scale))))
        let bytes = context.data!.bindMemory(to: UInt8.self, capacity: width * height * scale * scale * 4)
        let offset = (py * width * scale + px) * 4
        return [bytes[offset], bytes[offset + 1], bytes[offset + 2]]
    }
    /// Device-pixel rect of the pixels in `rect` (points) that differ from `background`, or nil.
    func ink(_ rect: CGRect, background: [UInt8] = [0, 0, 0]) -> CGRect? {
        var box: CGRect?
        for y in Int(rect.minY * 3)..<Int(rect.maxY * 3) {
            for x in Int(rect.minX * 3)..<Int(rect.maxX * 3) where pixel(CGFloat(x) / 3 + 0.01, CGFloat(y) / 3 + 0.01) != background {
                box = (box ?? CGRect(x: x, y: y, width: 1, height: 1)).union(CGRect(x: x, y: y, width: 1, height: 1))
            }
        }
        return box
    }
    /// Whether any device pixel in the ranges differs from `background`.
    func hasInk(_ xs: Range<Int>, _ ys: Range<Int>, background: [UInt8] = [0, 0, 0]) -> Bool {
        ys.contains { y in xs.contains { x in pixel(CGFloat(x) / 3 + 0.01, CGFloat(y) / 3 + 0.01) != background } }
    }
    /// Device pixels a rect in points snaps to.
    static func pixels(_ r: CGRect) -> (x: Range<Int>, y: Range<Int>) {
        (Int((r.minX * 3).rounded())..<Int((r.maxX * 3).rounded()), Int((r.minY * 3).rounded())..<Int((r.maxY * 3).rounded()))
    }
    func write(to path: String) throws {
        let image = try XCTUnwrap(context.makeImage())
        let destination = try XCTUnwrap(CGImageDestinationCreateWithURL(URL(fileURLWithPath: path) as CFURL, UTType.png.identifier as CFString, 1, nil))
        CGImageDestinationAddImage(destination, image, nil); XCTAssertTrue(CGImageDestinationFinalize(destination))
    }
    /// Pixels in a rect (points) that equal a color.
    func count(_ rect: CGRect, _ color: [UInt8]) -> Int {
        var n = 0
        for y in Int(rect.minY * 3)..<Int(rect.maxY * 3) { for x in Int(rect.minX * 3)..<Int(rect.maxX * 3) where pixel(CGFloat(x) / 3 + 0.01, CGFloat(y) / 3 + 0.01) == color { n += 1 } }
        return n
    }
}

private let fg: UInt32 = 0xffffff, bg: UInt32 = 0x000000
private let white: [UInt8] = [255, 255, 255], black: [UInt8] = [0, 0, 0]

private func state(_ glyphs: [Glyph], cols: Int = 40, cursor: TerminalCursor = TerminalCursor(row: 0, col: 0, visible: false)) -> TerminalState {
    TerminalState(view: 1, revision: 1, cols: cols, rows: 1, foreground: fg, background: bg, cursor: cursor, lines: [glyphs])
}
private func glyph(_ col: Int, _ text: String, flags: UInt32 = 0) -> Glyph { Glyph(col: col, text: text, width: 1, fg: fg, bg: bg, flags: flags) }
/// One glyph per character, each one column wide.
private func rows(_ texts: [String], cols: Int = 40, fg: UInt32 = fg, bg: UInt32 = bg) -> TerminalState {
    let lines = texts.map { text in text.enumerated().filter { $0.element != " " }.map { Glyph(col: $0.offset, text: String($0.element), width: 1, fg: fg, bg: bg, flags: 0) } }
    return TerminalState(view: 1, revision: 1, cols: cols, rows: texts.count, foreground: fg, background: bg,
                         cursor: TerminalCursor(row: 0, col: 0, visible: false), lines: lines)
}

final class GlyphDrawingTests: XCTestCase {
    private let painter = TerminalPainter()
    private var m: TerminalMetrics { painter.metrics }
    /// Cell rect in points for column `col` of row 0.
    private func cell(_ col: Int, row: Int = 0, metrics: TerminalMetrics? = nil) -> CGRect {
        let m = metrics ?? self.m
        return CGRect(x: m.inset + CGFloat(col) * m.cellWidth, y: m.inset + CGFloat(row) * m.cellHeight, width: m.cellWidth, height: m.cellHeight)
    }
    private func render(_ s: TerminalState, cursor: CursorStyle = .outline, painter: TerminalPainter? = nil) -> Bitmap {
        let m = (painter ?? self.painter).metrics
        let bitmap = Bitmap(width: Int(2 * m.inset + CGFloat(s.cols) * m.cellWidth) + 1, height: Int(2 * m.inset + CGFloat(s.rows) * m.cellHeight) + 1)
        (painter ?? self.painter).draw(s, in: CGRect(x: 0, y: 0, width: bitmap.width, height: bitmap.height), context: bitmap.context, cursor: cursor)
        return bitmap
    }

    func testPowerlineSeparatorsFillTheExpectedHalvesOfTheCell() {
        let codepoints = Array(0xe0b0...0xe0bf).map { UInt32($0) }
        let glyphs = codepoints.enumerated().map { glyph($0.offset * 2, String(UnicodeScalar($0.element)!)) }
        let bitmap = render(state(glyphs))
        func at(_ cp: UInt32, _ fx: CGFloat, _ fy: CGFloat) -> [UInt8] {
            let box = cell(Int(cp - 0xe0b0) * 2)
            return bitmap.pixel(box.minX + fx * box.width, box.minY + fy * box.height)
        }
        // Solid shapes: one point inside, one outside.
        let solid: [(UInt32, (CGFloat, CGFloat), (CGFloat, CGFloat))] = [
            (0xe0b0, (0.15, 0.5), (0.85, 0.12)), (0xe0b2, (0.85, 0.5), (0.15, 0.12)),
            (0xe0b4, (0.2, 0.5), (0.9, 0.04)), (0xe0b6, (0.8, 0.5), (0.1, 0.04)),
            (0xe0b8, (0.1, 0.9), (0.9, 0.1)), (0xe0ba, (0.9, 0.9), (0.1, 0.1)),
            (0xe0bc, (0.1, 0.1), (0.9, 0.9)), (0xe0be, (0.9, 0.1), (0.1, 0.9)),
        ]
        for (cp, inside, outside) in solid {
            XCTAssertEqual(at(cp, inside.0, inside.1), white, String(cp, radix: 16))
            XCTAssertEqual(at(cp, outside.0, outside.1), black, String(cp, radix: 16))
        }
        // Outlines and diagonals leave their interior empty but draw some ink.
        for cp: UInt32 in [0xe0b1, 0xe0b3, 0xe0b5, 0xe0b7, 0xe0b9, 0xe0bb, 0xe0bd, 0xe0bf] {
            let box = cell(Int(cp - 0xe0b0) * 2)
            XCTAssertGreaterThan(Int(box.width * box.height * 9) - bitmap.count(box, black), 0, String(cp, radix: 16))
            XCTAssertLessThan(bitmap.count(box, white), Int(box.width * box.height * 9 / 3), "\(String(cp, radix: 16)) is not filled")
        }
        XCTAssertEqual(at(0xe0b1, 0.15, 0.5), black, "the chevron is an outline")
        XCTAssertEqual(at(0xe0b9, 0.9, 0.1), black); XCTAssertEqual(at(0xe0bb, 0.1, 0.1), black)
        XCTAssertNotEqual(at(0xe0b9, 0.5, 0.5), black, "the diagonal crosses the cell center")
        XCTAssertNotEqual(at(0xe0bb, 0.5, 0.5), black)
    }

    func testControllingDrawsABlockCursorWithInverseTextAndViewOnlyAnOutline() {
        let s = state([glyph(0, "M")], cursor: TerminalCursor(row: 0, col: 0, visible: true))
        let box = cell(0)
        let block = render(s, cursor: .block)
        XCTAssertEqual(block.pixel(box.minX + 0.5, box.minY + 0.5), white, "the cursor cell is filled")
        XCTAssertGreaterThan(block.count(box.insetBy(dx: 1, dy: 2), black), 20, "the character is drawn in the background color")
        let outline = render(s, cursor: .outline)
        XCTAssertEqual(outline.pixel(box.minX + 0.2, box.midY), white, "the outline is on the cell edge")
        XCTAssertEqual(outline.pixel(box.minX + 1.2, box.minY + 1.5), black, "inside the outline stays background")
        let empty = state([], cursor: TerminalCursor(row: 0, col: 3, visible: true))
        XCTAssertEqual(render(empty, cursor: .block).pixel(cell(3).midX, cell(3).midY), white)
        XCTAssertEqual(render(empty, cursor: .outline).pixel(cell(3).midX, cell(3).midY), black)
    }

    func testBlockCursorOverASpriteDrawsItInTheBackgroundColor() {
        for (text, expected) in [("░", 191), ("█", 0)] {
            let bitmap = render(state([glyph(0, text)], cursor: TerminalCursor(row: 0, col: 0, visible: true)), cursor: .block)
            let v = Int(bitmap.pixel(cell(0).midX, cell(0).midY)[0])
            XCTAssertLessThanOrEqual(abs(v - expected), 3, "\(text) under the cursor: \(v), expected \(expected)")
        }
        let bitmap = render(state([glyph(0, "│")], cursor: TerminalCursor(row: 0, col: 0, visible: true)), cursor: .block)
        XCTAssertEqual(bitmap.pixel(cell(0).midX, cell(0).midY), black, "│ under the cursor is in the background color")
        XCTAssertEqual(bitmap.pixel(cell(0).minX + 1, cell(0).midY), white)
    }

    func testMissingIconsAreDetectedAndAvailableFontsClearIt() throws {
        // U+F041 is in Webdings' private-use range and in no font on the default cascade.
        let icon = state([glyph(0, "\u{f041}")])
        XCTAssertTrue(painter.hasUnrenderableSymbols(in: icon))
        XCTAssertFalse(painter.hasUnrenderableSymbols(in: state([glyph(0, "\u{e0b0}"), glyph(1, "\u{f07b}"), glyph(2, "a")])),
                       "powerline and built-in icons are drawn without a font")
        let bitmap = render(icon)
        XCTAssertLessThan(bitmap.count(cell(0), white), 10, "no question-mark box for a missing icon")
        let data = try Data(contentsOf: URL(fileURLWithPath: "/System/Library/Fonts/Supplemental/Webdings.ttf"))
        let descriptor = try XCTUnwrap((CTFontManagerCreateFontDescriptorsFromData(data as CFData) as? [CTFontDescriptor])?.first)
        let withSymbols = TerminalPainter(metrics: TerminalMetrics(fonts: .system(symbols: descriptor)))
        XCTAssertFalse(withSymbols.hasUnrenderableSymbols(in: icon), "the symbols font is on the cascade list")
        XCTAssertEqual(withSymbols.metrics.cellWidth, m.cellWidth, "icons only do not change the grid")
    }

    func testDownloadedFontsSynthesizeBoldAndItalic() throws {
        let data = try Data(contentsOf: URL(fileURLWithPath: "/System/Library/Fonts/Supplemental/Courier New.ttf"))
        let descriptor = try XCTUnwrap((CTFontManagerCreateFontDescriptorsFromData(data as CFData) as? [CTFontDescriptor])?.first)
        let fonts = TerminalFonts(regular: CTFontCreateWithFontDescriptor(descriptor, 13, nil), synthesizeStyles: true)
        let painter = TerminalPainter(metrics: TerminalMetrics(fonts: fonts))
        XCTAssertTrue((CTFontCopyPostScriptName(painter.metrics.font) as String).hasPrefix("CourierNew"))
        let regular = painter.inkBounds(of: glyph(0, "l"))
        let italic = painter.inkBounds(of: glyph(0, "l", flags: 2))
        XCTAssertGreaterThan(italic.maxX, regular.maxX + 0.5, "italic leans right")
        let bitmapOf = { (flags: UInt32) -> Int in
            let b = self.render(state([glyph(0, "H", flags: flags)]), painter: painter)
            return b.count(self.cell(0), white)
        }
        XCTAssertGreaterThan(bitmapOf(1), bitmapOf(0) + 10, "bold is stroked")
    }

    // MARK: Block elements, box drawing, braille

    /// Filled fraction of the cell for each block element, as (x0, x1, y0, y1) rects and a coverage value.
    private func blockShape(_ cp: UInt32) -> (rects: [(CGFloat, CGFloat, CGFloat, CGFloat)], value: Int) {
        let tl: (CGFloat, CGFloat, CGFloat, CGFloat) = (0, 0.5, 0, 0.5), tr: (CGFloat, CGFloat, CGFloat, CGFloat) = (0.5, 1, 0, 0.5)
        let bl: (CGFloat, CGFloat, CGFloat, CGFloat) = (0, 0.5, 0.5, 1), br: (CGFloat, CGFloat, CGFloat, CGFloat) = (0.5, 1, 0.5, 1)
        switch cp {
        case 0x2580: return ([(0, 1, 0, 0.5)], 255)
        case 0x2581...0x2588: return ([(0, 1, 1 - CGFloat(cp - 0x2580) / 8, 1)], 255)
        case 0x2589...0x258f: return ([(0, CGFloat(0x2590 - cp) / 8, 0, 1)], 255)
        case 0x2590: return ([(0.5, 1, 0, 1)], 255)
        case 0x2591: return ([(0, 1, 0, 1)], 0x40)
        case 0x2592: return ([(0, 1, 0, 1)], 0x80)
        case 0x2593: return ([(0, 1, 0, 1)], 0xc0)
        case 0x2594: return ([(0, 1, 0, 0.125)], 255)
        case 0x2595: return ([(0.875, 1, 0, 1)], 255)
        case 0x2596: return ([bl], 255)
        case 0x2597: return ([br], 255)
        case 0x2598: return ([tl], 255)
        case 0x2599: return ([tl, bl, br], 255)
        case 0x259a: return ([tl, br], 255)
        case 0x259b: return ([tl, tr, bl], 255)
        case 0x259c: return ([tl, tr, br], 255)
        case 0x259d: return ([tr], 255)
        case 0x259e: return ([tr, bl], 255)
        case 0x259f: return ([tr, bl, br], 255)
        default: return ([], 0)
        }
    }

    func testBlockElementsFillTheirShareOfTheCellToTheEdges() {
        let codepoints = (0x2580...0x259f).map { UInt32($0) }
        let bitmap = render(state(codepoints.enumerated().map { glyph($0.offset * 2, String(UnicodeScalar($0.element)!)) }, cols: 64))
        for (i, cp) in codepoints.enumerated() {
            let box = cell(i * 2), shape = blockShape(cp)
            // Sample centers of an 8 x 8 grid, plus points 0.4 pt inside each edge and corner.
            var xs = (0..<8).map { (CGFloat($0) + 0.5) / 8 }, ys = xs
            xs += [0.4 / box.width, 1 - 0.4 / box.width]; ys += [0.4 / box.height, 1 - 0.4 / box.height]
            for fx in xs { for fy in ys {
                let inside = shape.rects.contains { fx > $0.0 && fx < $0.1 && fy > $0.2 && fy < $0.3 }
                let v = Int(bitmap.pixel(box.minX + fx * box.width, box.minY + fy * box.height)[0])
                let expected = inside ? shape.value : 0
                XCTAssertLessThanOrEqual(abs(v - expected), 3, "U+\(String(cp, radix: 16)) at (\(fx), \(fy)): \(v), expected \(expected)")
            } }
        }
    }

    func testAdjacentBlocksJoinWithoutSeams() {
        let bitmap = render(rows(["████▛▜", "████▙▟", "▀▀▀▀▄▄"], cols: 8))
        // Full blocks tile the whole rect: no light or dark seam between columns or rows.
        let solid = cell(0).union(cell(3, row: 1)).insetBy(dx: 0.4, dy: 0.4)
        XCTAssertEqual(bitmap.count(solid, white), Int(solid.width * 3) * Int(solid.height * 3), "no seams between full blocks")
        // Quadrants meet their neighbours: ▛▜ over ▙▟ cover everything but the two inner corners.
        let quads = cell(4).union(cell(5, row: 1))
        for (fx, fy, on) in [(0.1, 0.1, true), (0.9, 0.1, true), (0.1, 0.9, true), (0.9, 0.9, true), (0.4, 0.4, false), (0.6, 0.4, false), (0.4, 0.6, false), (0.6, 0.6, false)] as [(CGFloat, CGFloat, Bool)] {
            XCTAssertEqual(bitmap.pixel(quads.minX + fx * quads.width, quads.minY + fy * quads.height), on ? white : black, "(\(fx), \(fy))")
        }
        // An upper half block starts at the very top of its cell and meets the full block above it.
        let column = cell(1).union(cell(1, row: 2))
        for y in stride(from: cell(1).minY + 0.4, to: cell(1, row: 2).midY - 0.4, by: 1.0 / 3) {
            XCTAssertEqual(bitmap.pixel(column.midX, y), white, "column at y \(y)")
        }
    }

    /// Edges a box-drawing character reaches: (up, right, down, left).
    private let boxEdges: [UInt32: (Bool, Bool, Bool, Bool)] = [
        0x2500: (false, true, false, true), 0x2501: (false, true, false, true), 0x2502: (true, false, true, false), 0x2503: (true, false, true, false),
        0x250c: (false, true, true, false), 0x250d: (false, true, true, false), 0x2510: (false, false, true, true), 0x2514: (true, true, false, false),
        0x2518: (true, false, false, true), 0x251c: (true, true, true, false), 0x2524: (true, false, true, true), 0x252c: (false, true, true, true),
        0x2534: (true, true, false, true), 0x253c: (true, true, true, true), 0x254b: (true, true, true, true),
        0x2550: (false, true, false, true), 0x2551: (true, false, true, false), 0x2554: (false, true, true, false), 0x2557: (false, false, true, true),
        0x255a: (true, true, false, false), 0x255d: (true, false, false, true), 0x256c: (true, true, true, true),
        0x256d: (false, true, true, false), 0x256e: (false, false, true, true), 0x256f: (true, false, false, true), 0x2570: (true, true, false, false),
        0x2574: (false, false, false, true), 0x2575: (true, false, false, false), 0x2576: (false, true, false, false), 0x2577: (false, false, true, false),
    ]

    func testBoxDrawingCoversTheRangeAndReachesTheCellEdges() {
        let codepoints = (0x2500...0x257f).map { UInt32($0) }
        let bitmap = render(state(codepoints.enumerated().map { glyph($0.offset * 2, String(UnicodeScalar($0.element)!)) }, cols: 260))
        for (i, cp) in codepoints.enumerated() {
            let box = cell(i * 2), name = "U+\(String(cp, radix: 16))"
            let px = Bitmap.pixels(box), gap = Bitmap.pixels(cell(i * 2 + 1))
            XCTAssertTrue(bitmap.hasInk(px.x, px.y), "\(name) draws something")
            XCTAssertFalse(bitmap.hasInk(gap.x, gap.y), "\(name) stays inside its cell")
            guard let (up, right, down, left) = boxEdges[cp] else { continue }
            // The outermost pixel row or column of the cell.
            XCTAssertEqual(bitmap.hasInk(px.x, px.y.lowerBound..<px.y.lowerBound + 1), up, "\(name) top edge")
            XCTAssertEqual(bitmap.hasInk(px.x, px.y.upperBound - 1..<px.y.upperBound), down, "\(name) bottom edge")
            XCTAssertEqual(bitmap.hasInk(px.x.lowerBound..<px.x.lowerBound + 1, px.y), left, "\(name) left edge")
            XCTAssertEqual(bitmap.hasInk(px.x.upperBound - 1..<px.x.upperBound, px.y), right, "\(name) right edge")
        }
        // Line weights follow the font's underline thickness in device pixels: light, heavy twice that,
        // double two light lines with a light gap.
        let light = max(1, Int((CTFontGetUnderlineThickness(m.font) * 3).rounded()))
        func whiteRun(_ cp: UInt32) -> Int {
            let box = cell(Int(cp - 0x2500) * 2)
            return bitmap.count(CGRect(x: box.midX, y: box.minY, width: 1.0 / 3, height: box.height), white)
        }
        XCTAssertEqual(whiteRun(0x2500), light, "─")
        XCTAssertEqual(whiteRun(0x2501), 2 * light, "━")
        XCTAssertEqual(whiteRun(0x2550), 2 * light, "═")
        let double = cell(Int(0x2550 - 0x2500) * 2)
        XCTAssertEqual(bitmap.pixel(double.midX, double.midY), black, "═ has a gap between its lines")
    }

    func testCornersAndArcsJoinTheirNeighbours() {
        let bitmap = render(rows(["┌─╭─", "│ │ "], cols: 6))
        // Coverage along a pixel column or row of the cell: the edge pixels of a corner must equal
        // the neighbouring line's exactly, or the join shows a faint step.
        func column(_ x: Int, _ box: CGRect) -> [UInt8] { Bitmap.pixels(box).y.map { bitmap.pixel(CGFloat(x) / 3 + 0.01, CGFloat($0) / 3 + 0.01)[0] } }
        func row(_ y: Int, _ box: CGRect) -> [UInt8] { Bitmap.pixels(box).x.map { bitmap.pixel(CGFloat($0) / 3 + 0.01, CGFloat(y) / 3 + 0.01)[0] } }
        for col in [0, 2] {
            let corner = cell(col), right = cell(col + 1), below = cell(col, row: 1)
            let edge = column(Bitmap.pixels(corner).x.upperBound - 1, corner)
            XCTAssertTrue(edge.contains(255), "column \(col) reaches the right edge")
            XCTAssertEqual(edge, column(Bitmap.pixels(right).x.lowerBound, right), "column \(col): the horizontal line continues at the same rows")
            let bottom = row(Bitmap.pixels(corner).y.upperBound - 1, corner)
            XCTAssertTrue(bottom.contains(255), "column \(col) reaches the bottom edge")
            XCTAssertEqual(bottom, row(Bitmap.pixels(below).y.lowerBound, below), "column \(col): the vertical line continues at the same columns")
        }
    }

    /// Coverage of a sprite at a pixel size, row 0 at the top.
    private func spritePixels(_ cp: UInt32, _ w: Int, _ h: Int, _ t: Int) throws -> [UInt8] {
        let image = try XCTUnwrap(Sprite.render(cp, width: w, height: h, thickness: t))
        let context = try XCTUnwrap(CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w,
                                              space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue))
        context.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
        return Array(UnsafeBufferPointer(start: try XCTUnwrap(context.data).bindMemory(to: UInt8.self, capacity: w * h), count: w * h))
    }

    func testArcEdgesMatchStraightLinesAtEverySize() throws {
        // Rounded corners end in exactly the pixels of ─ and │, whatever the cell size and line weight.
        for w in stride(from: 5, through: 40, by: 3) { for h in stride(from: 10, through: 70, by: 5) { for t in 1...3 where 3 * t < w {
            let arcs: [(UInt32, right: Bool, down: Bool)] = [(0x256d, true, true), (0x256e, false, true), (0x256f, false, false), (0x2570, true, false)]
            let horizontal = try spritePixels(0x2500, w, h, t), vertical = try spritePixels(0x2502, w, h, t)
            for (cp, right, down) in arcs {
                let arc = try spritePixels(cp, w, h, t), x = right ? w - 1 : 0, y = down ? h - 1 : 0
                XCTAssertEqual((0..<h).map { arc[$0 * w + x] }, (0..<h).map { horizontal[$0 * w + x] }, "U+\(String(cp, radix: 16)) \(w)x\(h) t\(t) side edge")
                XCTAssertEqual((0..<w).map { arc[y * w + $0] }, (0..<w).map { vertical[y * w + $0] }, "U+\(String(cp, radix: 16)) \(w)x\(h) t\(t) end edge")
            }
        } } }
    }

    func testVerticalDashesStartAtTheTopAndLeaveTheGapAtTheBottom() throws {
        // A whole gap at the bottom, none at the top: stacked cells keep an even rhythm and the first
        // dash meets a line above.
        for (cp, count) in [(0x2506, 3), (0x2507, 3), (0x250a, 4), (0x250b, 4), (0x254e, 2), (0x254f, 2)] as [(UInt32, Int)] {
            for h in [40, 51, 57, 70] {
                let w = 24, pixels = try spritePixels(cp, w, h, 2)
                let column = (0..<h).map { pixels[$0 * w + w / 2] }
                let name = "U+\(String(cp, radix: 16)) h\(h)"
                XCTAssertEqual(column.first, 255, "\(name) starts at the top edge")
                XCTAssertEqual(column.last, 0, "\(name) ends in a gap")
                XCTAssertEqual((0..<h).filter { column[$0] == 255 && ($0 == 0 || column[$0 - 1] == 0) }.count, count, "\(name) dashes")
            }
        }
    }

    func testArcsRunStraightIntoTheirLines() throws {
        // Where a rounded corner leaves the cell through its top or bottom, it starts as a straight
        // line: the pixel rows just inside that edge are the same as │'s, not only the edge row.
        for w in stride(from: 5, through: 40, by: 3) { for h in stride(from: 10, through: 70, by: 5) { for t in 1...3 where 3 * t < w {
            // The curve starts half the cell's shorter side from the line's center.
            let straight = Int(CGFloat((h - t) / 2) + CGFloat(t) / 2 - CGFloat(min(w, h)) / 2)
            guard straight >= 2 else { continue }
            let vertical = try spritePixels(0x2502, w, h, t)
            for (cp, down) in [(0x256d, true), (0x256e, true), (0x256f, false), (0x2570, false)] as [(UInt32, Bool)] {
                let arc = try spritePixels(cp, w, h, t)
                for inset in 1..<straight {
                    let y = down ? h - 1 - inset : inset
                    XCTAssertEqual((0..<w).map { arc[y * w + $0] }, (0..<w).map { vertical[y * w + $0] }, "U+\(String(cp, radix: 16)) \(w)x\(h) t\(t) row \(y)")
                }
            }
        } } }
    }

    func testPainterDrawsEachSpriteExactlyAsItsCoverage() throws {
        // Every box-drawing, block and sample braille character side by side, white on black: each
        // cell must equal the character's coverage bitmap at that cell's pixel size, so filling boxes
        // in batches, joining boxes across cells, shades and the cropped bitmaps of rounded corners
        // and diagonals all land on the same pixels.
        let codepoints = (0x2500...0x259f).map { UInt32($0) } + stride(from: 0x2800, through: 0x28ff, by: 17).map { UInt32($0) }
        let bitmap = render(state(codepoints.enumerated().map { glyph($0.offset, String(UnicodeScalar($0.element)!)) }, cols: codepoints.count))
        let t = max(1, Int((CTFontGetUnderlineThickness(m.font) * 3).rounded()))
        var widths = Set<Int>()
        for (col, cp) in codepoints.enumerated() {
            let px = Bitmap.pixels(cell(col)), (w, h) = (px.x.count, px.y.count)
            widths.insert(w)
            let expected = try spritePixels(cp, w, h, t)
            var worst = 0, at = (0, 0)
            for y in 0..<h { for x in 0..<w {
                let v = Int(bitmap.pixel(CGFloat(px.x.lowerBound + x) / 3 + 0.01, CGFloat(px.y.lowerBound + y) / 3 + 0.01)[0])
                let d = abs(v - Int(expected[y * w + x]))
                if d > worst { (worst, at) = (d, (x, y)) }
            } }
            XCTAssertLessThanOrEqual(worst, 1, "U+\(String(cp, radix: 16)) in a \(w)x\(h) cell differs by \(worst) at \(at)")
        }
        XCTAssertGreaterThan(widths.count, 1, "cells of more than one pixel width")
    }

    func testSpritesFitCellsOfDifferentPixelWidths() {
        // A cell is a fractional number of points wide, so at 3x neighbouring cells are 23 or 24
        // pixels. Each is drawn at its own size: │ stays crisp and centered, ─ and █ have no gaps.
        let n = 12
        let bitmap = render(rows([String(repeating: "│", count: n), String(repeating: "─", count: n), String(repeating: "█", count: n)], cols: n + 2))
        let light = max(1, Int((CTFontGetUnderlineThickness(m.font) * 3).rounded()))
        func value(_ x: Int, _ y: Int) -> UInt8 { bitmap.pixel(CGFloat(x) / 3 + 0.01, CGFloat(y) / 3 + 0.01)[0] }
        var widths = Set<Int>()
        for col in 0..<n {
            let px = Bitmap.pixels(cell(col))
            widths.insert(px.x.count)
            let line = px.x.map { value($0, px.y.lowerBound + px.y.count / 2) }
            XCTAssertEqual(line.filter { $0 == 255 }.count, light, "│ in column \(col) (\(px.x.count) px): \(line)")
            XCTAssertEqual(line.filter { $0 != 0 && $0 != 255 }.count, 0, "│ in column \(col) is crisp: \(line)")
            XCTAssertEqual(line.firstIndex(of: 255), (px.x.count - light) / 2, "│ is centered in column \(col) (\(px.x.count) px): \(line)")
        }
        XCTAssertGreaterThan(widths.count, 1, "cells of more than one pixel width")
        let xs = Bitmap.pixels(cell(0)).x.lowerBound..<Bitmap.pixels(cell(n - 1)).x.upperBound
        let horizontal = Bitmap.pixels(cell(0, row: 1)).y, block = Bitmap.pixels(cell(0, row: 2)).y
        let y = horizontal.lowerBound + (horizontal.count - light) / 2
        XCTAssertEqual(xs.filter { value($0, y) != 255 }, [], "─ runs across every cell")
        XCTAssertEqual(xs.filter { value($0, block.lowerBound + block.count / 2) != 255 }, [], "█ runs across every cell")
    }

    func testBrailleDotsLandInTheirPositions() {
        let bitmap = render(state([glyph(0, "\u{2801}"), glyph(2, "\u{2880}"), glyph(4, "\u{28ff}")], cols: 8))
        let one = cell(0), seven = cell(2), all = cell(4)
        let dot1 = try? XCTUnwrap(bitmap.ink(one))
        XCTAssertLessThan(dot1?.maxX ?? .infinity, one.midX * 3, "dot 1 is in the left column")
        XCTAssertLessThan(dot1?.maxY ?? .infinity, (one.minY + one.height / 4) * 3, "dot 1 is in the top row")
        let dot8 = try? XCTUnwrap(bitmap.ink(seven))
        XCTAssertGreaterThan(dot8?.minX ?? 0, seven.midX * 3, "dot 8 is in the right column")
        XCTAssertGreaterThan(dot8?.minY ?? 0, (seven.minY + seven.height * 3 / 4) * 3, "dot 8 is in the bottom row")
        for col in 0..<2 { for row in 0..<4 {
            let region = CGRect(x: all.minX + CGFloat(col) * all.width / 2, y: all.minY + CGFloat(row) * all.height / 4, width: all.width / 2, height: all.height / 4)
            XCTAssertNotNil(bitmap.ink(region), "⣿ dot at column \(col), row \(row)")
        } }
    }

    // MARK: Text-style symbols and color glyphs

    /// True when any pixel in the rect is not gray, i.e. a color glyph was drawn.
    private func hasColor(_ bitmap: Bitmap, _ rect: CGRect) -> Bool {
        for y in Int(rect.minY * 3)..<Int(rect.maxY * 3) {
            for x in Int(rect.minX * 3)..<Int(rect.maxX * 3) {
                let p = bitmap.pixel(CGFloat(x) / 3 + 0.01, CGFloat(y) / 3 + 0.01)
                if max(p[0], p[1], p[2]) - min(p[0], p[1], p[2]) > 8 { return true }
            }
        }
        return false
    }

    /// The phone's font fallback has no text font with U+23FA and picks Apple Color Emoji. A painter
    /// whose regular font is the emoji font reproduces that on the Mac.
    private lazy var emojiFallback = TerminalPainter(metrics: TerminalMetrics(fonts: TerminalFonts(regular: CTFontCreateWithName("AppleColorEmoji" as CFString, 13, nil))))
    /// As `emojiFallback`, with no text font to redraw symbols from either: the emoji font is the only
    /// one with ⏸ ⏹ ⏺.
    private lazy var emojiOnly = TerminalPainter(metrics: emojiFallback.metrics, textSymbolFonts: [])

    func testRecordSymbolIsARoundDiscInTheForegroundColor() throws {
        for painter in [painter, emojiFallback, emojiOnly] {
            let metrics = painter.metrics, box = cell(0, metrics: metrics)
            let bitmap = render(state([glyph(0, "\u{23fa}")]), painter: painter)
            let name = "\(CTFontCopyPostScriptName(metrics.font)), text fonts \(painter.textSymbolFonts)"
            XCTAssertFalse(hasColor(bitmap, box), "\(name): ⏺ is drawn in the foreground color, not as an emoji")
            let ink = try XCTUnwrap(bitmap.ink(box), name)
            XCTAssertLessThanOrEqual(abs(ink.width - ink.height), 2, "\(name): ⏺ is round, \(ink.size)")
            XCTAssertLessThanOrEqual(abs(ink.midX - box.midX * 3), 1.5, "\(name): ⏺ is centered in its cell")
            XCTAssertEqual(bitmap.pixel(box.midX, ink.midY / 3), white, "\(name): ⏺ is filled")
        }
        // Same size as the text glyph the Mac draws: 0.55 em across, centered 0.34 em above the baseline.
        let ink = try XCTUnwrap(render(state([glyph(0, "\u{23fa}")])).ink(cell(0)))
        XCTAssertEqual(ink.height, 0.55 * 13 * 3, accuracy: 2)
        XCTAssertEqual(ink.midY, (cell(0).minY + m.baseline - 0.3375 * 13) * 3, accuracy: 1.5)
    }

    func testTextDefaultSymbolsUseATextFontAndEmojiStayColor() throws {
        // ☀ defaults to text presentation: a text font draws it in the foreground color.
        let sun = render(state([glyph(0, "\u{2600}")]), painter: emojiFallback)
        XCTAssertNotNil(sun.ink(cell(0, metrics: emojiFallback.metrics)))
        XCTAssertFalse(hasColor(sun, cell(0, metrics: emojiFallback.metrics)), "☀ without VS16 is text")
        XCTAssertNotNil(TerminalPainter.textFont(for: "\u{2600}", size: 13))
        XCTAssertNotNil(TerminalPainter.textFont(for: "\u{2600}\u{fe0e}", size: 13), "VS15 asks for text")
        for text in ["\u{2600}\u{fe0f}", "😀", "a", "\u{2600}\u{2600}"] {
            XCTAssertNil(TerminalPainter.textFont(for: text, size: 13), "\(text) is not a lone text-default symbol")
        }
        // VS16 and emoji-presentation characters stay color.
        for text in ["\u{2600}\u{fe0f}", "\u{23fa}\u{fe0f}", "😀"] {
            XCTAssertTrue(hasColor(render(state([glyph(0, text)]), painter: emojiFallback), cell(0, metrics: emojiFallback.metrics)), text)
            XCTAssertTrue(hasColor(render(state([glyph(0, text)])), cell(0)), text)
        }
    }

    func testTextWiderThanItsCellShrinksInBothDirections() throws {
        let bitmap = render(state([glyph(0, "M"), glyph(2, "MMM")], cols: 4))
        let one = try XCTUnwrap(bitmap.ink(cell(0))), three = try XCTUnwrap(bitmap.ink(cell(2)))
        XCTAssertEqual(three.height / one.height, 1.0 / 3, accuracy: 0.08, "MMM in one cell is a third as tall as M: \(three.size) vs \(one.size)")
        XCTAssertLessThanOrEqual(three.maxX, cell(2).maxX * 3 + 1, "MMM fits its cell")
        XCTAssertEqual(three.maxY, one.maxY, accuracy: 1.5, "MMM stays on the baseline")
    }

    func testColorGlyphsScaleUniformlyIntoTheirCells() throws {
        for text in ["😀", "\u{23fa}\u{fe0f}"] {
            let bitmap = render(state([glyph(2, text)], cols: 6)), box = cell(2)
            let ink = try XCTUnwrap(bitmap.ink(cell(1).union(cell(3))), text)
            XCTAssertEqual(ink.width / ink.height, 1, accuracy: 0.15, "\(text) keeps its aspect ratio, \(ink.size)")
            XCTAssertGreaterThanOrEqual(ink.minX, box.minX * 3 - 1, "\(text) fits its cell")
            XCTAssertLessThanOrEqual(ink.maxX, box.maxX * 3 + 1, "\(text) fits its cell")
            XCTAssertGreaterThan(ink.width, box.width * 3 * 0.8, "\(text) fills the cell width")
        }
    }

    /// Writes a sample of the mascot, the reply marker and box drawing when SOTTY_GLYPH_SAMPLE is set.
    func testGlyphSample() throws {
        let background: UInt32 = 0x1e1f24, text: UInt32 = 0xe6e6e6
        func line(_ s: String, _ color: UInt32) -> [Glyph] {
            var col = 0
            return s.compactMap { c in
                defer { col += 1 }
                return c == " " ? nil : Glyph(col: col, text: String(c), width: 1, fg: color, bg: background, flags: 0)
            }
        }
        let lines: [[Glyph]] = [
            line(" ▐▛███▜▌", 0xd77757), line("▝▜█████▛▘", 0xd77757), line("  ▘▘ ▝▝", 0xd77757),
            line("", text),
            line("⏺ Reply text", text), line("⏺\u{fe0f} 😀 emoji with VS16 stay color", text),
            line("", text),
            line("┌─┬─┐ ╭──╮ ╔═╦═╗ ┏━┳━┓", text), line("│ │ │ │  │ ║ ║ ║ ┃ ┃ ┃", text),
            line("├─┼─┤ ╰──╯ ╠═╬═╣ ┣━╋━┫", text), line("└─┴─┘      ╚═╩═╝ ┗━┻━┛", text),
            line("┄┄┄ ┆ ┅┅ ┇ ╌╍ ╎╏ ╱╲╳ ╶╴╵╷", text),
            line("░░▒▒▓▓██ ▀▄▌▐▔▕ ▖▗▘▙▚▛▜▝▞▟", text), line("⣿⠁⢀⡇⣀ ▁▂▃▄▅▆▇█ ▏▎▍▌▋▊▉", text),
        ]
        let s = TerminalState(view: 1, revision: 1, cols: 32, rows: lines.count, foreground: text, background: background,
                              cursor: TerminalCursor(row: 0, col: 0, visible: false), lines: lines)
        try s.validate()
        let bitmap = render(s)
        if let path = ProcessInfo.processInfo.environment["SOTTY_GLYPH_SAMPLE"] { try bitmap.write(to: path) }
    }
}
