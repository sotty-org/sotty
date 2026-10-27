import Foundation
import KelpClientCore

final class Probe {
    private var transport: TLSTransport?
    private let done = DispatchSemaphore(value: 0)
    private var finished = false
    private var passed = false
    private var next: UInt64 = 0
    private var selected: UInt64?
    private var view: UInt64?
    private var lease: UInt64?
    private var wrote = false
    private var start: DispatchTime?
    private var observedMS: Double?
    private var releaseID: UInt64?
    private let pairing: Pairing
    private let marker: String?
    init(pairing: Pairing, marker: String?) { self.pairing = pairing; self.marker = marker }
    func run() -> Bool {
        transport = TLSTransport(pairing: pairing) { [weak self] event in self?.receive(event) }
        transport?.start()
        if done.wait(timeout: .now() + 20) == .timedOut { transport?.close(); print("{\"ok\":false,\"reason\":\"timeout\"}"); return false }
        return passed
    }
    private func request(_ type: String) -> ClientRequest { next += 1; return ClientRequest(id: next, type: type) }
    private func finish(_ success: Bool, reason: String) {
        guard !finished else { return }; finished = true; passed = success
        let elapsed = observedMS
        var report: [String: Any] = ["ok": success, "reason": reason]
        if let elapsed { report["input_to_state_ms"] = elapsed }
        if let data = try? JSONSerialization.data(withJSONObject: report, options: [.sortedKeys]), let text = String(data: data, encoding: .utf8) { print(text) }
        transport?.close(); done.signal()
    }
    private func receive(_ event: TLSTransport.Event) {
        guard !finished else { return }
        switch event {
        case .ready:
            var hello = request("hello"); hello.version = 1; hello.token = pairing.token; hello.device = "Swift Probe"; transport?.send(hello)
        case .closed: finish(false, reason: "connection_closed")
        case .message(let message):
            switch message {
            case .welcome(_, let version, _):
                guard version == 1 else { finish(false, reason: "version"); return }; transport?.send(request("catalog"))
            case .catalog(_, let terminals):
                guard let terminal = terminals.first(where: { !$0.exited }) else { finish(false, reason: "no_terminal"); return }
                selected = terminal.terminal
                var watch = request("watch"); watch.terminal = terminal.terminal; watch.rows = 24; transport?.send(watch)
            case .watching(_, let view): self.view = view
            case .state(let state):
                guard state.view == view else { return }
                if marker == nil { finish(true, reason: "authenticated_catalog_and_state"); return }
                if !wrote, lease == nil {
                    wrote = true
                    var acquire = request("acquire"); acquire.view = view; acquire.setGeometry(.initial); transport?.send(acquire)
                } else if let marker, let start, releaseID == nil, state.lines.map({ $0.map(\.text).joined() }).joined().contains(marker) {
                    observedMS = Double(DispatchTime.now().uptimeNanoseconds - start.uptimeNanoseconds) / 1e6
                    var release = request("release"); release.terminal = selected; release.lease = lease
                    releaseID = release.id; transport?.send(release)
                }
            case .control(_, let terminal, let lease):
                self.lease = lease
                guard let marker else { return }
                var input = request("input"); input.terminal = terminal; input.lease = lease; input.seq = 1
                input.input = TerminalInput.text(marker).wirePayload
                start = .now(); transport?.send(input)
            case .failure: finish(false, reason: "host_error")
            case .ack(let id, let status, _):
                if id == releaseID && status == "ok" { finish(true, reason: "input_echoed_and_control_released") }
            }
        }
    }
}

do {
    let arguments = CommandLine.arguments
    guard arguments.count == 2 || (arguments.count == 4 && arguments[2] == "--input") else {
        fputs("usage: kelp-probe pairing.json [--input marker]\n", stderr); exit(2)
    }
    let pairing = try Pairing(data: Data(contentsOf: URL(fileURLWithPath: arguments[1])))
    let marker = arguments.count == 4 ? arguments[3] : nil
    guard marker?.utf8.count ?? 0 <= 1024 else { throw ClientError.invalidFrame }
    let probe = Probe(pairing: pairing, marker: marker)
    let success = withExtendedLifetime(probe) { probe.run() }
    exit(success ? 0 : 1)
} catch { fputs("Pairing could not be loaded.\n", stderr); exit(2) }
