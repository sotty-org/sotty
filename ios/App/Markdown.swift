import SwiftUI

/// The Markdown agents write: headings, paragraphs, lists (with task boxes), code blocks, tables,
/// quotes and rules; inline styles and links inside each. Anything else stays as text.
struct MarkdownView: View {
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(Markdown.blocks(text).enumerated()), id: \.offset) { _, block in
                BlockView(block: block)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .textSelection(.enabled)
    }
}

enum Markdown {
    enum Block {
        case heading(level: Int, text: String)
        case paragraph(String)
        case list([Item])
        case code(String)
        case table(header: [String], rows: [[String]])
        case quote(String)
        case rule
    }

    struct Item {
        enum Marker { case bullet, number(String), task(done: Bool) }
        let marker: Marker
        let level: Int
        var text: String
    }

    static func blocks(_ text: String) -> [Block] {
        let lines = text.replacingOccurrences(of: "\r\n", with: "\n").components(separatedBy: "\n")
        var blocks: [Block] = []
        var paragraph: [String] = []
        var i = 0
        func flush() {
            if !paragraph.isEmpty { blocks.append(.paragraph(paragraph.joined(separator: "\n"))) }
            paragraph = []
        }
        while i < lines.count {
            let line = lines[i]
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if let fence = ["```", "~~~"].first(where: trimmed.hasPrefix) {
                flush()
                var code: [String] = []
                i += 1
                while i < lines.count, !lines[i].trimmingCharacters(in: .whitespaces).hasPrefix(fence) {
                    code.append(lines[i])
                    i += 1
                }
                blocks.append(.code(code.joined(separator: "\n")))
            } else if trimmed.isEmpty {
                flush()
            } else if let match = trimmed.wholeMatch(of: /(#{1,6})\s+(.+?)\s*#*/) {
                flush()
                blocks.append(.heading(level: match.1.count, text: String(match.2)))
            } else if trimmed.wholeMatch(of: /([-*_])(\s*\1){2,}/) != nil {
                flush()
                blocks.append(.rule)
            } else if trimmed.hasPrefix("|"), i + 1 < lines.count, isDivider(lines[i + 1]) {
                flush()
                let header = cells(trimmed)
                var rows: [[String]] = []
                i += 2
                while i < lines.count, lines[i].trimmingCharacters(in: .whitespaces).hasPrefix("|") {
                    let row = cells(lines[i].trimmingCharacters(in: .whitespaces))
                    rows.append((0..<header.count).map { $0 < row.count ? row[$0] : "" })
                    i += 1
                }
                blocks.append(.table(header: header, rows: rows))
                continue
            } else if let item = item(line) {
                flush()
                var items = [item]
                i += 1
                while i < lines.count {
                    if let next = self.item(lines[i]) {
                        items.append(next)
                    } else if lines[i].hasPrefix("  "), !lines[i].trimmingCharacters(in: .whitespaces).isEmpty {
                        // A wrapped line of the item above.
                        items[items.count - 1].text += " " + lines[i].trimmingCharacters(in: .whitespaces)
                    } else {
                        break
                    }
                    i += 1
                }
                blocks.append(.list(items))
                continue
            } else if trimmed.hasPrefix(">") {
                flush()
                var quote: [String] = []
                while i < lines.count, let rest = lines[i].trimmingCharacters(in: .whitespaces).wholeMatch(of: />\s?(.*)/) {
                    quote.append(String(rest.1))
                    i += 1
                }
                blocks.append(.quote(quote.joined(separator: "\n")))
                continue
            } else {
                paragraph.append(trimmed)
            }
            i += 1
        }
        flush()
        return blocks
    }

    private static func item(_ line: String) -> Item? {
        guard let match = line.wholeMatch(of: /(\s*)([-*+]|\d{1,3}[.)])\s+(.*)/) else { return nil }
        let level = match.1.count / 2
        let text = String(match.3)
        if match.2.first?.isNumber == true {
            return Item(marker: .number(String(match.2)), level: level, text: text)
        }
        if let task = text.wholeMatch(of: /\[([ xX])\]\s+(.*)/) {
            return Item(marker: .task(done: task.1 != " "), level: level, text: String(task.2))
        }
        return Item(marker: .bullet, level: level, text: text)
    }

    private static func isDivider(_ line: String) -> Bool {
        let trimmed = line.trimmingCharacters(in: .whitespaces)
        return trimmed.contains("-") && trimmed.wholeMatch(of: /\|?(\s*:?-+:?\s*\|)*\s*:?-+:?\s*\|?/) != nil
    }

    /// `| a | b \| c |` → ["a", "b | c"].
    private static func cells(_ row: String) -> [String] {
        var row = Substring(row)
        if row.hasPrefix("|") { row = row.dropFirst() }
        if row.hasSuffix("|"), !row.hasSuffix("\\|") { row = row.dropLast() }
        return row.replacingOccurrences(of: "\\|", with: "\u{0}")
            .components(separatedBy: "|")
            .map { $0.replacingOccurrences(of: "\u{0}", with: "|").trimmingCharacters(in: .whitespaces) }
    }

