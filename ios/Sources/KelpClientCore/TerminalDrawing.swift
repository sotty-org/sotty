import Foundation
import CoreGraphics
import CoreText

/// The fonts a terminal draws with. The system set is Menlo; a downloaded set has no registered
/// bold or italic faces, so those styles are synthesized.
public struct TerminalFonts {
    public let regular: CTFont
    /// Extra fallback for private-use icons, appended to the regular font's cascade list.
    public let symbols: CTFontDescriptor?
    public let synthesizeStyles: Bool
    public init(regular: CTFont, symbols: CTFontDescriptor? = nil, synthesizeStyles: Bool = false) {
        self.regular = regular; self.symbols = symbols; self.synthesizeStyles = synthesizeStyles
    }
    public static let defaultSize: CGFloat = 13
    public static func system(symbols: CTFontDescriptor? = nil) -> TerminalFonts {
        TerminalFonts(regular: CTFontCreateWithName("Menlo-Regular" as CFString, defaultSize, nil), symbols: symbols)
    }
    /// Applies the symbols fallback to a font or one of its style copies.
    func cascaded(_ font: CTFont) -> CTFont {
        guard let symbols else { return font }
        let descriptor = CTFontDescriptorCreateWithAttributes([kCTFontCascadeListAttribute as String: [symbols]] as CFDictionary)
        return CTFontCreateCopyWithAttributes(font, CTFontGetSize(font), nil, descriptor)
    }
}

/// Terminal positions remain host-owned; these metrics only choose the local grid size.
public struct TerminalMetrics {
    public let fonts: TerminalFonts
    public let font: CTFont
    public let cellWidth: CGFloat
    public let cellHeight: CGFloat
    public let baseline: CGFloat
    public let inset: CGFloat = 8
    public init(fontName: String = "Menlo-Regular", size: CGFloat = TerminalFonts.defaultSize) {
        self.init(fonts: TerminalFonts(regular: CTFontCreateWithName(fontName as CFString, size, nil)))
    }
    public init(fonts: TerminalFonts) {
        self.fonts = fonts
        font = fonts.cascaded(fonts.regular)
        var character: UniChar = 77, glyph: CGGlyph = 0
        CTFontGetGlyphsForCharacters(font, &character, &glyph, 1)
        var advance = CGSize.zero
        CTFontGetAdvancesForGlyphs(font, .horizontal, &glyph, &advance, 1)
        // Rounding every column to a point adds several columns of artificial spacing.
        cellWidth = max(1, advance.width)
        let wideFont = CTFontCreateCopyWithAttributes(font, 2 * cellWidth, nil, nil)
        // Use actual fallback ink rather than its often very generous line spacing.
        let italic = TerminalPainter.styled(font, fonts: fonts, bold: false, italic: true).font
        let samples: [(CTFont, String)] = [(wideFont, "中文国"), (italic, "MgÉf́"), (font, "👩‍💻😀")]
        let ink = samples.map { sample -> CGRect in
            let string = NSAttributedString(string: sample.1, attributes: [NSAttributedString.Key(kCTFontAttributeName as String): sample.0])
            return CTLineGetBoundsWithOptions(CTLineCreateWithAttributedString(string), [.useGlyphPathBounds])
        }
        let ascent = max(CTFontGetAscent(font), ink.map(\.maxY).max() ?? 0)
        let descent = max(CTFontGetDescent(font), -(ink.map(\.minY).min() ?? 0))
        cellHeight = ceil(ascent + descent) + 2
        baseline = (cellHeight - ascent - descent) / 2 + ascent
    }
    public func geometry(in size: CGSize, displayScale: CGFloat) -> Geometry {
        Geometry(cols: Int(max(0, size.width - 2 * inset) / cellWidth),
                 rows: Int(max(0, size.height - 2 * inset) / cellHeight),
                 cellWidth: Int((cellWidth * displayScale).rounded()),
                 cellHeight: Int((cellHeight * displayScale).rounded()))
    }
}

public enum CursorStyle {
    /// Filled cell with the character in the background color: this phone controls the Mac.
    case block
    /// Hollow box: view only.
    case outline
}

