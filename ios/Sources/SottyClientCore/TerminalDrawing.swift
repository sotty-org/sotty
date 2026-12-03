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
    private var sprites: [SpriteKey: Sprite.Shape] = [:]
    private struct SpriteKey: Hashable { let cp: UInt32; let width: Int; let height: Int; let thickness: Int }
    /// Bitmap sprites in the color they were drawn in.
    private var tintedSprites: [TintKey: CGImage] = [:]
    private struct TintKey: Hashable { let sprite: SpriteKey; let rgb: UInt32 }
    /// Sprite boxes of this frame in user space, by color and coverage (`rgb << 8 | coverage`). They
    /// are filled together after the text: one fill per color costs far less than one per cell.
    private var pendingBoxes: [UInt64: [CGRect]] = [:]
    /// The user-to-device transform and the light line width in device pixels for the frame being
    /// drawn: the transform does not change between cells.
    private var toDevice = CGAffineTransform.identity, toUser = CGAffineTransform.identity, lineThickness = 1
    /// Text fonts tried for a text-default symbol that landed in the emoji font.
    let textSymbolFonts: [String]
    public convenience init(metrics: TerminalMetrics = TerminalMetrics()) { self.init(metrics: metrics, textSymbolFonts: Self.textSymbolFonts) }
    init(metrics: TerminalMetrics, textSymbolFonts: [String]) { self.metrics = metrics; self.textSymbolFonts = textSymbolFonts }
    private static let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)!
    /// Colors by RGB: a screen has few, and making a CGColor for every cell is a large share of a frame.
    private var colors: [UInt32: CGColor] = [:]
    private func cachedColor(_ rgb: UInt32) -> CGColor {
        if let color = colors[rgb] { return color }
        if colors.count >= 256 { colors.removeAll(keepingCapacity: true) }
        let color = Self.color(rgb); colors[rgb] = color
        return color
    }
    public static func color(_ rgb: UInt32, alpha: CGFloat = 1) -> CGColor {
        CGColor(colorSpace: colorSpace,
                components: [CGFloat((rgb >> 16) & 255) / 255, CGFloat((rgb >> 8) & 255) / 255,
                             CGFloat(rgb & 255) / 255, alpha])!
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
        toDevice = context.userSpaceToDeviceSpaceTransform; toUser = toDevice.inverted()
        lineThickness = Sprite.lineThickness(underline: CTFontGetUnderlineThickness(m.font), deviceScale: abs(toDevice.d))
        // Paint all backgrounds first: a later cell must not erase a fallback glyph's overhang.
        context.saveGState(); context.setShouldAntialias(false)
        for (row, glyphs) in state.lines.enumerated() {
            for glyph in glyphs {
                let box = cellBox(row: row, glyph: glyph)
                context.setFillColor(cachedColor(glyph.flags & 8 != 0 ? glyph.fg : glyph.bg)); context.fill(box)
            }
        }
        context.restoreGState()
        for (row, glyphs) in state.lines.enumerated() {
            for glyph in glyphs {
                drawGlyph(glyph, in: cellBox(row: row, glyph: glyph), rgb: glyph.flags & 8 != 0 ? glyph.bg : glyph.fg, context: context)
            }
        }
        fillPendingBoxes(context)
        if state.cursor.visible {
            let covered = state.lines[state.cursor.row].first { $0.col <= state.cursor.col && state.cursor.col < $0.col + $0.width }
            let box = CGRect(x: CGFloat(covered?.col ?? state.cursor.col) * m.cellWidth, y: CGFloat(state.cursor.row) * m.cellHeight,
                             width: CGFloat(covered?.width ?? 1) * m.cellWidth, height: m.cellHeight)
            switch style {
            case .block:
                context.saveGState(); context.setShouldAntialias(false)
                context.setFillColor(Self.color(state.foreground)); context.fill(box)
                context.restoreGState()
                if let covered {
                    drawGlyph(covered, in: box, rgb: state.background, context: context)
                    fillPendingBoxes(context)
                }
            case .outline:
                context.setStrokeColor(Self.color(state.foreground)); context.setLineWidth(0.8)
                context.stroke(box.insetBy(dx: 0.4, dy: 0.4))
            }
        }
        context.restoreGState()
    }
    private func drawGlyph(_ glyph: Glyph, in box: CGRect, rgb: UInt32, context: CGContext) {
        let m = metrics
        let scalars = glyph.text.unicodeScalars
        let single = scalars.count == 1 ? scalars.first?.value : nil
        if let n = single, Sprite.covers(n) {
            drawSprite(n, in: box, rgb: rgb, context: context)
            if glyph.flags & 20 != 0 { context.setFillColor(cachedColor(rgb)) }
        } else {
            let color = cachedColor(rgb)
            context.setFillColor(color); context.setStrokeColor(color)
            if !(single.map { drawSymbol($0, in: box, context: context) } ?? false) { drawText(glyph, in: box, context: context) }
        }
        if glyph.flags & 4 != 0 {
            context.fill(CGRect(x: box.minX, y: box.minY + m.baseline + 1.5, width: box.width, height: 0.7))
        }
        if glyph.flags & 16 != 0 {
            context.fill(CGRect(x: box.minX, y: box.minY + m.baseline - CTFontGetXHeight(m.font) / 2, width: box.width, height: 0.7))
        }
    }
    private func drawText(_ glyph: Glyph, in box: CGRect, context: CGContext) {
        let m = metrics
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
        if runFonts.contains(where: Self.isColor), let text = Self.textFont(for: glyph.text, size: CTFontGetSize(font), fonts: textSymbolFonts) {
            // A text-default symbol landed in the emoji font, as on the phone, whose system fallback
            // list has no text font for some of them: draw it from a text font in the foreground color.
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
    static func textFont(for text: String, size: CGFloat, fonts: [String] = textSymbolFonts) -> CTFont? {
        let scalars = text.unicodeScalars.filter { $0.value != 0xfe0e }
        guard scalars.count == 1, let scalar = scalars.first, scalar.properties.isEmoji, !scalar.properties.isEmojiPresentation else { return nil }
        var characters = Array(String(scalar).utf16), glyphs = [CGGlyph](repeating: 0, count: characters.count)
        for name in fonts {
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
    private func drawSymbol(_ n: UInt32, in box: CGRect, context: CGContext) -> Bool {
        guard n >= 0x23f8 else { return false }
        if Powerline.contains(n) {
            Powerline.draw(n, in: box, cell: CGSize(width: metrics.cellWidth, height: metrics.cellHeight), lineWidth: Self.lightLine, context: context)
            return true
        }
        if (0x23f8...0x23fa).contains(n) {
            drawMediaSymbol(n, in: box, context: context); return true
        }
        return false
    }
    /// ⏸ ⏹ ⏺ without VS16 are text symbols. On the phone the only font in the system fallback list
    /// with them is the emoji font (STIX Two Math has them but is not in that list). Draw them in the
    /// foreground color with the proportions of the text glyph the Mac uses: the record disc is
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
    /// Box drawing, block elements and braille: boxes are queued for `fillPendingBoxes`, bitmaps
    /// are drawn now in the glyph's color.
    private func drawSprite(_ n: UInt32, in box: CGRect, rgb: UInt32, context: CGContext) {
        guard let pixels = Sprite.pixelBox(box, toDevice: toDevice, toUser: toUser) else { return }
        let thickness = lineThickness
        let key = SpriteKey(cp: n, width: pixels.width, height: pixels.height, thickness: thickness)
        let shape: Sprite.Shape
        if let cached = sprites[key] { shape = cached } else {
            guard let drawn = Sprite.shape(n, width: pixels.width, height: pixels.height, thickness: thickness) else { return }
            if sprites.count >= 1024 { sprites.removeAll(keepingCapacity: true) }
            sprites[key] = drawn; shape = drawn
        }
        // Sprite row 0 is the top of the cell, which is the box's minY in these top-left contexts.
        let rect = pixels.rect
        let sx = rect.width / CGFloat(pixels.width), sy = rect.height / CGFloat(pixels.height)
        func user(_ b: Sprite.Box) -> CGRect {
            CGRect(x: rect.minX + CGFloat(b.x0) * sx, y: rect.minY + CGFloat(b.y0) * sy, width: CGFloat(b.x1 - b.x0) * sx, height: CGFloat(b.y1 - b.y0) * sy)
        }
        let boxes: [Sprite.Box], coverage: UInt8
        switch shape {
        case let .boxes(b, c): (boxes, coverage) = (b, c)
        case let .bitmap(partial, at, full):
            (boxes, coverage) = (full, 255)
            let tintKey = TintKey(sprite: key, rgb: rgb)
            var image = tintedSprites[tintKey]
            if image == nil, let tinted = Sprite.tinted(partial, rgb: rgb) {
                if tintedSprites.count >= 1024 { tintedSprites.removeAll(keepingCapacity: true) }
                tintedSprites[tintKey] = tinted; image = tinted
            }
            if let image { context.draw(image, in: user(at)) }
        }
        let batch = UInt64(rgb) << 8 | UInt64(coverage)
        for b in boxes { Self.append(user(b), to: &pendingBoxes[batch, default: []]) }
    }
    /// Adds a box to a list, joining it onto the previous one when it continues it to the right on the
    /// same rows, so a run of ─ or █ becomes one rectangle.
    private static func append(_ box: CGRect, to list: inout [CGRect]) {
        if let last = list.last, abs(last.maxX - box.minX) < 1e-6, abs(last.minY - box.minY) < 1e-6, abs(last.maxY - box.maxY) < 1e-6 {
            list[list.count - 1].size.width = box.maxX - last.minX
        } else {
            list.append(box)
        }
    }
    /// Fills the queued sprite boxes. Their edges are on device pixels, so they are filled without
    /// antialiasing; a coverage below 255 (the shades) is the fill's alpha. Cells do not overlap, so
    /// filling after the text only changes overhanging ink of a later cell's glyph, which now lies
    /// under the sprite instead of over it.
    private func fillPendingBoxes(_ context: CGContext) {
        guard pendingBoxes.values.contains(where: { !$0.isEmpty }) else { return }
        context.saveGState(); context.setShouldAntialias(false)
        for (key, boxes) in pendingBoxes where !boxes.isEmpty {
            context.setFillColor(Self.color(UInt32(key >> 8), alpha: CGFloat(key & 255) / 255))
            context.fill(boxes)
        }
        context.restoreGState()
        if pendingBoxes.count > 256 { pendingBoxes.removeAll(); return }
        // Empty the lists in place, keeping their storage for the next frame.
        var i = pendingBoxes.values.startIndex
        while i != pendingBoxes.values.endIndex {
            pendingBoxes.values[i].removeAll(keepingCapacity: true); pendingBoxes.values.formIndex(after: &i)
        }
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
