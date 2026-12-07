import Foundation
import Observation
import os

public protocol WireTransport: AnyObject {
    func start()
    func close()
    func send(_ request: ClientRequest)
}
extension TLSTransport: WireTransport {}

public struct BackendCapabilities: OptionSet {
    public let rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }
    public static let exclusiveControl = Self(rawValue: 1)
    public static let fontDownload = Self(rawValue: 2)
}

public enum ConnectionPhase: Equatable { case disconnected, connecting, connected }
public enum ControlPhase: Equatable { case viewOnly, acquiring, controlling }

public enum FontFetchError: Error, Equatable {
    case disconnected
    /// Error code from the host, such as `unknown_font`, `busy`, `font_changed` or `bad_offset`.
    case host(String)
}

/// Fetches one chunk of a host font. Implementations allow one outstanding request and queue the next.
@MainActor public protocol FontChunkSource: AnyObject {
    func fetchFontChunk(font: String, offset: UInt64, completion: @escaping (Result<FontChunk, FontFetchError>) -> Void)
}

/// A terminal kept in step with one on the Mac by a replica stream. The app supplies it (the parser
/// and renderer are the phone's Rust core); the backend only feeds it frames in order.
@MainActor public protocol TerminalReplica: AnyObject {
    /// Applies one frame; false when the frame does not continue this replica.
    func apply(_ frame: MirrorFrame) -> Bool
    /// Where the next frame starts; nil before the first snapshot.
    var position: UInt64? { get }
}

/// Everything the UI needs from a host connection. Views depend on this protocol only;
/// `DirectBackend` is the one implementation today.
@MainActor public protocol TerminalBackend: AnyObject, Observable, FontChunkSource {
    var capabilities: BackendCapabilities { get }
    /// Called with the stored pairing updated to the addresses the Mac reports when it accepts a
    /// connection, when they changed (the Mac moved networks since pairing).
    var onPairingMoved: ((Pairing) -> Void)? { get set }
    /// Called when a connection comes up and when one ends on its own (not by `disconnect()`), so
    /// the app can connect again.
    var onConnection: ((ConnectionEvent) -> Void)? { get set }
    var phase: ConnectionPhase { get }
    var control: ControlPhase { get }
    var hostControl: HostControl { get }
    var catalog: HostCatalog { get }
    var sections: [TabSection] { get }
    /// True once a catalog has arrived on this connection.
    var catalogLoaded: Bool { get }
    /// The Mac's home directory, inferred from working directories, for shortening paths.
    var homeDirectory: String? { get }
    var selectedTerminal: UInt64? { get }
    /// The selected terminal's newest state, or its last snapshot while a new watch starts.
    var state: TerminalState? { get }
    /// The selected terminal's replica when the host streams one; then `state` is not updated.
    var replica: TerminalReplica? { get }
    /// Smoothed request round trip, when measured.
    var latency: TimeInterval? { get }
    var error: String? { get }
    /// Why the last connection ended on its own; nil while connecting or connected and after
    /// `disconnect()`. Not cleared by `clearError()`, so the screen can still say what happened.
    var failure: ClientError? { get }
    func connect(_ pairing: Pairing, device: String)
    func disconnect()
    func refresh()
    /// Watches one terminal; nil stops watching.
    func select(_ terminal: UInt64?)
    func acquire()
    func release()
    func input(_ input: TerminalInput)
    func resize(_ geometry: Geometry)
    func clearError()
    /// Asks the Mac for something and gives the connection up if nothing at all arrives within
    /// `within` seconds: after the app returns to the front or the network changes, a connection
    /// can look open while its socket is long gone.
    func checkAlive(within: TimeInterval)

    /// The tab operation in progress; one at a time.
    var tabRequest: TabRequestPhase { get }
    /// The last finished tab operation, for navigation.
    var tabEvent: TabOperationEvent? { get }
    /// Tabs the phone opened that the tab list still highlights.
    var newTabs: Set<UInt64> { get }
    /// Tabs the phone opened that the catalog does not list yet.
    var openingTabs: Set<UInt64> { get }
    /// Opens a tab in a folder from `catalog.folders`; nil `window` lets the host choose. Takes
    /// control first when the phone is view only.
    func openTab(folder: String, window: UInt64?)
    /// Closes a tab on the Mac, ending its processes; the caller has asked the user first. Takes
    /// control first when the phone is view only.
    func closeTab(_ tab: UInt64)
    /// Whether the tab list is on screen, which is when new-tab highlights count as seen.
    func tabListVisible(_ visible: Bool)
}

public enum ConnectionEvent: Equatable { case connected, lost(ClientError) }

