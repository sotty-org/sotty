import SwiftUI
import UIKit
import CoreText
import Network
import SottyClientCore

enum RootTab: Hashable { case tabs, macs, settings }

/// App-wide state: paired Macs, the one live connection, navigation and the phone's pane choices.
@MainActor @Observable final class AppModel {
    let backend: any TerminalBackend
    /// Opening and closing tabs on the Mac; closing always asks first.
    let tabActions: TabActions
    @ObservationIgnored private let store: PairingStore
    @ObservationIgnored private let defaults: UserDefaults
    private(set) var hosts: [HostRecord] = []
    /// The Mac the backend is connected or connecting to.
    private(set) var currentHostID: String?
    var storeError: String?
    var rootTab: RootTab = .tabs
    /// The open tab and the pane the phone focuses in each tab, with the Mac they belong to.
    /// Pane choices are local only; the Mac's focus is not changed.
    private(set) var screens = HostScreens()
    var tabsPath: [UInt64] {
        get { screens.path }
        set { screens.path = newValue }
    }
    var showNewTab = false
    /// The tab screen shown last, for the default folder of a new tab.
    var lastViewedTab: UInt64?
    /// A tab the phone just opened: its screen shows the keyboard when it appears.
    var keyboardTab: UInt64?
    /// The tab list is on screen, so the highlight of a new tab counts as seen.
    var tabListVisible: Bool { rootTab == .tabs && tabsPath.isEmpty }
    var showPairing = false
    var showScanner = false
    /// Hardware Option sends Alt (Meta). Off leaves Option to the text system for dead keys and
    /// layouts that type symbols with Option; Ctrl+Option and Option with named keys still send Alt.
    var optionAsAlt: Bool {
        didSet { defaults.set(optionAsAlt, forKey: "optionAsAlt") }
    }
    let fonts: FontStore
    /// Drawing state shared by every terminal canvas; replaced when the font choice changes.
    private(set) var painter = TerminalPainter()
    @ObservationIgnored private var painterKey = "system"
    var fontMode: FontMode {
        didSet { defaults.set(fontMode.rawValue, forKey: "fontMode"); fontsChanged() }
    }
    var showIconPrompt = false
    /// Failed tries in a row to reach the current Mac; reset when a connection comes up.
    private(set) var reconnectAttempts = 0
    @ObservationIgnored private var retry: Task<Void, Never>?
    /// Forgets the failed tries once a connection has stayed up a while, so one that drops right
    /// after connecting still backs off.
    @ObservationIgnored private var settle: Task<Void, Never>?
    @ObservationIgnored private var active = true
    @ObservationIgnored private let pathMonitor = NWPathMonitor()
    @ObservationIgnored private var lastPath: String?

    init(backend: any TerminalBackend, store: PairingStore = PairingStore(), defaults: UserDefaults = .standard) {
        self.backend = backend; self.store = store; self.defaults = defaults
        tabActions = TabActions(backend: backend)
        fonts = FontStore()
        fontMode = FontMode(rawValue: defaults.string(forKey: "fontMode") ?? "") ?? .off
        optionAsAlt = defaults.object(forKey: "optionAsAlt") as? Bool ?? true
        loadHosts()
        if hosts.isEmpty { rootTab = .macs }
        applyFonts()
        backend.onPairingMoved = { [weak self] pairing in self?.pairingMoved(pairing) }
        backend.onConnection = { [weak self] event in self?.connection(event) }
        pathMonitor.pathUpdateHandler = { [weak self] path in
            let key = "\(path.status) \(path.availableInterfaces.map { "\($0.type)" })"
            Task { @MainActor in self?.networkChanged(key, satisfied: path.status == .satisfied) }
        }
        pathMonitor.start(queue: .main)
        if let host = preferredHost { connect(host) }
    }

    var currentHost: HostRecord? { hosts.first { $0.id == currentHostID } }
    /// The Mac to offer when nothing is connected: the last one used, else the most recently added.
    var preferredHost: HostRecord? {
        let last = defaults.string(forKey: "lastHost")
        return hosts.first { $0.id == last } ?? hosts.last
    }

    func loadHosts() {
        do { hosts = try store.load(); storeError = nil }
        catch { storeError = "Saved Macs could not be loaded from the Keychain." }
    }

    enum PairOutcome { case connected, confirmReplace(HostRecord) }

    /// Saves a pairing, pasted or scanned, and connects to that Mac. A Mac with the same certificate
    /// is updated in place and keeps its name unless a new one is given. A different certificate at a
    /// stored Mac's address is returned for confirmation; nothing is saved then.
    func pair(_ pairing: Pairing, name: String) throws -> PairOutcome {
        switch try store.decide(pairing, name: name) {
        case .save:
            try finishPairing(pairing, name: name, replacing: nil)
            return .connected
        case .confirmReplace(let existing): return .confirmReplace(existing)
        }
    }

