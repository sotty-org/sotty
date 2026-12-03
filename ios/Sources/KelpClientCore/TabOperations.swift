import Foundation
import Observation

/// Opening or closing a tab on the Mac. Both need control of the instance.
public enum TabOperation: Equatable {
    case open(folder: String, window: UInt64?)
    case close(tab: UInt64)
}

/// Where the one tab operation in progress is. The host allows one at a time per connection.
public enum TabRequestPhase: Equatable {
    case idle
    /// Taking control first, because the phone was view only or the host said control had lapsed.
    case acquiring(TabOperation)
    /// Waiting for the rate limit or for the retry after `busy`.
    case waiting(TabOperation)
    case sending(TabOperation)
    public var operation: TabOperation? {
        switch self {
        case .idle: return nil
        case .acquiring(let op), .waiting(let op), .sending(let op): return op
        }
    }
    public var isBusy: Bool { self != .idle }
}

/// A finished tab operation, for navigation. `serial` grows with every event, so a view can react
/// to the same tab twice.
public struct TabOperationEvent: Equatable {
    public enum Kind: Equatable {
        case opened(tab: UInt64, terminal: UInt64)
        case closed(tab: UInt64)
    }
    public let kind: Kind
    public let serial: UInt64
}

/// The host accepts at most two tab operations in any second per connection; sends are spaced so
/// the phone never provokes `busy` on its own. The host counts from when each request arrives, and
/// network delay can bring two sends closer together on the way, so the phone keeps two per 1.1
/// seconds (about one every 0.55 s) rather than exactly two per second.
public struct TabRequestLimiter: Equatable {
    public static let perSecond = 2
    public static let window: TimeInterval = 1.1
    private var sent: [Date] = []
    public init() {}
    /// Seconds to wait before the next send is allowed.
    public func delay(at now: Date) -> TimeInterval {
        guard sent.count >= Self.perSecond else { return 0 }
        return max(0, sent[sent.count - Self.perSecond].addingTimeInterval(Self.window).timeIntervalSince(now))
    }
    public mutating func record(_ date: Date) {
        sent.append(date)
        if sent.count > Self.perSecond { sent.removeFirst(sent.count - Self.perSecond) }
    }
}

/// Tabs the phone opened that the tab list highlights until the user has seen them there. A mark
/// is shown once the list is on screen with the tab in it, and goes when the list is left after that.
public struct NewTabMarks: Equatable {
    private var waiting: Set<UInt64> = []
    private var shown: Set<UInt64> = []
    public init() {}
    public var marked: Set<UInt64> { waiting.union(shown) }
    public func contains(_ tab: UInt64) -> Bool { waiting.contains(tab) || shown.contains(tab) }
    public mutating func add(_ tab: UInt64) { shown.remove(tab); waiting.insert(tab) }
    public mutating func remove(_ tab: UInt64) { waiting.remove(tab); shown.remove(tab) }
    /// `present` is the tabs the list shows now.
    public mutating func update(listVisible: Bool, present: Set<UInt64>) {
        shown.formIntersection(present)
        if listVisible {
            let seen = waiting.intersection(present)
            waiting.subtract(seen); shown.formUnion(seen)
        } else {
            shown.removeAll()
        }
    }
    /// Drops marks of tabs the host no longer lists; a tab not listed yet is kept.
    public mutating func prune(known: Set<UInt64>, pending: Set<UInt64>) {
        waiting = waiting.filter { known.contains($0) || pending.contains($0) }
        shown.formIntersection(known)
    }
}

/// User-facing text for tab operation failures. Fixed English; never includes host text, paths or tokens.
public enum TabOperationMessage {
    public static let controlFailed = "Sotty couldn't get control of your Mac. Take control and try again."
    public static let unknownFolder = "That folder is no longer available on your Mac."
    public static let unknownWindow = "That window is no longer open on your Mac."
    public static let unknownTab = "That tab is no longer open on your Mac."
    public static let busy = "Your Mac is busy. Try again in a moment."
    public static let openFailed = "Your Mac couldn't open the tab."
    public static let closeFailed = "Your Mac couldn't close the tab."
    public static let inProgress = "Another tab is still opening or closing. Try again in a moment."
}

