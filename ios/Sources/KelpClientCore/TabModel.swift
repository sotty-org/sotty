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
    /// The Mac window the section's tabs are in; nil when the host sends no tab structure.
    public var window: UInt64? = nil
    /// The Mac sidebar group key; a folder group's key matches `HostFolder.key`.
    public var groupKey: String? = nil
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
        let ordered = orderedTabs(catalog)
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
            return TabSection(id: key, title: title, tabs: infos.map { summary($0, panes: byTab[$0.tab] ?? []) },
                              window: first.window, groupKey: first.group?.key)
        }
        let known = Set(tabs.map(\.tab))
        let orphans = fallbackTabs(catalog.terminals.filter { !known.contains($0.tab) })
        if !orphans.isEmpty { sections.append(TabSection(id: "other", title: "Other Tabs", tabs: orphans)) }
        return sections
    }

    /// Tabs that have terminals, front window first, in tab strip order.
    static func orderedTabs(_ catalog: HostCatalog) -> [TabInfo] {
        let present = Set(catalog.terminals.map(\.tab))
        return (catalog.tabs ?? []).filter { present.contains($0.tab) }
            .sorted { ($0.windowIndex, $0.index, $0.tab) < ($1.windowIndex, $1.index, $1.tab) }
    }

    /// Mac windows in the order the tab list numbers them ("Window 1" is the first).
    public static func windows(for catalog: HostCatalog) -> [UInt64] { orderedUnique(orderedTabs(catalog).map(\.window)) }

    /// The folder a new tab opens in by default: the folder group of the tab the phone last
    /// showed, else of the Mac's current tab in its front window, else the first folder.
    public static func defaultFolder(in catalog: HostCatalog, lastTab: UInt64?) -> HostFolder? {
        guard let folders = catalog.folders, !folders.isEmpty else { return nil }
        let tabs = catalog.tabs ?? []
        let front = orderedTabs(catalog).first { $0.active }
        for tab in [tabs.first { $0.tab == lastTab }, front] {
            if let key = tab?.group?.key, let folder = folders.first(where: { $0.key == key }) { return folder }
        }
        return folders.first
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

    /// Shortens the Mac's home directory to `~`: only the home directory itself or paths below it,
    /// never a sibling such as `/Users/Shared`. Without a known home the path is shown as is.
    public static func displayPath(_ path: String?, home: String?) -> String? {
        guard let path, !path.isEmpty else { return nil }
        guard let home, !home.isEmpty else { return path }
        if path == home { return "~" }
        if path.hasPrefix(home + "/") { return "~" + path.dropFirst(home.count) }
        return path
    }

    /// The protocol does not send the Mac's home directory. It is inferred from the working
    /// directories: the `/Users/<name>` (or `/home/<name>`) that they share, if exactly one appears.
    /// `/Users/Shared` is never a home, in any case: the default APFS volume ignores case.
    public static func inferredHome(_ terminals: [TerminalInfo]) -> String? {
        var homes = Set<String>()
        for cwd in terminals.compactMap(\.cwd) {
            for prefix in ["/Users/", "/home/"] where cwd.hasPrefix(prefix) {
                let name = cwd.dropFirst(prefix.count).prefix { $0 != "/" }
                if !name.isEmpty, !(prefix == "/Users/" && name.lowercased() == "shared") { homes.insert(prefix + name) }
            }
        }
        return homes.count == 1 ? homes.first : nil
    }

    /// What a tab screen shows, from the connection state and whether the tab still exists.
    public enum Screen: Equatable {
        case disconnected, connecting
        /// Connected, waiting for the first catalog; the tab cannot be judged closed yet.
        case loading
        /// The phone just opened this tab and the catalog does not list it yet.
        case opening
        case closed
        case noLivePanes
        case open
    }
    public static func screen(phase: ConnectionPhase, catalogLoaded: Bool, tab: TabSummary?, opening: Bool = false) -> Screen {
        switch phase {
        case .disconnected: return .disconnected
        case .connecting: return .connecting
        case .connected:
            guard catalogLoaded else { return .loading }
            guard let tab else { return opening ? .opening : .closed }
            return tab.livePanes.isEmpty ? .noLivePanes : .open
        }
    }

    private static func orderedUnique<T: Hashable>(_ values: [T]) -> [T] {
        var seen = Set<T>()
        return values.filter { seen.insert($0).inserted }
    }
}

/// The phone's own pane choice per tab. Entering a tab pins the pane shown at that moment, so a
/// later focus change on the Mac does not switch the pane the phone is typing into.
public struct PaneFocusMemory: Equatable {
    public private(set) var choice: [UInt64: UInt64] = [:]
    public init() {}
    public func focusedPane(in tab: TabSummary) -> UInt64? {
        TabLayout.focusedPane(in: tab, preferred: choice[tab.tab])
    }
    public mutating func pin(_ tab: TabSummary) {
        if let pane = focusedPane(in: tab) { choice[tab.tab] = pane }
    }
    /// Focuses a pane of a tab the catalog may not list yet, such as one the phone just opened.
    public mutating func prefer(_ pane: UInt64, inTab tab: UInt64) { choice[tab] = pane }
    public mutating func choose(_ pane: UInt64, in tab: TabSummary) -> Bool {
        guard let summary = tab.pane(pane), !summary.exited else { return false }
        choice[tab.tab] = pane
        return true
    }
}

/// The tab screen and the pane choices, with the Mac they belong to. Tab and pane numbers only
/// mean something on the Mac that issued them, so they outlive a disconnect but not a change of Mac.
public struct HostScreens: Equatable {
    /// The Mac the screens belong to; still set after a disconnect.
    public private(set) var host: String?
    public var path: [UInt64] = []
    public var panes = PaneFocusMemory()
    public init() {}

    /// Connecting from the list of Macs starts at the tab list; pane choices stay for the same Mac.
    public mutating func connect(to host: String) {
        own(host)
        path = []
    }

    /// Reconnecting keeps the open tab, unless the screens belong to another Mac.
    public mutating func reconnect(to host: String) { own(host) }

    private mutating func own(_ host: String) {
        if host != self.host { path = []; panes = PaneFocusMemory() }
        self.host = host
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
