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
    /// `colorBounds`: the image bounds of a line with a color (emoji) run, which is scaled uniformly
    /// to fit the cell; nil for text.
    private struct CachedLine { let line: CTLine; let syntheticBold: Bool; let missing: Bool; let colorBounds: CGRect? }
    private var sprites: [SpriteKey: CGImage] = [:]
    private struct SpriteKey: Hashable { let cp: UInt32; let width: Int; let height: Int; let thickness: Int }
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
                context.saveGState()
                if let image = cached.colorBounds {
                    // Color glyphs fill the cell's width and one row, keeping their aspect ratio, centered.
                    let k = min(box.width / image.width, box.height / image.height) * Self.colorFill
                    context.translateBy(x: box.midX - k * image.midX, y: box.midY + k * image.midY)
                    context.scaleBy(x: k, y: -k)
                } else {
                    // Text wider than its cells shrinks by the same factor in both directions, on the baseline.
                    let advance = CGFloat(CTLineGetTypographicBounds(cached.line, nil, nil, nil))
                    let k = min(1, box.width / max(1, advance))
                    context.translateBy(x: box.minX + max(0, (box.width - advance * k) / 2), y: box.minY + m.baseline)
                    context.scaleBy(x: k, y: -k)
                }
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
        var line = CTLineCreateWithAttributedString(NSAttributedString(string: glyph.text, attributes: attributes))
        var runFonts = Self.runFonts(line)
        if runFonts.contains(where: Self.isColor), let text = Self.textFont(for: glyph.text, size: CTFontGetSize(font)) {
            // A text-default symbol landed in the emoji font, as on the phone, which has no text font
            // for some of them: draw it from a text font in the foreground color instead.
            var textAttributes = attributes
            textAttributes[NSAttributedString.Key(kCTFontAttributeName as String)] = text
            line = CTLineCreateWithAttributedString(NSAttributedString(string: glyph.text, attributes: textAttributes))
            runFonts = Self.runFonts(line)
        }
        let missing = runFonts.contains { (CTFontCopyPostScriptName($0) as String).contains("LastResort") }
        var colorBounds: CGRect?
        if runFonts.contains(where: Self.isColor) {
            let image = CTLineGetImageBounds(line, nil)
            if !image.isNull, image.width > 0, image.height > 0 { colorBounds = image }
        }
        let cached = CachedLine(line: line, syntheticBold: syntheticBold, missing: missing, colorBounds: colorBounds)
        if lines.count >= 2048 { lines.removeAll(keepingCapacity: true) }
        lines[key] = cached
        return cached
    }
    private static func runFonts(_ line: CTLine) -> [CTFont] {
        (CTLineGetGlyphRuns(line) as? [CTRun] ?? []).compactMap { run in
            (CTRunGetAttributes(run) as NSDictionary)[kCTFontAttributeName as String].map { $0 as! CTFont }
        }
    }
    private static func isColor(_ font: CTFont) -> Bool { CTFontGetSymbolicTraits(font).contains(.traitColorGlyphs) }
    /// Share of the cell a color glyph fills, the same as on the Mac.
    static let colorFill: CGFloat = 0.96
    /// Text fonts that have symbols the emoji font also has, in the order the Mac's fallback tries them.
    static let textSymbolFonts = ["AppleSymbols", "STIXTwoMath-Regular"]
    /// A text font for a single character whose default presentation is text (Emoji_Presentation=No
    /// and no VS16), or nil when the character is meant as an emoji or no text font has it.
    static func textFont(for text: String, size: CGFloat) -> CTFont? {
        let scalars = text.unicodeScalars.filter { $0.value != 0xfe0e }
        guard scalars.count == 1, let scalar = scalars.first, scalar.properties.isEmoji, !scalar.properties.isEmojiPresentation else { return nil }
        var characters = Array(String(scalar).utf16), glyphs = [CGGlyph](repeating: 0, count: characters.count)
        for name in textSymbolFonts {
            let font = CTFontCreateWithName(name as CFString, size, nil)
            // A missing font is replaced by a default one; only use the font that was asked for.
            guard CTFontCopyPostScriptName(font) as String == name, !isColor(font),
                  CTFontGetGlyphsForCharacters(font, &characters, &glyphs, characters.count) else { continue }
            return font
        }
        return nil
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

    /// Small geometric terminal symbols are drawn on grid boundaries, without font seams.
    private func drawSymbol(_ text: String, in box: CGRect, context: CGContext) -> Bool {
        guard text.unicodeScalars.count == 1, let n = text.unicodeScalars.first?.value, n >= 0x23f8 else { return false }
        if Sprite.covers(n) {
            guard let pixels = Sprite.pixelBox(box, context) else { return true }
            let deviceScale = abs(context.userSpaceToDeviceSpaceTransform.d)
            let thickness = Sprite.lineThickness(underline: CTFontGetUnderlineThickness(metrics.font), deviceScale: deviceScale)
            let key = SpriteKey(cp: n, width: pixels.width, height: pixels.height, thickness: thickness)
            var image = sprites[key]
            if image == nil, let drawn = Sprite.render(n, width: pixels.width, height: pixels.height, thickness: thickness) {
                if sprites.count >= 1024 { sprites.removeAll(keepingCapacity: true) }
                sprites[key] = drawn; image = drawn
            }
            if let image { Sprite.draw(image, in: pixels.rect, context: context) }
            return true
        }
        if Powerline.contains(n) {
            Powerline.draw(n, in: box, cell: CGSize(width: metrics.cellWidth, height: metrics.cellHeight), lineWidth: Self.lightLine, context: context)
            return true
        }
        if (0x23f8...0x23fa).contains(n) {
            drawMediaSymbol(n, in: box, context: context); return true
        }
        return false
    }
    /// ⏸ ⏹ ⏺ without VS16 are text symbols; the phone's only font with them is the emoji font. Draw them
    /// in the foreground color with the proportions of the text glyph the Mac uses: the record disc is
    /// 0.55 em across, the pause and stop square 0.486 em, centered 0.3375 em above the baseline.
    private func drawMediaSymbol(_ n: UInt32, in box: CGRect, context: CGContext) {
        let em = CTFontGetSize(metrics.font)
        let center = CGPoint(x: box.midX, y: box.minY + metrics.baseline - 0.3375 * em)
        context.saveGState(); defer { context.restoreGState() }
        context.setShouldAntialias(true)
        if n == 0x23fa {
            let d = min(0.55 * em, box.width * 0.95, box.height * 0.95)
            context.fillEllipse(in: CGRect(x: center.x - d / 2, y: center.y - d / 2, width: d, height: d))
            return
        }
        let side = min(0.486 * em, box.width * 0.95, box.height * 0.95)
        let square = CGRect(x: center.x - side / 2, y: center.y - side / 2, width: side, height: side)
        if n == 0x23f9 { context.fill(square); return }
        let bar = side * 165 / 486
        context.fill(CGRect(x: square.minX, y: square.minY, width: bar, height: side))
        context.fill(CGRect(x: square.maxX - bar, y: square.minY, width: bar, height: side))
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