    /// Bold, italics, code spans (on a light fill) and links; line breaks kept as written.
    static func inline(_ text: String) -> AttributedString {
        var string = (try? AttributedString(markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)))
            ?? AttributedString(text)
        let code = string.runs.filter { $0.inlinePresentationIntent?.contains(.code) == true }.map(\.range)
        for range in code { string[range].backgroundColor = Color(.tertiarySystemFill) }
        return string
    }
}

private struct BlockView: View {
    let block: Markdown.Block

    var body: some View {
        switch block {
        case let .heading(level, text):
            Text(Markdown.inline(text))
                .font(level == 1 ? .title2.bold() : level == 2 ? .title3.bold() : .headline)
                .padding(.top, 6)
        case let .paragraph(text):
            Text(Markdown.inline(text))
        case let .list(items):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        marker(item)
                        Text(Markdown.inline(item.text))
                    }
                    .padding(.leading, CGFloat(item.level) * 18)
                }
            }
        case let .code(code):
            ScrollView(.horizontal, showsIndicators: false) {
                Text(code)
                    .font(.system(.footnote, design: .monospaced))
                    .fixedSize()
                    .padding(12)
            }
            .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
        case let .table(header, rows):
            TableView(header: header, rows: rows)
        case let .quote(text):
            Text(Markdown.inline(text))
                .foregroundStyle(.secondary)
                .padding(.leading, 12)
                .overlay(alignment: .leading) {
                    Capsule().fill(Color(.separator)).frame(width: 3)
                }
        case .rule:
            Divider().padding(.vertical, 4)
        }
    }

    @ViewBuilder private func marker(_ item: Markdown.Item) -> some View {
        switch item.marker {
        case .bullet:
            Text(item.level == 0 ? "•" : "◦").foregroundStyle(.secondary)
        case let .number(number):
            Text(number).monospacedDigit().foregroundStyle(.secondary)
        case let .task(done):
            Image(systemName: done ? "checkmark.square.fill" : "square")
                .foregroundStyle(done ? Color.accentColor : .secondary)
                .accessibilityLabel(done ? "Done" : "Not done")
        }
    }
}

/// A table that fits the screen when its columns can share the width, and scrolls sideways when
/// they can't.
private struct TableView: View {
    let header: [String]
    let rows: [[String]]
    @State private var width: CGFloat = 0

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            TableLayout(columns: header.count, available: width) {
                ForEach(Array(header.enumerated()), id: \.offset) { _, cell in
                    self.cell(cell, row: -1).fontWeight(.semibold).background(Color(.tertiarySystemFill))
                }
                ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                    ForEach(Array(row.enumerated()), id: \.offset) { _, cell in
                        self.cell(cell, row: index)
                    }
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color(.separator), lineWidth: 0.5))
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
    }

    private func cell(_ text: String, row: Int) -> some View {
        Text(Markdown.inline(text))
            .font(.subheadline)
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .overlay(alignment: .bottom) {
                if row < rows.count - 1 { Rectangle().fill(Color(.separator)).frame(height: 0.5) }
            }
    }
}

/// Lays cells out row by row. Columns get the width their longest cell wants; when the total is
/// wider than `available`, narrow columns keep theirs and the rest share what is left. When that
/// share would be under `minColumn`, the table scrolls instead, and those columns get up to
/// `scrollColumn` so their text doesn't stack into tall rows.
private struct TableLayout: Layout {
    let columns: Int
    let available: CGFloat
    var minColumn: CGFloat = 110
    var scrollColumn: CGFloat = 220

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let widths = widths(subviews)
        return CGSize(width: widths.reduce(0, +), height: heights(subviews, widths).reduce(0, +))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let widths = widths(subviews)
        let heights = heights(subviews, widths)
        var y = bounds.minY
        for (row, height) in heights.enumerated() {
            var x = bounds.minX
            for column in 0..<columns {
                let index = row * columns + column
                guard index < subviews.count else { break }
                subviews[index].place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(width: widths[column], height: height))
                x += widths[column]
            }
            y += height
        }
    }

    private func widths(_ subviews: Subviews) -> [CGFloat] {
        var ideal = Array(repeating: CGFloat(0), count: columns)
        for (index, cell) in subviews.enumerated() {
            ideal[index % columns] = max(ideal[index % columns], cell.sizeThatFits(.unspecified).width.rounded(.up))
        }
        guard available > 0, ideal.reduce(0, +) > available else { return ideal }
        var widths = ideal
        var left = available
        var open = Array(0..<columns)
        while !open.isEmpty {
            let share = left / CGFloat(open.count)
            let fitting = open.filter { ideal[$0] <= share }
            guard !fitting.isEmpty else {
                for column in open { widths[column] = share >= minColumn ? share : min(ideal[column], scrollColumn) }
                break
            }
            for column in fitting { left -= ideal[column] }
            open.removeAll { fitting.contains($0) }
        }
        return widths
    }

    private func heights(_ subviews: Subviews, _ widths: [CGFloat]) -> [CGFloat] {
        stride(from: 0, to: subviews.count, by: columns).map { start in
            (start..<min(start + columns, subviews.count)).map {
                subviews[$0].sizeThatFits(ProposedViewSize(width: widths[$0 - start], height: nil)).height
            }.max() ?? 0
        }
    }
}
