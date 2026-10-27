import Foundation
import Combine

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
}

/// UI consumes terminal state and semantic actions, not a wire codec. Other backends can implement this boundary.
@MainActor public protocol TerminalBackend: AnyObject {
    var capabilities: BackendCapabilities { get }
    var terminals: [TerminalInfo] { get }
    var state: TerminalState? { get }
    var isControlling: Bool { get }
    func select(_ terminal: UInt64)
    func acquire()
    func input(_ input: TerminalInput)
    func resize(_ geometry: Geometry)
    func disconnect()
}

@MainActor public final class DirectBackend: ObservableObject, TerminalBackend {
    public let capabilities: BackendCapabilities = [.exclusiveControl]
    @Published public private(set) var terminals: [TerminalInfo] = []
    @Published public private(set) var state: TerminalState?
    @Published public private(set) var isConnected = false
    @Published public private(set) var isControlling = false
    @Published public private(set) var isConnecting = false
    @Published public private(set) var selectedTerminal: UInt64?
    @Published public private(set) var error: String?
    @Published public private(set) var acquiring = false
    @Published public private(set) var hostControl: HostControl = .local
    private var transport: WireTransport?
    private let factory: (Pairing, @escaping (TLSTransport.Event) -> Void) -> WireTransport
    private var connectionGeneration: UInt64 = 0
    private var selectionGeneration: UInt64 = 0
    private var controlGeneration: UInt64 = 0
    private var nextID: UInt64 = 0
    private var view: UInt64?
    private var lease: UInt64?
    private var sequence: UInt64 = 0
    private var geometry = Geometry.initial
    private var timer: Timer?
    private var credentials: Pairing?
    private var device = "iPhone"
    private enum Action {
        case hello, catalog, watch(UInt64, UInt64), acquire(UInt64), operation(UInt64), other
    }
    private var pending: [UInt64: (Action, Date)] = [:]
    public init(factory: @escaping (Pairing, @escaping (TLSTransport.Event) -> Void) -> WireTransport = { TLSTransport(pairing: $0, callback: $1) }) { self.factory = factory }

