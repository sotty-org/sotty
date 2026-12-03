import XCTest
import CoreGraphics
@testable import SottyClientCore

/// Frame time of a full 100 x 40 screen at 3x, offscreen. Skipped unless SOTTY_RENDER_BENCH=1, so
/// `swift test` stays fast:
///
///     SOTTY_RENDER_BENCH=1 swift test --filter RenderBenchmarkTests
///
/// Prints one line per content: the median of five runs of ten frames, in milliseconds per frame.
final class RenderBenchmarkTests: XCTestCase {
    func testFrameTime() throws {
        try XCTSkipUnless(ProcessInfo.processInfo.environment["SOTTY_RENDER_BENCH"] == "1", "set SOTTY_RENDER_BENCH=1 to run")
        let painter = TerminalPainter(), m = painter.metrics
        let cols = 100, rows = 40
        let w = Int(2 * m.inset + CGFloat(cols) * m.cellWidth) + 1, h = Int(2 * m.inset + CGFloat(rows) * m.cellHeight) + 1
        let context = try XCTUnwrap(CGContext(data: nil, width: w * 3, height: h * 3, bitsPerComponent: 8, bytesPerRow: w * 3 * 4,
                                              space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        context.translateBy(x: 0, y: CGFloat(h * 3)); context.scaleBy(x: 3, y: -3)
        func screen(_ text: (Int, Int) -> String) -> TerminalState {
            let lines = (0..<rows).map { r in (0..<cols).map { c in Glyph(col: c, text: text(r, c), width: 1, fg: 0xe6e6e6, bg: 0x111216, flags: 0) } }
            return TerminalState(view: 1, revision: 1, cols: cols, rows: rows, foreground: 0xe6e6e6, background: 0x111216,
                                 cursor: TerminalCursor(row: 0, col: 0, visible: false), lines: lines)
        }
        let mix = Array("─│┌┐└┘├┤┬┴┼╭╮╯╰═║█▀▄▌▐░▒▓▖▗▘▙⣿⠁").map(String.init)
        let cases: [(String, TerminalState)] = [("a", screen { _, _ in "a" }), ("─", screen { _, _ in "─" }), ("█", screen { _, _ in "█" }),
                                                ("mix", screen { r, c in mix[(r * 7 + c) % mix.count] })]
        let bounds = CGRect(x: 0, y: 0, width: w, height: h)
        for (name, state) in cases {
            for _ in 0..<3 { painter.draw(state, in: bounds, context: context) }
            var times: [Double] = []
            for _ in 0..<5 {
                let start = DispatchTime.now().uptimeNanoseconds
                for _ in 0..<10 { painter.draw(state, in: bounds, context: context) }
                times.append(Double(DispatchTime.now().uptimeNanoseconds - start) / 1e6 / 10)
            }
            times.sort()
            print(String(format: "BENCH %@ median_ms_per_frame=%.2f min=%.2f max=%.2f", name, times[2], times[0], times[4]))
        }
    }
}
