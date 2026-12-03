import XCTest
import CoreGraphics
import CoreText
import ImageIO
import UniformTypeIdentifiers
@testable import SottyClientCore

final class TerminalDrawingTests: XCTestCase {
    func testMetricsKeepFractionalAdvanceAndExcludePaddingFromPTYSize() {
        let m = TerminalMetrics()
        var char: UniChar = 77, glyph: CGGlyph = 0, advance = CGSize.zero
        CTFontGetGlyphsForCharacters(m.font, &char, &glyph, 1)
        CTFontGetAdvancesForGlyphs(m.font, .horizontal, &glyph, &advance, 1)
        XCTAssertEqual(m.cellWidth, advance.width, accuracy: 0.0001)
        XCTAssertNotEqual(m.cellWidth, ceil(m.cellWidth), "fixture font must exercise sub-point advances")
        let size = CGSize(width: 2 * m.inset + 40.25 * m.cellWidth, height: 2 * m.inset + 24.25 * m.cellHeight)
        let geometry = m.geometry(in: size, displayScale: 3)
        XCTAssertEqual(geometry.cols, 40); XCTAssertEqual(geometry.rows, 24)
    }

    func testFallbackInkFitsTheSharedBaselineWithoutClipping() {
        let painter = TerminalPainter(), metrics = painter.metrics
        for (text, width, flags): (String, Int, UInt32) in [("你", 2, 0), ("Ａ", 2, 0), ("！", 2, 0), ("é", 1, 0), ("f́", 1, 2), ("👩‍💻", 2, 0)] {
            let glyph = Glyph(col: 0, text: text, width: width, fg: 0xffffff, bg: 0, flags: flags)
            let ink = painter.inkBounds(of: glyph)
            XCTAssertGreaterThanOrEqual(metrics.baseline - ink.maxY, 0, text)
            XCTAssertLessThanOrEqual(metrics.baseline - ink.minY, metrics.cellHeight, text)
        }
    }

    func testTerminalFixtureRendersWithoutTouchingTheContentInsets() throws {
        let m = TerminalMetrics(), painter = TerminalPainter(metrics: m)
        print("TerminalMetrics font=13 cellWidth=\(m.cellWidth) cellHeight=\(m.cellHeight) baseline=\(m.baseline)")
        let w = 393, h = 520, scale = 3
        let context = try XCTUnwrap(CGContext(data: nil, width: w * scale, height: h * scale, bitsPerComponent: 8, bytesPerRow: w * scale * 4,
                                             space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        context.translateBy(x: 0, y: CGFloat(h * scale)); context.scaleBy(x: CGFloat(scale), y: CGFloat(-scale))
        let columns = m.geometry(in: CGSize(width: w, height: h), displayScale: 3).cols
        let fg: UInt32 = 0xd6dae2, bg: UInt32 = 0x252932
        var rows: [[Glyph]] = []
        func row(_ text: String, flags: UInt32 = 0, foreground: UInt32? = nil, background: UInt32? = nil) {
            var col = 0
            rows.append(text.map { c in
                let wide = c.unicodeScalars.contains { $0.value >= 0x2e80 && $0.value <= 0x9fff || $0.value >= 0x1f000 }
                let glyph = Glyph(col: col, text: String(c), width: wide ? 2 : 1, fg: foreground ?? fg, bg: background ?? bg, flags: flags)
                col += glyph.width; return glyph
            })
        }
        row("中文首行 👩‍💻 f́", flags: 2)
        row("Sotty terminal", flags: 1)
        row("English • 中文混排与宽字符")
        row("你在哪个目录？", foreground: 0xffffff)
        row("当前目录 /Users/henrylo")
        row("组合字符 e\u{301}  é  emoji 👩‍💻")
        row("italic overhang f / bold", flags: 3)
        row("underline and strike", flags: 20)
        row("████▇▆▅▄▃▂▁▏▎▍▌▋▊▉", foreground: 0xe59473)
        row("┌────────────────────────────────┐")
        row("│ terminal grid boundaries       │")
        row("└────────────────────────────────┘")
        row("\u{f007} henrylo \u{e0b0} \u{f015} ~ \u{e0b0} \u{f017} 22:42", background: 0x435d8e)
        row("\u{e0a0} main \u{f07b} src \u{e0b1} ready")
        row("\u{e0b6}\u{e0b4} \u{e0b7}\u{e0b5} \u{e0b8}\u{e0ba} \u{e0bc}\u{e0be} \u{e0b9}\u{e0bb} \u{e0b2}\u{e0b0} \u{e62b}", background: 0x2b6e4f)
        let state = TerminalState(view: 1, revision: 1, cols: columns, rows: rows.count, foreground: fg, background: bg,
                                  cursor: TerminalCursor(row: rows.count - 1, col: 28, visible: true), lines: rows)
        try state.validate()
        painter.draw(state, in: CGRect(x: 0, y: 0, width: w, height: h), context: context, cursor: .block)
        let bytes = try XCTUnwrap(context.data).bindMemory(to: UInt8.self, capacity: w * h * scale * scale * 4)
        // Left/right margins remain the terminal background even for wide glyphs and separators.
        for x in [0, 3, w * scale - 4, w * scale - 1] {
            for y in stride(from: 0, to: h * scale, by: 13) {
                let offset = (y * w * scale + x) * 4
                XCTAssertEqual(Array(UnsafeBufferPointer(start: bytes + offset, count: 3)), [37, 41, 50])
            }
        }
        // The horizontal border spans many fractional-width cells without light seams.
        let borderY = Int((m.inset + 9.5 * m.cellHeight) * CGFloat(scale))
        let left = Int(ceil((m.inset + m.cellWidth) * CGFloat(scale)))
        let right = Int(floor((m.inset + 33 * m.cellWidth) * CGFloat(scale)))
        for x in left..<right {
            let offset = (borderY * w * scale + x) * 4
            XCTAssertEqual(Array(UnsafeBufferPointer(start: bytes + offset, count: 3)), [214, 218, 226])
        }
        let image = try XCTUnwrap(context.makeImage())
        if let path = ProcessInfo.processInfo.environment["SOTTY_RENDER_FIXTURE"] {
            let destination = try XCTUnwrap(CGImageDestinationCreateWithURL(URL(fileURLWithPath: path) as CFURL, UTType.png.identifier as CFString, 1, nil))
            CGImageDestinationAddImage(destination, image, nil); XCTAssertTrue(CGImageDestinationFinalize(destination))
        }
    }
}
