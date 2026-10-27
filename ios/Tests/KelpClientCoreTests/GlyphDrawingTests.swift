import XCTest
import CoreGraphics
import CoreText
@testable import KelpClientCore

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

final class GlyphDrawingTests: XCTestCase {
    private let painter = TerminalPainter()
    private var m: TerminalMetrics { painter.metrics }
    /// Cell rect in points for column `col` of row 0.
    private func cell(_ col: Int) -> CGRect { CGRect(x: m.inset + CGFloat(col) * m.cellWidth, y: m.inset, width: m.cellWidth, height: m.cellHeight) }
    private func render(_ s: TerminalState, cursor: CursorStyle = .outline, painter: TerminalPainter? = nil) -> Bitmap {
        let bitmap = Bitmap(width: Int(2 * m.inset + CGFloat(s.cols) * m.cellWidth) + 1, height: Int(2 * m.inset + m.cellHeight) + 1)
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
}
