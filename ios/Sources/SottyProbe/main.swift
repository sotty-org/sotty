import Foundation
import SottyClientCore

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
    private let sampleCount: Int?
    private let runID = String(UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(20))
    private var activeMarker: String?
    private var samples: [Double] = []
    private var inputSequence: UInt64 = 0
    private var lastRenew = DispatchTime.now()
    private let fontMode: Bool
    private var fontSession: FontDownloadSession?
    private var fontDirectory: URL?
    private var fontStart: DispatchTime?
    private var fontChunks = 0
    private var fontReport: [String: Any] = [:]
    init(pairing: Pairing, marker: String?, sampleCount: Int?, font: Bool = false) {
        self.pairing = pairing; self.marker = marker; self.sampleCount = sampleCount; self.fontMode = font
    }
    func run() -> Bool {
        transport = TLSTransport(pairing: pairing) { [weak self] event in self?.receive(event) }
        transport?.start()
        if done.wait(timeout: .now() + (sampleCount == nil && !fontMode ? 20 : 300)) == .timedOut { transport?.close(); print("{\"ok\":false,\"reason\":\"timeout\"}"); return false }
        return passed
    }
    private func request(_ type: String) -> ClientRequest { next += 1; return ClientRequest(id: next, type: type) }
    private func finish(_ success: Bool, reason: String) {
        guard !finished else { return }; finished = true; passed = success
        let elapsed = observedMS
        var report: [String: Any] = ["ok": success, "reason": reason]
        if let sampleCount {
            report["samples"] = samples.count
            report["requested_samples"] = sampleCount
            report["measurement"] = "input_enqueue_to_decoded_state_loopback"
            report["percentile_method"] = "nearest_rank"
            if !samples.isEmpty {
                let sorted = samples.sorted()
                for (name, percentile) in [("p50_ms", 0.50), ("p95_ms", 0.95), ("p99_ms", 0.99)] {
                    report[name] = sorted[max(0, Int(ceil(percentile * Double(sorted.count))) - 1)]
                }
            }
        } else if fontMode {
            report.merge(fontReport) { _, new in new }
        } else if let elapsed { report["input_to_state_ms"] = elapsed }
        if let data = try? JSONSerialization.data(withJSONObject: report, options: [.sortedKeys]), let text = String(data: data, encoding: .utf8) { print(text) }
        fontSession?.discard()
        if let fontDirectory { try? FileManager.default.removeItem(at: fontDirectory) }
        transport?.close(); done.signal()
    }
    /// Downloads the first symbols font chunk by chunk and verifies its SHA-256, like the app does.
    private func startFont(_ catalog: HostCatalog) {
        guard let font = catalog.fonts.first(where: { $0.roles.contains(.symbols) }) else { finish(false, reason: "no_symbols_font"); return }
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("sotty-probe-font-\(UUID().uuidString)")
        fontDirectory = directory
        do { fontSession = try FontDownloadSession(info: font, directory: directory, resume: false) } catch { finish(false, reason: "font_io"); return }
        fontReport = ["bytes": font.bytes, "format": font.format]
        fontStart = .now()
        requestFontChunk()
    }
    private func requestFontChunk() {
        guard let fontSession else { return }
        var request = request("font"); request.font = fontSession.info.font; request.offset = fontSession.nextOffset
        transport?.send(request)
    }
    private func receiveFontChunk(_ chunk: FontChunk) {
        guard let session = fontSession, let fontStart else { return }
        fontChunks += 1
        do {
            guard try session.accept(chunk) else { requestFontChunk(); return }
            _ = try session.finish()
            let ms = Double(DispatchTime.now().uptimeNanoseconds - fontStart.uptimeNanoseconds) / 1e6
            fontReport["chunks"] = fontChunks
            fontReport["download_ms"] = (ms * 10).rounded() / 10
            fontReport["sha256"] = "verified"
            fontSession = nil
            finish(true, reason: "font_downloaded_and_verified")
        } catch FontDownloadError.checksumMismatch {
            fontSession = nil; finish(false, reason: "font_checksum_mismatch")
        } catch FontDownloadError.unreadable {
            fontSession = nil; finish(false, reason: "font_unreadable")
        } catch { finish(false, reason: "font_invalid_chunk") }
    }
    private func sendInput() {
        guard let selected, let lease else { return }
        inputSequence += 1
        activeMarker = sampleCount == nil ? marker : "KLP_\(runID)_\(inputSequence)"
        guard let activeMarker else { return }
        var input = request("input"); input.terminal = selected; input.lease = lease; input.seq = inputSequence
        // Each short unique marker starts on a fresh line. Newline completes the shell
        // input so the finite terminal input buffer cannot fill during long runs.
        input.input = TerminalInput.text(sampleCount == nil ? activeMarker : "\r\n\(activeMarker)\r\n").wirePayload
        start = .now(); transport?.send(input)
    }
    private func receive(_ event: TLSTransport.Event) {
        let receivedAt = DispatchTime.now()
        guard !finished else { return }
        switch event {
        case .ready:
            var hello = request("hello"); hello.version = 2; hello.token = pairing.token; hello.device = "Swift Probe"; transport?.send(hello)
        case .closed: finish(false, reason: "connection_closed")
        case .message(let message):
            switch message {
            case .welcome(_, let version, _):
                guard version == 2 else { finish(false, reason: "version"); return }; transport?.send(request("catalog"))
            case .catalog(_, let catalog):
                if fontMode { if fontStart == nil { startFont(catalog) }; return }
                guard selected == nil else { return }
                guard let terminal = catalog.terminals.first(where: { !$0.exited }) else { finish(false, reason: "no_terminal"); return }
                selected = terminal.terminal
                var watch = request("watch"); watch.terminal = terminal.terminal; watch.rows = 24; transport?.send(watch)
            case .watching(_, let view): self.view = view
            case .state(let state):
                guard state.view == view else { return }
                if marker == nil && sampleCount == nil { finish(true, reason: "authenticated_catalog_and_state"); return }
                if !wrote, lease == nil {
                    wrote = true
                    transport?.send(request("acquire"))
                } else if let activeMarker, let start, releaseID == nil {
                    let lines = state.lines.map { $0.map(\.text).joined() }
                    let matched = sampleCount == nil ? lines.joined().contains(activeMarker) : lines.contains(where: { $0.contains(activeMarker) })
                    guard matched else { return }
                    observedMS = Double(receivedAt.uptimeNanoseconds - start.uptimeNanoseconds) / 1e6
                    if let sampleCount {
                        samples.append(observedMS!)
                        if samples.count < sampleCount {
                            let now = DispatchTime.now()
                            if now.uptimeNanoseconds - lastRenew.uptimeNanoseconds >= 3_000_000_000 {
                                var renew = request("renew"); renew.lease = lease
                                transport?.send(renew); lastRenew = now
                            }
                            sendInput(); return
                        }
                    }
                    var release = request("release"); release.lease = lease
                    releaseID = release.id; transport?.send(release)
                }
            case .control(_, let lease):
                self.lease = lease
                lastRenew = .now()
                inputSequence += 1
                var resize = request("resize"); resize.terminal = selected; resize.lease = lease
                resize.seq = inputSequence; resize.setGeometry(.initial); transport?.send(resize)
                sendInput()
            case .failure(_, let code, _):
                // Error codes are fixed protocol strings; keep only their expected characters.
                let safe = String(code.unicodeScalars.filter { CharacterSet.lowercaseLetters.contains($0) || $0 == "_" }.prefix(32).map(Character.init))
                finish(false, reason: fontMode ? "font_error_\(safe)" : "host_error")
            case .fontChunk(_, let chunk): receiveFontChunk(chunk)
            case .tabOpened, .tabClosed: break // the probe never opens or closes tabs
            case .ack(let id, let status, _):
                if id == releaseID && status == "ok" { finish(true, reason: sampleCount == nil ? "input_echoed_and_control_released" : "samples_collected_and_control_released") }
            }
        }
    }
}

do {
    let arguments = CommandLine.arguments
    guard arguments.count == 2 || (arguments.count == 3 && arguments[2] == "--font") || (arguments.count == 4 && ["--input", "--samples"].contains(arguments[2])) else {
        fputs("usage: sotty-probe pairing.json [--input marker | --samples 1...1000 | --font]\n", stderr); exit(2)
    }
    let marker = arguments.count == 4 && arguments[2] == "--input" ? arguments[3] : nil
    var sampleCount: Int?
    if arguments.count == 4 && arguments[2] == "--samples" {
        guard let count = Int(arguments[3]), (1...1000).contains(count) else {
            fputs("samples must be an integer in 1...1000\n", stderr); exit(2)
        }
        sampleCount = count
    }
    let pairing = try Pairing(data: Data(contentsOf: URL(fileURLWithPath: arguments[1])))
    guard marker?.utf8.count ?? 0 <= 1024 else { throw ClientError.invalidFrame }
    let probe = Probe(pairing: pairing, marker: marker, sampleCount: sampleCount, font: arguments.count == 3)
    let success = withExtendedLifetime(probe) { probe.run() }
    exit(success ? 0 : 1)
} catch { fputs("Pairing could not be loaded.\n", stderr); exit(2) }