/// A folder chosen in the New Tab sheet. The key of the Mac's home folder changes between "home"
/// and a folder group's key as tabs come and go, so a choice is found again by key first, then
/// by path.
public struct FolderChoice: Equatable {
    public let key: String
    public let path: String
    public init(_ folder: HostFolder) { key = folder.key; path = folder.path }
    public func resolve(in folders: [HostFolder]) -> HostFolder? {
        folders.first { $0.key == key } ?? folders.first { $0.path == path }
    }
}

/// The confirmation shown before a tab is closed on the Mac.
public struct CloseTabPrompt: Equatable, Identifiable {
    public var id: UInt64 { tab }
    public let tab: UInt64
    public let title: String
    public init(tab: TabSummary) { self.tab = tab.tab; self.title = tab.title.isEmpty ? "Terminal" : tab.title }
    public var heading: String { "Close \u{201C}\(title)\u{201D}?" }
    public static let message = "Any process running in this tab is ended on your Mac."
}

/// What the tab list and tab screen offer for opening and closing tabs, and the one way they
/// close a tab: ask first, close only after the user confirms.
@MainActor @Observable public final class TabActions {
    @ObservationIgnored public let backend: any TerminalBackend
    public private(set) var closePrompt: CloseTabPrompt?
    public init(backend: any TerminalBackend) { self.backend = backend }

    /// The + in the navigation bar.
    public var showsNewTab: Bool { backend.canOpenTabs }
    /// Swipe to close and Close Tab in the tab screen's menu.
    public var showsClose: Bool { backend.canManageTabs }
    /// The folder behind a section's +: only a folder group whose key the host lists.
    public func folder(for section: TabSection) -> HostFolder? {
        guard backend.canOpenTabs, let key = section.groupKey else { return nil }
        return backend.catalog.folders?.first { $0.key == key }
    }
    public var folders: [HostFolder] { backend.catalog.folders ?? [] }
    /// The Mac's home directory, for showing paths with `~`: the Home folder's path when listed.
    public var homePath: String? { backend.catalog.homeFolder?.path ?? backend.homeDirectory }
    /// Mac windows as the tab list labels them; empty when there is only one, so no choice is shown.
    public var windowChoices: [(window: UInt64, label: String)] {
        let windows = TabLayout.windows(for: backend.catalog)
        guard windows.count > 1 else { return [] }
        return windows.enumerated().map { ($0.element, "Window \($0.offset + 1)") }
    }
    public func defaultFolder(lastTab: UInt64?) -> HostFolder? { TabLayout.defaultFolder(in: backend.catalog, lastTab: lastTab) }
    /// The folder the New Tab sheet has selected: the user's choice while the Mac still lists it,
    /// otherwise the default.
    public func selectedFolder(_ choice: FolderChoice?, lastTab: UInt64?) -> HostFolder? {
        choice?.resolve(in: folders) ?? defaultFolder(lastTab: lastTab)
    }
    public var openTitle: String { backend.isControlling ? "Open" : "Take Control and Open" }
    /// The close confirmation's button: a view-only phone takes control to close.
    public var closeTitle: String { backend.isControlling ? "Close Tab" : "Take Control and Close" }
    /// An operation is under way; New Tab, the folder +, swipe to close and Close Tab are disabled.
    public var isBusy: Bool { backend.tabRequest.isBusy }

    public func open(_ folder: HostFolder, window: UInt64?) {
        guard showsNewTab else { return }
        backend.openTab(folder: folder.key, window: window)
    }
    public func askToClose(_ tab: TabSummary) {
        guard showsClose else { return }
        closePrompt = CloseTabPrompt(tab: tab)
    }
    /// The answer to a prompt from `askToClose`. The alert hands the prompt back, because it may
    /// clear `closePrompt` before running the button's action.
    public func confirmClose(_ prompt: CloseTabPrompt) {
        closePrompt = nil
        backend.closeTab(prompt.tab)
    }
    public func cancelClose() { closePrompt = nil }
}
