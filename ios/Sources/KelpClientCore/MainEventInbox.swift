import Foundation

/// Bound the queue between the network and UI. Complete frames are independent, so only the newest pending state per view is needed.
final class MainEventInbox: @unchecked Sendable {
    private let lock = NSLock()
    private var reliable: [TLSTransport.Event] = []
    private var states: [UInt64: TerminalState] = [:]
    private var scheduled = false
    private var failed = false
    private let deliver: @MainActor (TLSTransport.Event) -> Void
    init(deliver: @escaping @MainActor (TLSTransport.Event) -> Void) { self.deliver = deliver }
    func receive(_ event: TLSTransport.Event) {
        lock.lock()
        guard !failed else { lock.unlock(); return }
        if case .message(.state(let state)) = event {
            if states[state.view] != nil || states.count < 8 { states[state.view] = state }
            else { overflow() }
        } else if reliable.count < 64 {
            reliable.append(event)
            if case .closed = event { states.removeAll(); failed = true }
        } else { overflow() }
        let needsSchedule = !scheduled
        scheduled = true
        lock.unlock()
        if needsSchedule { DispatchQueue.main.async { self.drain() } }
    }
    private func overflow() { reliable = [.closed(.queueFull)]; states.removeAll(); failed = true }
    @MainActor private func drain() {
        lock.lock()
        let events = reliable
        let snapshots = states.values.sorted { $0.view < $1.view }
        reliable.removeAll(keepingCapacity: true); states.removeAll(keepingCapacity: true); scheduled = false
        lock.unlock()
        for event in events { deliver(event) }
        for state in snapshots { deliver(.message(.state(state))) }
    }
}