extension ClientError {
    /// Worth connecting again on its own: the network or the Mac went away. A refused certificate
    /// or token is not: the Mac makes the device wait longer after each refused handshake.
    public var isTransient: Bool { [.disconnected, .timeout, .queueFull].contains(self) }
}

extension TerminalBackend {
    public var isConnected: Bool { phase == .connected }
    public var isConnecting: Bool { phase == .connecting }
    public var isControlling: Bool { control == .controlling }
    public var terminals: [TerminalInfo] { catalog.terminals }
    /// The host can open and close tabs: its catalog lists `folders`. Older hosts drop the
    /// connection on requests they do not know, so nothing is offered without it.
    public var canManageTabs: Bool { isConnected && catalog.folders != nil }
    public var canOpenTabs: Bool { canManageTabs && !(catalog.folders ?? []).isEmpty }
    public func tab(_ id: UInt64) -> TabSummary? {
        for section in sections { if let tab = section.tabs.first(where: { $0.tab == id }) { return tab } }
        return nil
    }
}

@MainActor @Observable public final class DirectBackend: TerminalBackend {
    public let capabilities: BackendCapabilities = [.exclusiveControl, .fontDownload]
    public private(set) var phase: ConnectionPhase = .disconnected
    public private(set) var control: ControlPhase = .viewOnly
    public private(set) var hostControl: HostControl = .local
    public private(set) var catalog: HostCatalog = .empty
    public private(set) var sections: [TabSection] = []
    public private(set) var catalogLoaded = false
    public private(set) var homeDirectory: String?
    public private(set) var selectedTerminal: UInt64?
    public private(set) var state: TerminalState?
    public private(set) var latency: TimeInterval?
    public private(set) var error: String?
    public private(set) var failure: ClientError?
    public private(set) var tabRequest: TabRequestPhase = .idle
    public private(set) var tabEvent: TabOperationEvent?
    public private(set) var newTabs: Set<UInt64> = []
    public private(set) var openingTabs: Set<UInt64> = []

    /// Replicas of the panes watched on this connection, the selected one included, at most
    /// `snapshotLimit`; a pane watched again continues from where its replica is.
    private var replicas: [UInt64: TerminalReplica] = [:]
    @ObservationIgnored private var replicaOrder: [UInt64] = []
    public var replica: TerminalReplica? { selectedTerminal.flatMap { replicas[$0] } }
    /// Set by the app when it links a replica core: its version (a hash of the terminal kernel's
    /// sources, which the Mac's must equal) and how to make one. Without one, panes are watched as states.
    @ObservationIgnored public var replicaVersion = ""
    @ObservationIgnored public var makeReplica: (@MainActor () -> TerminalReplica)?
    @ObservationIgnored public var onPairingMoved: ((Pairing) -> Void)?
    @ObservationIgnored public var onConnection: ((ConnectionEvent) -> Void)?
    /// When anything last arrived on this connection.
    @ObservationIgnored private var lastReceived = Date.distantPast
    /// When the timer last ran, by the real clock (`clock` is for request ages and tests).
    @ObservationIgnored private var lastTick = Date()
    static let tickInterval: TimeInterval = 3
    /// Input not yet sent, oldest first. At most `inputWindow` inputs are in flight; the rest wait
    /// here, consecutive text merged, so a burst of typing costs a few round trips instead of one
    /// request (and one reply in the inbox) per key.
    @ObservationIgnored private var queuedInput: [(terminal: UInt64, input: TerminalInput)] = []
    public static let inputWindow = 4
    public static let queuedInputLimit = 64 * 1024
    @ObservationIgnored private var transport: WireTransport?
    @ObservationIgnored private let factory: (Pairing, @escaping (TLSTransport.Event) -> Void) -> WireTransport
    @ObservationIgnored private var connectionGeneration: UInt64 = 0
    @ObservationIgnored private var selectionGeneration: UInt64 = 0
    @ObservationIgnored private var controlGeneration: UInt64 = 0
    @ObservationIgnored private var nextID: UInt64 = 0
    @ObservationIgnored private var view: UInt64?
    /// Revisions are per view; a fresh watch accepts its first state even if older than the snapshot.
    @ObservationIgnored private var viewRevision: UInt64?
    @ObservationIgnored private var lease: UInt64?
    @ObservationIgnored private var sequence: UInt64 = 0
    @ObservationIgnored private var geometry = Geometry.initial
    @ObservationIgnored private var timer: Timer?
    @ObservationIgnored private var credentials: Pairing?
    @ObservationIgnored private var device = "iPhone"
    @ObservationIgnored private var snapshots: [UInt64: TerminalState] = [:]
    @ObservationIgnored private var snapshotOrder: [UInt64] = []
    public static let snapshotLimit = 8
    private enum Action {
        case hello, catalog, watch(UInt64, UInt64), unwatch, acquire(UInt64), operation(UInt64), input(UInt64), font, tab(UInt64), other
        /// The control lease an operation or input was sent with.
        var lease: UInt64? {
            switch self {
            case .operation(let lease), .input(let lease): return lease
            default: return nil
            }
        }
    }
    @ObservationIgnored private var pending: [UInt64: (Action, Date)] = [:]
    @ObservationIgnored private let clock: () -> Date
    @ObservationIgnored private let schedule: (TimeInterval, @escaping @MainActor () -> Void) -> Void
    /// Bumped when a tab operation starts or is abandoned; late timers and responses of an older one are ignored.
    @ObservationIgnored private var tabGeneration: UInt64 = 0
    @ObservationIgnored private var limiter = TabRequestLimiter()
    /// Each operation retries `busy` once. Control is taken only by the user's tap that started the
    /// operation; once the Mac or the host takes it away, nothing takes it again on its own.
    @ObservationIgnored private var busyRetried = false
    /// The lease the operation in flight was sent with.
    @ObservationIgnored private var tabLease: UInt64?
    @ObservationIgnored private var eventSerial: UInt64 = 0
    /// Tabs opened here that the catalog has not listed yet, with their first pane and how many
    /// catalogs have arrived without them.
    @ObservationIgnored private var awaiting: [UInt64: (terminal: UInt64, misses: Int)] = [:]
    public static let awaitingCatalogs = 3
    @ObservationIgnored private var marks = NewTabMarks()
    @ObservationIgnored private var listVisible = false
    public static let busyRetryDelay: TimeInterval = 1
    /// How long a request may go unanswered before the connection is given up.
    public static let requestTimeout: TimeInterval = 10
    /// `new_tab` and `close_tab` get longer: with no terminal window open the Mac opens one first
    /// and answers up to 10 seconds later.
    public static let tabRequestTimeout: TimeInterval = 15
    public static let stateTooLargeMessage = "This pane is too large to show on this phone."
    public static let replicaVersionMessage = "Sotty on your Mac and on this iPhone are different builds. Update both to the same version."
    @ObservationIgnored private var fontInFlight: (id: UInt64, completion: (Result<FontChunk, FontFetchError>) -> Void)?
    @ObservationIgnored private var fontWaiting: (font: String, offset: UInt64, completion: (Result<FontChunk, FontFetchError>) -> Void)?