    /// Saves after the user answered: `replacing` the stored Mac, or nil to add the pairing as another Mac.
    func finishPairing(_ pairing: Pairing, name: String, replacing: HostRecord?) throws {
        let record = try store.save(pairing, name: name, replacing: replacing)
        loadHosts()
        connect(record)
    }

    /// The Mac reported other addresses than the stored pairing has: keep them, so the next
    /// connection from anywhere (cellular through a home LAN relay, say) tries the right ones.
    /// A failed save keeps the old record; this connection is already up.
    private func pairingMoved(_ pairing: Pairing) {
        guard (try? store.save(pairing)) != nil else { return }
        loadHosts()
    }

    func connect(_ host: HostRecord) {
        retry?.cancel(); reconnectAttempts = 0
        screens.connect(to: host.id)
        start(host)
        rootTab = .tabs
    }

    private func start(_ host: HostRecord) {
        // One Mac at a time: connecting replaces any current connection.
        currentHostID = host.id
        defaults.set(host.id, forKey: "lastHost")
        backend.connect(host.pairing, device: UIDevice.current.name)
    }

    /// Leaves any open tab on screen; it shows Not Connected with a way to reconnect. Nothing
    /// connects again on its own after this.
    func disconnect() {
        retry?.cancel(); settle?.cancel(); reconnectAttempts = 0
        backend.disconnect()
        currentHostID = nil
    }

    /// Connects again to the Mac the open screens belong to, keeping the open tab. When that Mac
    /// is no longer paired, another Mac is used and the screens start over.
    func reconnect() {
        guard let host = hosts.first(where: { $0.id == screens.host }) ?? currentHost ?? preferredHost else { return }
        screens.reconnect(to: host.id)
        start(host)
    }

    // MARK: Staying connected

    /// After this many failed tries in a row the screen says the Mac cannot be reached; the tries go on.
    static let quietAttempts = 2
    var isReconnecting: Bool { currentHostID != nil && !backend.isConnected && reconnectAttempts > 0 }
    var reconnectStalled: Bool { isReconnecting && reconnectAttempts > Self.quietAttempts }

    /// A connection that ends on its own (the network, the Mac's sharing, a stalled socket) is
    /// tried again while the app is in front, waiting longer after each failure up to 15 s. A
    /// refused pairing is not: it needs the user.
    private func connection(_ event: ConnectionEvent) {
        switch event {
        case .connected:
            retry?.cancel()
            settle = Task { [weak self] in
                try? await Task.sleep(for: .seconds(10))
                guard !Task.isCancelled, let self, self.backend.isConnected else { return }
                self.reconnectAttempts = 0
            }
        case .lost(let reason):
            settle?.cancel()
            guard reason.isTransient, currentHostID != nil else { retry?.cancel(); reconnectAttempts = 0; return }
            backend.clearError()
            scheduleReconnect()
        }
    }

    private func scheduleReconnect() {
        retry?.cancel()
        guard active, currentHostID != nil else { return }
        reconnectAttempts += 1
        let delay = min(15, 0.5 * pow(2, Double(min(reconnectAttempts - 1, 5)))) * Double.random(in: 0.5...1)
        retry = Task { [weak self] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled else { return }
            self?.reconnectNow()
        }
    }

    /// A Mac to connect to again on its own: one was in use and did not refuse this device.
    private var mayRetry: Bool { currentHostID != nil && backend.failure?.isTransient != false }

    /// Connects again now, unless a connection is up or on its way.
    func reconnectNow() {
        retry?.cancel()
        guard !backend.isConnected, !backend.isConnecting else { return }
        reconnect()
    }

    /// In the background the phone gives control back to the Mac but keeps the connection: the Mac
    /// closes it after 30 s without requests, so a quick switch to another app comes back to a live
    /// connection, and a longer one finds it gone and connects again at once.
    func sceneChanged(to phase: ScenePhase) {
        switch phase {
        case .background:
            active = false
            retry?.cancel()
            // Also while asking for control: a lease granted later is handed back.
            if backend.control != .viewOnly { backend.release() }
        case .active where !active:
            active = true
            reconnectAttempts = 0
            if backend.isConnected { backend.checkAlive(within: 2) } else if mayRetry { reconnectNow() }
        default: break
        }
    }

    /// A new network (Wi-Fi to cellular, a VPN coming up) can leave an open connection on a dead
    /// path, and gives a failed Mac a new chance.
    private func networkChanged(_ key: String, satisfied: Bool) {
        defer { lastPath = key }
        guard let lastPath, lastPath != key, satisfied, active else { return }
        if backend.isConnected { backend.checkAlive(within: 3) }
        else if mayRetry { reconnectAttempts = 0; reconnectNow() }
    }