    public func connect(_ pairing: Pairing, device: String = "iPhone") {
        disconnect()
        do { try pairing.validate() } catch { self.error = ClientError.invalidPairing.localizedDescription; return }
        self.device = String(device.prefix(64)); credentials = pairing
        isConnecting = true; error = nil
        let generation = connectionGeneration
        let inbox = MainEventInbox { [weak self] event in
            guard let self, self.connectionGeneration == generation else { return }
            self.receive(event)
        }
        let transport = factory(pairing) { event in inbox.receive(event) }
        self.transport = transport
        transport.start()
    }
    public func disconnect() {
        connectionGeneration += 1; selectionGeneration += 1; controlGeneration += 1
        transport?.close(); transport = nil
        timer?.invalidate(); timer = nil
        pending.removeAll(); credentials = nil; hostControl = .local
        isConnecting = false; isConnected = false; isControlling = false; acquiring = false
        terminals = []; state = nil; selectedTerminal = nil; view = nil; lease = nil; sequence = 0
    }
    public func select(_ terminal: UInt64) {
        guard isConnected, terminals.contains(where: { $0.terminal == terminal && !$0.exited }) else { return }
        closeView()
        selectionGeneration += 1
        selectedTerminal = terminal
        var request = make("watch")
        request.terminal = terminal; request.rows = 256
        send(request, action: .watch(terminal, selectionGeneration))
    }
    public func acquire() {
        guard isConnected, !isControlling, !acquiring else { return }
        controlGeneration += 1; acquiring = true
        send(make("acquire"), action: .acquire(controlGeneration))
    }
    public func release() {
        controlGeneration += 1; acquiring = false
        guard let lease else { return }
        var request = make("release"); request.lease = lease
        self.lease = nil; sequence = 0; isControlling = false
        send(request, action: .other)
    }
    public func input(_ input: TerminalInput) {
        guard isConnected, isControlling, view != nil, let terminal = selectedTerminal, let lease else { return }
        switch input {
        case .text(let text), .paste(let text):
            guard text.utf8.count <= 16 * 1024 else { error = "Paste is limited to 16 KiB in this version."; return }
        default: break
        }
        var request = make("input"); request.terminal = terminal; request.lease = lease
        sequence += 1; request.seq = sequence; request.input = input.wirePayload
        send(request, action: .operation(lease))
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
    private func sendResize(terminal: UInt64, lease: UInt64) {
        var request = make("resize"); request.terminal = terminal; request.lease = lease
        sequence += 1; request.seq = sequence; request.setGeometry(geometry)
        send(request, action: .operation(lease))
    }
    private func closeView() {
        if let view { var request = make("unwatch"); request.view = view; send(request, action: .other) }
        view = nil; state = nil
    }
    private func make(_ type: String) -> ClientRequest { nextID += 1; return ClientRequest(id: nextID, type: type) }
    private func send(_ request: ClientRequest, action: Action) {
        guard transport != nil else { return }
        guard pending.count < 256 else { fail(.queueFull); return }
        pending[request.id] = (action, Date()); transport?.send(request)
    }
    private func fail(_ reason: ClientError) { disconnect(); error = reason.localizedDescription }
    private func tick() {
        if pending.values.contains(where: { Date().timeIntervalSince($0.1) > 10 }) { fail(.timeout); return }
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
        case .message(let message): handle(message)
        }
    }
    func handle(_ message: ServerMessage) {
        switch message {
        case .welcome(let id, let version, _):
            guard version == 2, case .hello? = pending.removeValue(forKey: id)?.0 else { fail(.protocolError); return }
            credentials = nil; isConnecting = false; isConnected = true
            timer = Timer.scheduledTimer(withTimeInterval: 3, repeats: true) { [weak self] _ in
                Task { @MainActor [weak self] in self?.tick() }
            }
            refresh()
        case .catalog(let id, let terminals, let control):
            if id != 0 { guard case .catalog? = pending.removeValue(forKey: id)?.0 else { return } }
            self.terminals = terminals
            hostControl = control
            if isControlling && (!control.mine || !control.connected || control.owner != "remote") {
                lease = nil; sequence = 0; isControlling = false
            }
            if let selectedTerminal, !terminals.contains(where: { $0.terminal == selectedTerminal && !$0.exited }) { closeView(); self.selectedTerminal = nil }
        case .watching(let id, let newView):
            guard case .watch(let terminal, let generation)? = pending.removeValue(forKey: id)?.0 else { return }
            guard terminal == selectedTerminal, generation == selectionGeneration else {
                var request = make("unwatch"); request.view = newView; send(request, action: .other); return
            }
            view = newView
            if let lease, isControlling { sendResize(terminal: terminal, lease: lease) }
        case .control(let id, let newLease):
            guard case .acquire(let generation)? = pending.removeValue(forKey: id)?.0 else { return }
            guard generation == controlGeneration else {
                var request = make("release"); request.lease = newLease; send(request, action: .other); return
            }
            lease = newLease; sequence = 0; isControlling = true; acquiring = false; error = nil
            if view != nil, let terminal = selectedTerminal { sendResize(terminal: terminal, lease: newLease) }
        case .ack(let id, let status, _):
            guard let action = pending[id]?.0 else { return }
            if status == "accepted" { return }
            pending.removeValue(forKey: id)
            if ["canceled", "partial", "failed"].contains(status), case .operation(let operationLease) = action, lease == operationLease {
                release(); error = "Input was not fully written. Take control again to continue."
            }
        case .failure(let id, _, _):
            // Host error text is not trusted UI copy and could contain terminal data.
            if let id, let action = pending.removeValue(forKey: id)?.0 {
                switch action {
                case .hello: fail(.protocolError)
                case .acquire(let generation) where generation == controlGeneration: acquiring = false; error = "Control is unavailable. Refresh and try again."
                case .operation(let failedLease) where failedLease == lease:
                    release(); error = "Control expired or the host rejected the operation."
                default: error = "The host rejected the request."
                }
            } else { fail(.protocolError) }
        case .state(let newState):
            guard newState.view == view, newState.revision > (state?.revision ?? 0) else { return }
            state = newState
        }
    }
}