    public convenience init(factory: @escaping (Pairing, @escaping (TLSTransport.Event) -> Void) -> WireTransport = { TLSTransport(pairing: $0, callback: $1) }) {
        self.init(factory: factory, clock: Date.init) { delay, work in
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) { MainActor.assumeIsolated { work() } }
        }
    }
    /// `clock` and `schedule` time the rate limit and the retry after `busy`.
    public init(factory: @escaping (Pairing, @escaping (TLSTransport.Event) -> Void) -> WireTransport,
                clock: @escaping () -> Date, schedule: @escaping (TimeInterval, @escaping @MainActor () -> Void) -> Void) {
        self.factory = factory; self.clock = clock; self.schedule = schedule
    }

    public func connect(_ pairing: Pairing, device: String = "iPhone") {
        disconnect()
        do { try pairing.validate() } catch { self.error = ClientError.invalidPairing.localizedDescription; return }
        self.device = String(device.prefix(64)); credentials = pairing
        phase = .connecting; error = nil
        let generation = connectionGeneration
        let inbox = MainEventInbox { [weak self] event in
            guard let self, self.connectionGeneration == generation else { return }
            self.receive(event)
        }
        let transport = factory(pairing) { event in inbox.receive(event) }
        self.transport = transport
        transport.start()
        lastTick = Date()
        timer = Timer.scheduledTimer(withTimeInterval: Self.tickInterval, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in self?.tick() }
        }
    }
    public func disconnect() {
        connectionGeneration += 1; selectionGeneration += 1; controlGeneration += 1
        transport?.close(); transport = nil
        timer?.invalidate(); timer = nil
        pending.removeAll(); queuedInput.removeAll(); credentials = nil; hostControl = .local
        if phase != .disconnected { phase = .disconnected }
        if failure != nil { failure = nil }
        if control != .viewOnly { control = .viewOnly }
        catalog = .empty; sections = []; catalogLoaded = false; homeDirectory = nil; state = nil; selectedTerminal = nil; view = nil; viewRevision = nil
        lease = nil; sequence = 0; latency = nil
        snapshots.removeAll(); snapshotOrder.removeAll(); replicas.removeAll(); replicaOrder.removeAll()
        failFontRequests()
        tabGeneration += 1; limiter = TabRequestLimiter(); awaiting.removeAll(); marks = NewTabMarks()
        if tabRequest != .idle { tabRequest = .idle }
        if !openingTabs.isEmpty { openingTabs = [] }
        if !newTabs.isEmpty { newTabs = [] }
    }
    public func clearError() { error = nil }
    public func select(_ terminal: UInt64?) {
        guard let terminal else {
            closeView(); selectionGeneration += 1; selectedTerminal = nil; state = nil; return
        }
        guard isConnected, terminals.contains(where: { $0.terminal == terminal && !$0.exited }) || isAwaited(terminal) else { return }
        if terminal == selectedTerminal, view != nil || watchPending(for: terminal) { return }
        closeView()
        selectionGeneration += 1
        selectedTerminal = terminal
        // Show the last snapshot of this pane until the new watch delivers, instead of a blank canvas.
        state = snapshots[terminal]
        var request: ClientRequest
        if let makeReplica {
            let replica = replicas[terminal] ?? makeReplica()
            replicas[terminal] = replica
            replicaOrder.removeAll { $0 == terminal }; replicaOrder.append(terminal)
            while replicaOrder.count > Self.snapshotLimit { replicas.removeValue(forKey: replicaOrder.removeFirst()) }
            request = make("mirror"); request.replica = replicaVersion; request.from = replica.position
        } else {
            request = make("watch"); request.rows = 256
        }
        request.terminal = terminal
        send(request, action: .watch(terminal, selectionGeneration))
    }
    public func acquire() {
        guard isConnected, control == .viewOnly else { return }
        controlGeneration += 1; control = .acquiring
        send(make("acquire"), action: .acquire(controlGeneration))
    }
    public func release() {
        // Giving up control also gives up an operation that was going to use it. A close may
        // have unwatched the pane on screen already; it is watched again.
        if tabRequest != .idle {
            let operation = tabRequest.operation
            tabGeneration += 1; tabRequest = .idle
            if case .close = operation { watchSelectionAgain() }
        }
        controlGeneration += 1; queuedInput.removeAll()
        if control == .acquiring { control = .viewOnly }
        guard let lease else { return }
        var request = make("release"); request.lease = lease
        self.lease = nil; sequence = 0; control = .viewOnly
        send(request, action: .other)
    }
    /// Typing or scrolling is asking for control: without it the phone takes it first, and the input
    /// waits until the Mac grants it (dropped if the Mac refuses).
    public func input(_ input: TerminalInput) {
        guard isConnected, view != nil, let terminal = selectedTerminal else { return }
        if control == .viewOnly { acquire() }
        switch input {
        case .text(let text), .paste(let text):
            guard text.utf8.count <= 16 * 1024 else { error = "Paste is limited to 16 KiB in this version."; return }
        default: break
        }
        if let last = queuedInput.last, last.terminal == terminal, let merged = last.input.merged(with: input) {
            queuedInput[queuedInput.count - 1].input = merged
        } else {
            queuedInput.append((terminal, input))
        }
        guard queuedInput.reduce(0, { $0 + $1.input.byteCount }) <= Self.queuedInputLimit else {
            queuedInput.removeAll(); error = "Typing got too far ahead of the connection; the rest was not sent."; return
        }
        sendQueuedInput()
    }
    /// Sends waiting input while fewer than `inputWindow` are in flight. Input for a pane no longer
    /// on screen, or after control was lost, is dropped as `input(_:)` would have dropped it.
    private func sendQueuedInput() {
        if control == .acquiring { return }
        guard isConnected, isControlling, view != nil, let lease, let terminal = selectedTerminal else { queuedInput.removeAll(); return }
        var inFlight = pending.values.filter { if case .input = $0.0 { return true } else { return false } }.count
        while inFlight < Self.inputWindow, !queuedInput.isEmpty {
            let next = queuedInput.removeFirst()
            guard next.terminal == terminal else { continue }
            var request = make("input"); request.terminal = terminal; request.lease = lease
            sequence += 1; request.seq = sequence; request.input = next.input.wirePayload
            send(request, action: .input(lease))
            inFlight += 1
        }
    }
    public func checkAlive(within: TimeInterval) {
        guard isConnected else { return }
        let asked = clock(), connection = connectionGeneration
        refresh()
        schedule(within) { [weak self] in
            guard let self, self.connectionGeneration == connection, self.lastReceived < asked else { return }
            self.fail(.timeout)
        }
    }
    public func resize(_ geometry: Geometry) {
        guard geometry != self.geometry else { return }
        self.geometry = geometry
        guard isControlling, view != nil, let terminal = selectedTerminal, let lease else { return }
        sendResize(terminal: terminal, lease: lease)
    }
    public func refresh() {
        guard isConnected else { return }
        send(make("catalog"), action: .catalog)
    }
    public func fetchFontChunk(font: String, offset: UInt64, completion: @escaping (Result<FontChunk, FontFetchError>) -> Void) {
        guard isConnected else { completion(.failure(.disconnected)); return }
        if fontInFlight != nil {
            // The host allows one font request per connection. A canceled download may still have
            // one in flight; wait for it instead of provoking `busy`.
            let replaced = fontWaiting
            fontWaiting = (font, offset, completion)
            replaced?.completion(.failure(.host("superseded")))
            return
        }
        var request = make("font"); request.font = font; request.offset = offset
        fontInFlight = (request.id, completion)
        send(request, action: .font)
    }
    private func finishFontRequest(_ id: UInt64, _ result: Result<FontChunk, FontFetchError>) {
        guard let inFlight = fontInFlight, inFlight.id == id else { return }
        fontInFlight = nil
        if let waiting = fontWaiting {
            fontWaiting = nil
            fetchFontChunk(font: waiting.font, offset: waiting.offset, completion: waiting.completion)
        }
        inFlight.completion(result)
    }
    private func failFontRequests() {
        let callbacks = [fontInFlight?.completion, fontWaiting?.completion].compactMap { $0 }
        fontInFlight = nil; fontWaiting = nil
        for callback in callbacks { callback(.failure(.disconnected)) }
    }
    // MARK: Opening and closing tabs

    public func openTab(folder: String, window: UInt64?) {
        guard isConnected, catalog.folders?.contains(where: { $0.key == folder }) == true, notBusy() else { return }
        startTabRequest(.open(folder: folder, window: window))
    }
    public func closeTab(_ tab: UInt64) {
        guard isConnected, catalog.folders != nil, terminals.contains(where: { $0.tab == tab }), notBusy() else { return }
        startTabRequest(.close(tab: tab))
    }
    /// One operation at a time; a second one is refused with a message rather than dropped silently.
    private func notBusy() -> Bool {
        guard tabRequest == .idle else { error = TabOperationMessage.inProgress; return false }
        return true
    }
    public func tabListVisible(_ visible: Bool) {
        listVisible = visible
        updateMarks()
    }
    private func startTabRequest(_ operation: TabOperation) {
        tabGeneration += 1; busyRetried = false
        error = nil
        proceed(operation)
    }
    /// Sends now if this connection holds the lease; otherwise takes control and sends once it arrives.
    private func proceed(_ operation: TabOperation) {
        if isControlling, lease != nil { dispatch(operation); return }
        tabRequest = .acquiring(operation)
        if control == .viewOnly { acquire() }
    }
    private func dispatch(_ operation: TabOperation) {
        let wait = limiter.delay(at: clock())
        guard wait <= 0 else {
            tabRequest = .waiting(operation)
            later(wait) { [weak self] in self?.dispatch(operation) }
            return
        }
        // Control taken away while waiting for the rate limit or a retry ends the operation; it is
        // not taken again without the user.
        guard isControlling, let lease else { finishTabRequest(error: TabOperationMessage.controlFailed); return }
        var request: ClientRequest
        switch operation {
        case .open(let folder, let window):
            request = make("new_tab"); request.folder = folder; request.window = WindowChoice(window)
        case .close(let tab):
            // Stop watching a pane of the tab first, so the host has no view of it to report as
            // missing once it closes. A refused close watches it again.
            if let selectedTerminal, terminals.first(where: { $0.terminal == selectedTerminal })?.tab == tab { closeView() }
            request = make("close_tab"); request.tab = tab
        }
        request.lease = lease; tabLease = lease
        limiter.record(clock())
        tabRequest = .sending(operation)
        send(request, action: .tab(tabGeneration))
    }
    private func later(_ delay: TimeInterval, _ work: @escaping @MainActor () -> Void) {
        let generation = tabGeneration, connection = connectionGeneration
        schedule(delay) { [weak self] in
            guard let self, self.tabGeneration == generation, self.connectionGeneration == connection else { return }
            work()
        }
    }
    private func finishTabRequest(error message: String? = nil) {
        let operation = tabRequest.operation
        tabRequest = .idle
        if let message {
            error = message
            if case .close = operation { watchSelectionAgain() }
        }
    }
    /// The pane on screen lost its view to a close that did not happen.
    private func watchSelectionAgain() {
        guard isConnected, let selectedTerminal, view == nil, !watchPending(for: selectedTerminal) else { return }
        select(selectedTerminal)
    }
    private func emit(_ kind: TabOperationEvent.Kind) {
        eventSerial += 1
        tabEvent = TabOperationEvent(kind: kind, serial: eventSerial)
    }
    private func tabOpened(_ tab: UInt64, terminal: UInt64, generation: UInt64) {
        guard generation == tabGeneration else { refresh(); return }
        finishTabRequest()
        if !terminals.contains(where: { $0.tab == tab }) { awaiting[tab] = (terminal, 0) }
        syncOpening()
        marks.add(tab); updateMarks()
        select(terminal)
        emit(.opened(tab: tab, terminal: terminal))
        refresh()
    }
    private func tabClosed(_ tab: UInt64, generation: UInt64) {
        guard generation == tabGeneration else { refresh(); return }
        finishTabRequest()
        awaiting.removeValue(forKey: tab); syncOpening()
        marks.remove(tab); updateMarks()
        emit(.closed(tab: tab))
        refresh()
    }
    private func tabFailed(_ code: String, generation: UInt64) {
        guard generation == tabGeneration, let operation = tabRequest.operation else { return }
        switch code {
        case "not_controlling":
            // The Mac took control back, or the lease lapsed, possibly before its catalog push
            // arrived. The phone is view only now and stays so until the user takes control.
            if let sent = tabLease, sent == lease { lease = nil; sequence = 0; control = .viewOnly }
            finishTabRequest(error: TabOperationMessage.controlFailed)
            refresh()
        case "busy" where !busyRetried:
            busyRetried = true
            tabRequest = .waiting(operation)
            later(Self.busyRetryDelay) { [weak self] in self?.dispatch(operation) }
        case "busy": finishTabRequest(error: TabOperationMessage.busy)
        case "unknown_folder": finishTabRequest(error: TabOperationMessage.unknownFolder); refresh()
        case "unknown_window": finishTabRequest(error: TabOperationMessage.unknownWindow); refresh()
        case "unknown_tab": finishTabRequest(error: TabOperationMessage.unknownTab); refresh()
        default:
            if case .open = operation { finishTabRequest(error: TabOperationMessage.openFailed) }
            else { finishTabRequest(error: TabOperationMessage.closeFailed) }
        }
    }
    /// Errors without an id are about a view, not a request.
    private func idlessFailure(_ code: String) {
        switch code {
        case "MissingTerminal":
            // A watched pane closed and the host dropped its view. It names neither, but when no
            // unwatch is on its way the one view the host has for this connection is the one on
            // screen. Otherwise it may be the view being unwatched; the catalog then tells.
            if view != nil, !pending.values.contains(where: { if case .unwatch = $0.0 { return true } else { return false } }) {
                if let selectedTerminal { forget(selectedTerminal) }
                view = nil; viewRevision = nil; selectionGeneration += 1; selectedTerminal = nil; state = nil
            }
            refresh()
        case "StateTooLarge":
            // The host stopped sending this view; the connection is fine.
            error = Self.stateTooLargeMessage
        default: fail(.protocolError)
        }
    }
    private func isAwaited(_ terminal: UInt64) -> Bool { awaiting.values.contains { $0.terminal == terminal } }
    private func syncOpening() {
        let keys = Set(awaiting.keys)
        if keys != openingTabs { openingTabs = keys }
    }
    private func updateMarks() {
        let listed = Set(terminals.map(\.tab))
        marks.prune(known: listed, pending: openingTabs)
        marks.update(listVisible: listVisible, present: listed)
        if marks.marked != newTabs { newTabs = marks.marked }
    }
    private func sendResize(terminal: UInt64, lease: UInt64) {
        var request = make("resize"); request.terminal = terminal; request.lease = lease
        sequence += 1; request.seq = sequence; request.setGeometry(geometry)
        send(request, action: .operation(lease))
    }
    private func watchPending(for terminal: UInt64) -> Bool {
        pending.values.contains { if case .watch(terminal, selectionGeneration) = $0.0 { return true } else { return false } }
    }
    private func closeView() {
        if let view { var request = make("unwatch"); request.view = view; send(request, action: .unwatch) }
        view = nil; viewRevision = nil
    }
    private func remember(_ snapshot: TerminalState, for terminal: UInt64) {
        snapshots[terminal] = snapshot
        snapshotOrder.removeAll { $0 == terminal }; snapshotOrder.append(terminal)
        while snapshotOrder.count > Self.snapshotLimit { snapshots.removeValue(forKey: snapshotOrder.removeFirst()) }
    }
    private func forget(_ terminal: UInt64) {
        snapshots.removeValue(forKey: terminal); snapshotOrder.removeAll { $0 == terminal }
        replicas.removeValue(forKey: terminal); replicaOrder.removeAll { $0 == terminal }
    }
    /// Feeds a replica stream to the selected pane's replica and acknowledges what it took. A frame
    /// that does not continue the replica means something was lost: the pane is watched again, from
    /// where the replica is, and the host sends a snapshot if it cannot continue from there.
    private func mirrored(view: UInt64, frames: [MirrorFrame]) {
        guard view == self.view, let terminal = selectedTerminal, let replica else { return }
        guard frames.allSatisfy(replica.apply) else {
            // A digest mismatch drops the replica (no position: the host sends a snapshot); a gap keeps
            // it and continues from where it is. Either way the host gets told by the new request.
            Self.log.notice("Replica of terminal \(terminal) restarts \(replica.position.map { "from \($0)" } ?? "from a snapshot")")
            closeView(); select(terminal); return
        }
        guard let position = replica.position else { return }
        // Not a request: the host does not answer it, so it is not tracked for the timeout.
        var ack = make("mirror_ack"); ack.view = view; ack.seq = position
        transport?.send(ack)
    }
    private static let log = Logger(subsystem: "app.sotty.ios", category: "replica")
    /// Test hook: the cached snapshot for a terminal.
    func snapshot(for terminal: UInt64) -> TerminalState? { snapshots[terminal] }
    private func make(_ type: String) -> ClientRequest { nextID += 1; return ClientRequest(id: nextID, type: type) }
    private func send(_ request: ClientRequest, action: Action) {
        guard transport != nil else { return }
        guard pending.count < 256 else { fail(.queueFull); return }
        pending[request.id] = (action, clock()); transport?.send(request)
    }
    /// Ends the connection and reports why to `onConnection`, which decides whether to connect
    /// again (only for `isTransient` reasons).
    private func fail(_ reason: ClientError) {
        disconnect(); error = reason.localizedDescription; failure = reason
        onConnection?(.lost(reason))
    }
    private func sample(_ sent: Date) {
        let rtt = clock().timeIntervalSince(sent)
        latency = latency.map { $0 * 0.7 + rtt * 0.3 } ?? rtt
    }
    /// Runs every 3 seconds from connect until disconnect; internal for tests.
    func tick() {
        let now = clock()
        // The app was suspended in the background: the time it slept is not the Mac's delay. Whether
        // the connection survived is `checkAlive`'s question when the app returns.
        if Date().timeIntervalSince(lastTick) > 2 * Self.tickInterval {
            for id in pending.keys { pending[id]?.1 = now }
        }
        lastTick = Date()
        let overdue = pending.values.contains { action, sent in
            let limit: TimeInterval
            if case .tab = action { limit = Self.tabRequestTimeout } else { limit = Self.requestTimeout }
            return now.timeIntervalSince(sent) > limit
        }
        if overdue { fail(.timeout); return }
        guard isConnected else { return }
        if let lease, isControlling {
            var request = make("renew"); request.lease = lease
            send(request, action: .operation(lease))
        } else { refresh() }
    }
    func receive(_ event: TLSTransport.Event) {
        switch event {
        case .ready:
            guard let pairing = credentials else { fail(.protocolError); return }
            var hello = make("hello"); hello.version = 2; hello.token = pairing.token; hello.device = device
            send(hello, action: .hello)
        case .closed(let error): fail(error)
        case .message(let message): lastReceived = clock(); handle(message)
        }
    }
    func handle(_ message: ServerMessage) {
        switch message {
        case .welcome(let id, let version, _, let reach):
            guard version == 2, case .hello? = pending.removeValue(forKey: id)?.0 else { fail(.protocolError); return }
            if let reach, let pairing = credentials,
               let moved = pairing.moved(to: reach, keeping: TLSTransport.reachedAddresses.address(for: pairing.fingerprint)) {
                onPairingMoved?(moved)
            }
            credentials = nil; phase = .connected; lastReceived = clock()
            refresh()
            onConnection?(.connected)
        case .catalog(let id, let newCatalog):
            if id != 0 {
                guard let entry = pending.removeValue(forKey: id), case .catalog = entry.0 else { return }
                sample(entry.1)
            }
            if newCatalog != catalog {
                catalog = newCatalog
                sections = TabLayout.sections(for: newCatalog)
                let home = TabLayout.inferredHome(newCatalog.terminals)
                if home != homeDirectory { homeDirectory = home }
            }
            if !catalogLoaded { catalogLoaded = true }
            if hostControl != newCatalog.control { hostControl = newCatalog.control }
            let control = newCatalog.control
            if isControlling && (!control.mine || !control.connected || control.owner != "remote") {
                lease = nil; sequence = 0; self.control = .viewOnly
                // An operation waiting for the rate limit or a retry ends now; one already sent
                // gets `not_controlling` from the host.
                if case .waiting = tabRequest { tabGeneration += 1; finishTabRequest(error: TabOperationMessage.controlFailed) }
            }
            let listedTabs = Set(newCatalog.terminals.map(\.tab))
            for (tab, entry) in awaiting {
                if listedTabs.contains(tab) || entry.misses + 1 >= Self.awaitingCatalogs { awaiting.removeValue(forKey: tab) }
                else { awaiting[tab] = (entry.terminal, entry.misses + 1) }
            }
            syncOpening()
            updateMarks()
            let live = Set(newCatalog.terminals.filter { !$0.exited }.map(\.terminal))
            for terminal in Set(snapshotOrder + replicaOrder) where !live.contains(terminal) { forget(terminal) }
            if let selectedTerminal, !live.contains(selectedTerminal), !isAwaited(selectedTerminal) {
                closeView(); self.selectedTerminal = nil; state = nil
            }
        case .watching(let id, let newView):
            guard case .watch(let terminal, let generation)? = pending.removeValue(forKey: id)?.0 else { return }
            guard terminal == selectedTerminal, generation == selectionGeneration else {
                var request = make("unwatch"); request.view = newView; send(request, action: .unwatch); return
            }
            view = newView; viewRevision = nil
            if let lease, isControlling { sendResize(terminal: terminal, lease: lease) }
        case .control(let id, let newLease):
            guard case .acquire(let generation)? = pending.removeValue(forKey: id)?.0 else { return }
            guard generation == controlGeneration else {
                var request = make("release"); request.lease = newLease; send(request, action: .other); return
            }
            lease = newLease; sequence = 0; control = .controlling; error = nil
            if view != nil, let terminal = selectedTerminal { sendResize(terminal: terminal, lease: newLease) }
            if case .acquiring(let operation) = tabRequest { dispatch(operation) }
            sendQueuedInput()
        case .ack(let id, let status, _):
            guard let (action, sent) = pending[id] else { return }
            if status == "accepted" { return }
            pending.removeValue(forKey: id)
            switch action {
            case .operation, .input: if status == "ok" { sample(sent) }
            default: break
            }
            if ["canceled", "partial", "failed"].contains(status), let operationLease = action.lease, lease == operationLease {
                release(); error = "Input was not fully written. Take control again to continue."
            }
            sendQueuedInput()
        case .failure(let id, let code, _):
            // Host error text is not trusted UI copy and could contain terminal data.
            if let id, let action = pending.removeValue(forKey: id)?.0 {
                switch action {
                case .hello: fail(.protocolError)
                case .acquire(let generation) where generation == controlGeneration:
                    control = .viewOnly; queuedInput.removeAll(); error = "Control is unavailable. Refresh and try again."
                    if case .acquiring = tabRequest { finishTabRequest(error: TabOperationMessage.controlFailed) }
                case .tab(let generation): tabFailed(code, generation: generation)
                case .watch(let terminal, let generation) where code == "MissingTerminal":
                    // The pane closed before the watch arrived, for example a tab the Mac closed
                    // after the phone gave up closing it. Nothing to show; the catalog catches up.
                    if terminal == selectedTerminal, generation == selectionGeneration {
                        forget(terminal)
                        selectionGeneration += 1; selectedTerminal = nil; state = nil
                    }
                    refresh()
                case .watch(let terminal, let generation) where code == "Unsupported":
                    if terminal == selectedTerminal, generation == selectionGeneration { error = Self.replicaVersionMessage }
                case .operation(let failedLease) where failedLease == lease, .input(let failedLease) where failedLease == lease:
                    release(); error = "Control expired or the host rejected the operation."
                case .font: finishFontRequest(id, .failure(.host(code)))
                // A view the host dropped already, for example when its pane closed first.
                case .unwatch: break
                default: error = "The host rejected the request."
                }
            } else if id == nil { idlessFailure(code) } else { fail(.protocolError) }
            sendQueuedInput()
        case .tabOpened(let id, let tab, let terminal):
            guard case .tab(let generation)? = pending.removeValue(forKey: id)?.0 else { return }
            tabOpened(tab, terminal: terminal, generation: generation)
        case .tabClosed(let id, let tab):
            guard case .tab(let generation)? = pending.removeValue(forKey: id)?.0 else { return }
            tabClosed(tab, generation: generation)
        case .mirror(let view, let frames): mirrored(view: view, frames: frames)
        case .fontChunk(let id, let chunk):
            guard case .font? = pending.removeValue(forKey: id)?.0 else { return }
            finishFontRequest(id, .success(chunk))
        case .state(let newState):
            guard newState.view == view, let terminal = selectedTerminal else { return }
            if let last = viewRevision, newState.revision <= last { return }
            viewRevision = newState.revision
            state = newState
            remember(newState, for: terminal)
        }
    }
}