    func remove(_ host: HostRecord) {
        if host.id == currentHostID { disconnect() }
        store.remove(host.id)
        loadHosts()
    }

    func rename(_ host: HostRecord, to name: String) {
        do { try store.rename(host.id, to: name); loadHosts() }
        catch { storeError = "The name could not be saved." }
    }

    // MARK: Fonts from the Mac

    /// The icon font: the one the connected Mac offers, else the most recent cached one.
    var symbolsFont: HostFont? {
        FontStore.symbolsFont(in: backend.catalog.fonts) ?? fonts.cached.last { $0.roles.contains(.symbols) }
    }
    var primaryFont: HostFont? {
        FontStore.primaryFont(in: backend.catalog.fonts) ?? FontStore.primaryFont(in: fonts.cached.reversed())
    }
    /// The font the current mode needs, if any.
    var neededFont: HostFont? {
        switch fontMode {
        case .off: return nil
        case .iconsOnly: return symbolsFont
        case .matchMac: return primaryFont
        }
    }

    /// Called when the mode, the host's font list or the cache changes. A mode the user chose is
    /// consent to download its one font from the connected Mac; other styles are never fetched.
    func fontsChanged() {
        if let font = neededFont, backend.catalog.fonts.contains(font), !fonts.isCached(font.font) {
            switch fonts.status(of: font.font) {
            case .notDownloaded, .paused: fonts.download(font, from: backend)
            default: break
            }
        }
        applyFonts()
    }

    private func applyFonts() {
        // Work out the key first; loading a 20 MB font file only happens when the choice changed.
        let icons = symbolsFont.flatMap { fonts.isCached($0.font) ? $0 : nil }
        var key = "system"
        switch fontMode {
        case .off: break
        case .iconsOnly: if let icons { key = "icons:\(icons.font)" }
        case .matchMac:
            if let main = primaryFont, fonts.isCached(main.font) {
                let extra = main.roles.contains(.symbols) ? nil : icons.flatMap { $0.font == main.font ? nil : $0 }
                key = "main:\(main.font):\(extra?.font ?? "")"
            }
        }
        guard key != painterKey else { return }
        var set = TerminalFonts.system()
        switch fontMode {
        case .off: break
        case .iconsOnly:
            if let icons, let descriptor = fonts.descriptor(for: icons.font) { set = .system(symbols: descriptor) } else { key = "system" }
        case .matchMac:
            if let main = primaryFont, let descriptor = fonts.descriptor(for: main.font) {
                // Drawn at the phone's fixed size; new metrics change the grid and the canvas sends a resize.
                let extra = main.roles.contains(.symbols) ? nil : icons.flatMap { $0.font == main.font ? nil : fonts.descriptor(for: $0.font) }
                set = TerminalFonts(regular: CTFontCreateWithFontDescriptor(descriptor, TerminalFonts.defaultSize, nil), symbols: extra, synthesizeStyles: true)
            } else { key = "system" }
        }
        guard key != painterKey else { return }
        painterKey = key
        painter = TerminalPainter(metrics: TerminalMetrics(fonts: set))
    }

    /// The one-time offer, shown when a pane has an icon no font draws and the Mac offers an icon font.
    var canOfferIcons: Bool {
        guard fontMode == .off, !defaults.bool(forKey: "iconPromptHandled"), let font = symbolsFont else { return false }
        return backend.catalog.fonts.contains(font) && !fonts.isCached(font.font)
    }
    func answerIconPrompt(download: Bool) {
        defaults.set(true, forKey: "iconPromptHandled")
        showIconPrompt = false
        if download { fontMode = .iconsOnly }
    }

    func focusedPane(in tab: TabSummary) -> UInt64? { screens.panes.focusedPane(in: tab) }

    /// A tab opened from the phone is shown at once, on its new pane, with the keyboard up; a
    /// closed tab leaves the screen it was on.
    func handle(_ event: TabOperationEvent?) {
        guard let event else { return }
        switch event.kind {
        case .opened(let tab, let terminal):
            screens.panes.prefer(terminal, inTab: tab)
            showNewTab = false
            keyboardTab = tab
            rootTab = .tabs
            tabsPath = [tab]
        case .closed(let tab):
            tabsPath.removeAll { $0 == tab }
        }
    }

    /// Entering a tab keeps the pane shown then, so a focus change on the Mac cannot switch
    /// the pane being typed into and cancel IME composition.
    func pinFocus(in tab: TabSummary) { screens.panes.pin(tab) }

    func focus(_ pane: UInt64, in tab: TabSummary) {
        guard screens.panes.choose(pane, in: tab) else { return }
        backend.select(pane)
    }
}
