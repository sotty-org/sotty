import Foundation

/// What the connection code did, kept in memory for this run so the user can send it from
/// Settings. Lines carry no token or fingerprint. The timeout message shows the last dial.
public final class DiagnosticLog: @unchecked Sendable {
    public static let shared = DiagnosticLog()
    private static let capacity = 500
    private let lock = NSLock()
    private var lines: [String] = []
    /// Index in `lines` where the last dial began.
    private var dialStart = 0
    private let clock: DateFormatter = {
        let formatter = DateFormatter()
        formatter.dateFormat = "HH:mm:ss.SSS"
        return formatter
    }()

    func beginDial(_ line: String) { append(line, dial: true) }
    func add(_ line: String) { append(line, dial: false) }

    private func append(_ line: String, dial: Bool) {
        lock.lock(); defer { lock.unlock() }
        if lines.count >= Self.capacity {
            let drop = lines.count - Self.capacity + 1
            lines.removeFirst(drop); dialStart = max(0, dialStart - drop)
        }
        if dial { dialStart = lines.count }
        lines.append("\(clock.string(from: Date())) \(line)")
    }

    public var lastDial: String { lock.lock(); defer { lock.unlock() }; return lines[dialStart...].joined(separator: "\n") }
    public var text: String { lock.lock(); defer { lock.unlock() }; return lines.joined(separator: "\n") }
}
