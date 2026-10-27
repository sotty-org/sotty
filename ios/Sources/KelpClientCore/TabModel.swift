import Foundation

/// A pane as the phone shows it: the host rectangle is resolved, so views never handle a missing layout.
public struct PaneSummary: Identifiable, Equatable {
    public var id: UInt64 { terminal }
    public let terminal: UInt64
    public let title: String
    public let cwd: String?
    public let rect: PaneRect
    public let status: PaneStatus?
    public let exited: Bool
}

public struct TabSummary: Identifiable, Equatable {
    public var id: UInt64 { tab }
    public let tab: UInt64
    public let title: String
    public let window: UInt64?
    public let active: Bool
    public let hostFocused: UInt64?
    public let status: PaneStatus?
    public let bypass: Bool
    /// Pane tree order, as the host lists them.
    public let panes: [PaneSummary]
    /// False when rectangles were missing or invalid and the panes were laid out side by side locally.
    public let layoutFromHost: Bool
    public var livePanes: [PaneSummary] { panes.filter { !$0.exited } }
    public func pane(_ terminal: UInt64?) -> PaneSummary? { panes.first { $0.terminal == terminal } }
}

public struct TabSection: Identifiable, Equatable {
    public let id: String
    public let title: String?
    public let tabs: [TabSummary]
}

public enum TabLayout {
    /// Groups tabs by Mac window and sidebar group. Without the `tabs` array (older host),
    /// terminals are grouped by their `tab` field in catalog order.
    public static func sections(for catalog: HostCatalog) -> [TabSection] {
        let byTab = Dictionary(grouping: catalog.terminals, by: \.tab)
        guard let tabs = catalog.tabs else {
            let fallback = fallbackTabs(catalog.terminals)
            return fallback.isEmpty ? [] : [TabSection(id: "tabs", title: nil, tabs: fallback)]
        }
        let ordered = tabs.filter { byTab[$0.tab] != nil }.sorted { ($0.windowIndex, $0.index, $0.tab) < ($1.windowIndex, $1.index, $1.tab) }
        let windows = orderedUnique(ordered.map(\.window))
        var keys: [String] = []
        var members: [String: [TabInfo]] = [:]
        for tab in ordered {
            let key = "\(tab.window)/\(tab.group.map { "g:" + $0.key } ?? "-")"
            if members[key] == nil { keys.append(key) }
            members[key, default: []].append(tab)
        }
        var sections = keys.map { key -> TabSection in
            let infos = members[key]!
            let first = infos[0]
            let windowLabel = windows.count > 1 ? "Window \((windows.firstIndex(of: first.window) ?? 0) + 1)" : nil
            let title: String?
            switch (first.group?.title, windowLabel) {
            case let (group?, window?): title = "\(group) · \(window)"
            case let (group?, nil): title = group
            case let (nil, window): title = window
            }
            return TabSection(id: key, title: title, tabs: infos.map { summary($0, panes: byTab[$0.tab] ?? []) })
        }
        let known = Set(tabs.map(\.tab))
        let orphans = fallbackTabs(catalog.terminals.filter { !known.contains($0.tab) })
        if !orphans.isEmpty { sections.append(TabSection(id: "other", title: "Other Tabs", tabs: orphans)) }
        return sections
    }

    static func summary(_ info: TabInfo, panes: [TerminalInfo]) -> TabSummary {
        let (rects, fromHost) = resolvedRects(panes)
        let summaries = zip(panes, rects).map { pane, rect in
            PaneSummary(terminal: pane.terminal, title: pane.title, cwd: pane.cwd, rect: rect, status: pane.status, exited: pane.exited)
        }
        return TabSummary(tab: info.tab, title: info.title, window: info.window, active: info.active, hostFocused: info.focused,
                          status: info.status, bypass: info.bypass, panes: summaries, layoutFromHost: fromHost)
    }

    static func fallbackTabs(_ terminals: [TerminalInfo]) -> [TabSummary] {
        let ids = orderedUnique(terminals.map(\.tab))
        let byTab = Dictionary(grouping: terminals, by: \.tab)
        return ids.map { id in
            let panes = byTab[id]!
            let (rects, fromHost) = resolvedRects(panes)
            let summaries = zip(panes, rects).map { pane, rect in
                PaneSummary(terminal: pane.terminal, title: pane.title, cwd: pane.cwd, rect: rect, status: pane.status, exited: pane.exited)
            }
            let title = (panes.first { !$0.exited } ?? panes[0]).title
            let status = panes.compactMap(\.status).max { $0.urgency < $1.urgency }
            return TabSummary(tab: id, title: title, window: nil, active: false, hostFocused: nil, status: status, bypass: false,
                              panes: summaries, layoutFromHost: fromHost)
        }
    }

    /// Uses the host rectangles only when every pane has one and none overlap; otherwise
    /// lays the panes out as equal columns so a thumbnail never shows a garbled split.
    public static func resolvedRects(_ panes: [TerminalInfo]) -> ([PaneRect], Bool) {
        let rects = panes.compactMap(\.rect)
        if !panes.isEmpty, rects.count == panes.count {
            var valid = true
            for i in rects.indices { for j in rects.indices where j > i && rects[i].overlaps(rects[j]) { valid = false } }
            if valid { return (rects, true) }
        }
        let n = Double(max(1, panes.count))
        return (panes.indices.map { PaneRect(x: Double($0) / n, y: 0, width: 1 / n, height: 1) }, panes.count <= 1)
    }

    /// The pane the phone shows: the phone's own last choice, else the Mac's focused pane, else the first live pane.
    public static func focusedPane(in tab: TabSummary, preferred: UInt64?) -> UInt64? {
        for candidate in [preferred, tab.hostFocused] {
            if let candidate, let pane = tab.pane(candidate), !pane.exited { return candidate }
        }
        return tab.livePanes.first?.terminal
    }

    /// Next or previous live pane in pane tree order, without wrapping.
    public static func adjacentPane(in tab: TabSummary, from terminal: UInt64, step: Int) -> UInt64? {
        let live = tab.livePanes
        guard let index = live.firstIndex(where: { $0.terminal == terminal }) else { return live.first?.terminal }
        let next = index + step
        return live.indices.contains(next) ? live[next].terminal : nil
    }

    /// Shortens a Mac home directory to `~`; the phone does not know the remote user name otherwise.
    public static func displayPath(_ path: String?) -> String? {
        guard let path, !path.isEmpty else { return nil }
        for prefix in ["/Users/", "/home/"] where path.hasPrefix(prefix) {
            let rest = path.dropFirst(prefix.count)
            guard let slash = rest.firstIndex(of: "/") else { return "~" }
            return "~" + rest[slash...]
        }
        return path
    }

    private static func orderedUnique<T: Hashable>(_ values: [T]) -> [T] {
        var seen = Set<T>()
        return values.filter { seen.insert($0).inserted }
    }
}

extension TerminalState {
    /// Plain text rows with the host's column gaps, for VoiceOver.
    public var accessibleText: String {
        lines.map { glyphs in
            var line = "", column = 0
            for glyph in glyphs {
                line += String(repeating: " ", count: max(0, glyph.col - column)) + glyph.text
                column = glyph.col + glyph.width
            }
            return line
        }.joined(separator: "\n")
    }
}