/// Draws into a top-left-origin context on both iOS and the offscreen test harness.
public final class TerminalPainter {
    public let metrics: TerminalMetrics
    private var lines: [LineKey: CachedLine] = [:]
    private struct LineKey: Hashable { let text: String; let flags: UInt32; let width: Int }
    private struct CachedLine { let line: CTLine; let syntheticBold: Bool; let missing: Bool }
    public init(metrics: TerminalMetrics = TerminalMetrics()) { self.metrics = metrics }
    private static let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)!
    public static func color(_ rgb: UInt32) -> CGColor {
        CGColor(colorSpace: colorSpace,
                components: [CGFloat((rgb >> 16) & 255) / 255, CGFloat((rgb >> 8) & 255) / 255,
                             CGFloat(rgb & 255) / 255, 1])!
    }
    public func draw(_ state: TerminalState?, in bounds: CGRect, context: CGContext, cursor style: CursorStyle = .outline) {
        context.setFillColor(Self.color(state?.background ?? 0x111216)); context.fill(bounds)
        guard let state else { return }
        let m = metrics
        let available = bounds.insetBy(dx: m.inset, dy: m.inset)
        guard available.width > 0, available.height > 0 else { return }
        let scale = min(1, min(available.width / (CGFloat(state.cols) * m.cellWidth), available.height / (CGFloat(state.rows) * m.cellHeight)))
        context.saveGState()
        context.clip(to: available)
        context.translateBy(x: available.minX, y: available.minY)
        context.scaleBy(x: scale, y: scale)
        // Paint all backgrounds first: a later cell must not erase a fallback glyph's overhang.
        context.saveGState(); context.setShouldAntialias(false)
        for (row, glyphs) in state.lines.enumerated() {
            for glyph in glyphs {
                let box = cellBox(row: row, glyph: glyph)
                context.setFillColor(Self.color(glyph.flags & 8 != 0 ? glyph.fg : glyph.bg)); context.fill(box)
            }
        }
        context.restoreGState()
        for (row, glyphs) in state.lines.enumerated() {
            for glyph in glyphs {
                drawGlyph(glyph, in: cellBox(row: row, glyph: glyph), color: Self.color(glyph.flags & 8 != 0 ? glyph.bg : glyph.fg), context: context)
            }
        }
        if state.cursor.visible {
            let covered = state.lines[state.cursor.row].first { $0.col <= state.cursor.col && state.cursor.col < $0.col + $0.width }
            let box = CGRect(x: CGFloat(covered?.col ?? state.cursor.col) * m.cellWidth, y: CGFloat(state.cursor.row) * m.cellHeight,
                             width: CGFloat(covered?.width ?? 1) * m.cellWidth, height: m.cellHeight)
            switch style {
            case .block:
                context.saveGState(); context.setShouldAntialias(false)
                context.setFillColor(Self.color(state.foreground)); context.fill(box)
                context.restoreGState()
                if let covered { drawGlyph(covered, in: box, color: Self.color(state.background), context: context) }
            case .outline:
                context.setStrokeColor(Self.color(state.foreground)); context.setLineWidth(0.8)
                context.stroke(box.insetBy(dx: 0.4, dy: 0.4))
            }
        }
        context.restoreGState()
    }
    private func drawGlyph(_ glyph: Glyph, in box: CGRect, color: CGColor, context: CGContext) {
        let m = metrics
        context.setFillColor(color); context.setStrokeColor(color)
        if !drawSymbol(glyph.text, in: box, context: context) {
            let cached = textLine(glyph)
            if cached.missing, let scalar = glyph.text.unicodeScalars.first, Self.isPrivateUse(scalar) {
                if !drawIcon(scalar.value, in: box, context: context) { drawPlaceholder(in: box, context: context) }
            } else {
                let advance = CGFloat(CTLineGetTypographicBounds(cached.line, nil, nil, nil))
                let widthScale = min(1, box.width / max(1, advance))
                let offset = max(0, (box.width - advance * widthScale) / 2)
                context.saveGState()
                context.translateBy(x: box.minX + offset, y: box.minY + m.baseline)
                context.scaleBy(x: widthScale, y: -1)
                context.textMatrix = .identity
                context.textPosition = .zero
                if cached.syntheticBold {
                    context.setTextDrawingMode(.fillStroke)
                    context.setLineWidth(max(0.4, CTFontGetSize(m.font) / 26))
                }
                CTLineDraw(cached.line, context)
                context.restoreGState()
            }
        }
        if glyph.flags & 4 != 0 {
            context.fill(CGRect(x: box.minX, y: box.minY + m.baseline + 1.5, width: box.width, height: 0.7))
        }
        if glyph.flags & 16 != 0 {
            context.fill(CGRect(x: box.minX, y: box.minY + m.baseline - CTFontGetXHeight(m.font) / 2, width: box.width, height: 0.7))
        }
    }
    private func cellBox(row: Int, glyph: Glyph) -> CGRect {
        CGRect(x: CGFloat(glyph.col) * metrics.cellWidth, y: CGFloat(row) * metrics.cellHeight,
               width: CGFloat(glyph.width) * metrics.cellWidth, height: metrics.cellHeight)
    }
    /// A style copy of the font. Fonts without a matching face (downloaded ones) get an oblique
    /// matrix for italic and a stroked outline for bold.
    static func styled(_ font: CTFont, fonts: TerminalFonts, bold: Bool, italic: Bool) -> (font: CTFont, syntheticBold: Bool) {
        guard bold || italic else { return (font, false) }
        var traits: CTFontSymbolicTraits = []
        if bold { traits.insert(.boldTrait) }
        if italic { traits.insert(.italicTrait) }
        if !fonts.synthesizeStyles, let copy = CTFontCreateCopyWithSymbolicTraits(fonts.regular, CTFontGetSize(font), nil, traits, traits) {
            return (fonts.cascaded(copy), false)
        }
        var result = font
        if italic {
            var skew = CGAffineTransform(a: 1, b: 0, c: 0.2, d: 1, tx: 0, ty: 0)
            result = CTFontCreateCopyWithAttributes(font, CTFontGetSize(font), &skew, nil)
        }
        return (result, bold)
    }
    private func textLine(_ glyph: Glyph) -> CachedLine {
        let key = LineKey(text: glyph.text, flags: glyph.flags & 3, width: glyph.width)
        if let cached = lines[key] { return cached }
        var (font, syntheticBold) = Self.styled(metrics.font, fonts: metrics.fonts, bold: glyph.flags & 1 != 0, italic: glyph.flags & 2 != 0)
        // CJK fallback fonts use an em-wide glyph. Match that em to the two-column grid,
        // so Chinese text does not look letter-spaced while Latin retains its native advance.
        if glyph.width == 2, glyph.text.unicodeScalars.contains(where: Self.isCJK) {
            font = CTFontCreateCopyWithAttributes(font, 2 * metrics.cellWidth, nil, nil)
        }
        let attributes: [NSAttributedString.Key: Any] = [
            NSAttributedString.Key(kCTFontAttributeName as String): font,
            NSAttributedString.Key(kCTForegroundColorFromContextAttributeName as String): true,
            NSAttributedString.Key(kCTLigatureAttributeName as String): 0,
        ]
        let line = CTLineCreateWithAttributedString(NSAttributedString(string: glyph.text, attributes: attributes))
        let missing = (CTLineGetGlyphRuns(line) as? [CTRun] ?? []).contains { run in
            let attributes = CTRunGetAttributes(run) as NSDictionary
            guard let runFont = attributes[kCTFontAttributeName as String] else { return false }
            return (CTFontCopyPostScriptName(runFont as! CTFont) as String).contains("LastResort")
        }
        let cached = CachedLine(line: line, syntheticBold: syntheticBold, missing: missing)
        if lines.count >= 2048 { lines.removeAll(keepingCapacity: true) }
        lines[key] = cached
        return cached
    }
    func inkBounds(of glyph: Glyph) -> CGRect {
        CTLineGetBoundsWithOptions(textLine(glyph).line, [.useGlyphPathBounds])
    }
    /// True when the state has a private-use character (Nerd Font icon) that no available font draws
    /// and that has no built-in drawing. Used to offer the Mac's symbols font once.
    public func hasUnrenderableSymbols(in state: TerminalState) -> Bool {
        for line in state.lines {
            for glyph in line {
                guard let scalar = glyph.text.unicodeScalars.first, Self.isPrivateUse(scalar),
                      !Powerline.contains(scalar.value), !Self.builtInIcons.contains(scalar.value) else { continue }
                if textLine(glyph).missing { return true }
            }
        }
        return false
    }
    static func isPrivateUse(_ scalar: Unicode.Scalar) -> Bool {
        let n = scalar.value
        return (0xe000...0xf8ff).contains(n) || (0xf0000...0xffffd).contains(n) || (0x100000...0x10fffd).contains(n)
    }
    private static func isCJK(_ scalar: Unicode.Scalar) -> Bool {
        let n = scalar.value
        return (0x2e80...0x9fff).contains(n) || (0xac00...0xd7af).contains(n) || (0xf900...0xfaff).contains(n) || (0x20000...0x323af).contains(n) || (0xff01...0xff60).contains(n) || (0xffe0...0xffe6).contains(n)
    }
    /// A dim outline instead of the system's question-mark box for an icon no font has.
    private func drawPlaceholder(in box: CGRect, context: CGContext) {
        let side = min(box.width, box.height) * 0.55
        let rect = CGRect(x: box.midX - side / 2, y: box.midY - side / 2, width: side, height: side)
        context.saveGState()
        context.setAlpha(0.35); context.setLineWidth(0.8)
        context.addPath(CGPath(roundedRect: rect, cornerWidth: 1.5, cornerHeight: 1.5, transform: nil)); context.strokePath()
        context.restoreGState()
    }

    private static let connections: [UInt32: (Bool, Bool, Bool, Bool)] = [
            0x2500: (true,true,false,false), 0x2501: (true,true,false,false),
            0x2502: (false,false,true,true), 0x2503: (false,false,true,true),
            0x250c: (false,true,false,true), 0x2510: (true,false,false,true),
            0x2514: (false,true,true,false), 0x2518: (true,false,true,false),
            0x251c: (false,true,true,true), 0x2524: (true,false,true,true),
            0x252c: (true,true,false,true), 0x2534: (true,true,true,false),
            0x253c: (true,true,true,true),
        ]

    /// Small geometric terminal symbols are drawn on grid boundaries, without font seams.
    private func drawSymbol(_ text: String, in box: CGRect, context: CGContext) -> Bool {
        guard text.unicodeScalars.count == 1, let n = text.unicodeScalars.first?.value, n >= 0x2500 else { return false }
        context.saveGState(); defer { context.restoreGState() }
        if (0x2580...0x2590).contains(n) {
            var rect = box
            switch n {
            case 0x2580: rect.size.height /= 2
            case 0x2581...0x2588:
                rect.size.height *= CGFloat(n - 0x2580) / 8; rect.origin.y = box.maxY - rect.height
            case 0x2589...0x258f: rect.size.width *= CGFloat(0x2590 - n) / 8
            case 0x2590: rect.origin.x += box.width / 2; rect.size.width /= 2
            default: break
            }
            context.saveGState(); context.setShouldAntialias(false); context.fill(rect); context.restoreGState(); return true
        }
        if Powerline.contains(n) {
            Powerline.draw(n, in: box, cell: CGSize(width: metrics.cellWidth, height: metrics.cellHeight), lineWidth: Self.lightLine, context: context)
            return true
        }
        if let (left, right, up, down) = Self.connections[n] {
            context.setShouldAntialias(false)
            context.setLineWidth(n == 0x2501 || n == 0x2503 ? 1.4 : Self.lightLine)
            context.setLineCap(.square)
            let middle = CGPoint(x: box.midX, y: box.midY)
            for end in [(left, CGPoint(x: box.minX, y: box.midY)),
                        (right, CGPoint(x: box.maxX, y: box.midY)),
                        (up, CGPoint(x: box.midX, y: box.minY)),
                        (down, CGPoint(x: box.midX, y: box.maxY))] where end.0 {
                context.move(to: middle); context.addLine(to: end.1)
            }
            context.strokePath(); return true
        }
        return false
    }
    static let lightLine: CGFloat = 0.75
    static let builtInIcons: Set<UInt32> = [0xe0a0, 0xf126, 0xf418, 0xf015, 0xf46d, 0xf02dc, 0xf07b, 0xf07c, 0xf115, 0xf114, 0xe5ff,
                                            0xf007, 0xf2bd, 0xf415, 0xf017, 0xf43a, 0xf0170]
    /// Line drawings of a few common prompt icons, used only when no font has the icon.
    private func drawIcon(_ n: UInt32, in box: CGRect, context: CGContext) -> Bool {
        context.saveGState(); defer { context.restoreGState() }
        let r = box.insetBy(dx: box.width * 0.13, dy: box.height * 0.25)
        context.setLineWidth(0.9)
        switch n {
        case 0xe0a0, 0xf126, 0xf418: // branch
            let left = r.minX + r.width * 0.2, right = r.maxX - r.width * 0.15
            context.move(to: CGPoint(x: left, y: r.minY + 2)); context.addLine(to: CGPoint(x: left, y: r.maxY - 2))
            context.move(to: CGPoint(x: left, y: r.midY)); context.addLine(to: CGPoint(x: right, y: r.midY - 1)); context.addLine(to: CGPoint(x: right, y: r.minY + 2)); context.strokePath()
            for p in [CGPoint(x: left, y: r.minY), CGPoint(x: left, y: r.maxY - 2), CGPoint(x: right, y: r.minY)] { context.strokeEllipse(in: CGRect(origin: p, size: CGSize(width: 2, height: 2)).offsetBy(dx: -1, dy: 0)) }
        case 0xf015, 0xf46d, 0xf02dc: // home
            context.move(to: CGPoint(x: r.minX, y: r.midY)); context.addLine(to: CGPoint(x: r.midX, y: r.minY)); context.addLine(to: CGPoint(x: r.maxX, y: r.midY)); context.strokePath()
            context.stroke(CGRect(x: r.minX + 1, y: r.midY, width: max(1, r.width - 2), height: r.height / 2))
        case 0xf07b, 0xf07c, 0xf115, 0xf114, 0xe5ff: // folder
            let p = CGMutablePath(); p.move(to: CGPoint(x: r.minX, y: r.maxY)); p.addLine(to: CGPoint(x: r.minX, y: r.minY)); p.addLine(to: CGPoint(x: r.midX, y: r.minY)); p.addLine(to: CGPoint(x: r.midX + 1, y: r.minY + 2)); p.addLine(to: CGPoint(x: r.maxX, y: r.minY + 2)); p.addLine(to: CGPoint(x: r.maxX, y: r.maxY)); p.closeSubpath(); context.addPath(p); context.strokePath()
        case 0xf007, 0xf2bd, 0xf415: // user
            let d = min(r.width * 0.6, r.height * 0.45)
            context.strokeEllipse(in: CGRect(x: r.midX - d / 2, y: r.minY, width: d, height: d))
            context.addArc(center: CGPoint(x: r.midX, y: r.maxY), radius: r.width / 2, startAngle: .pi, endAngle: 0, clockwise: false); context.strokePath()
        case 0xf017, 0xf43a, 0xf0170: // clock
            let d = min(r.width, r.height), circle = CGRect(x: r.midX - d / 2, y: r.midY - d / 2, width: d, height: d)
            context.strokeEllipse(in: circle); context.move(to: CGPoint(x: r.midX, y: circle.minY + 1)); context.addLine(to: CGPoint(x: r.midX, y: r.midY)); context.addLine(to: CGPoint(x: circle.maxX - 1, y: r.midY)); context.strokePath()
        default: return false
        }
        return true
    }
}
