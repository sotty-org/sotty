import Foundation

/// Decides which scanned codes to act on. A scanner reports a code held in view again and again,
/// so a code already turned down is skipped, while a code that only failed to save is tried again
/// after a pause.
public struct ScanGate {
    /// How long a code whose pairing could not be saved is skipped before it is tried again.
    public static let retryDelay: TimeInterval = 2
    private var declined: String?
    private var retry: (code: String, after: Date)?
    public init() {}

    public func admits(_ code: String, now: Date = Date()) -> Bool {
        if code == declined { return false }
        if let retry, retry.code == code, now < retry.after { return false }
        return true
    }

    /// Not a Sotty pairing code, or the user chose not to use it. The most recent such code is
    /// skipped for as long as the scanner is open.
    public mutating func decline(_ code: String) {
        declined = code
        if retry?.code == code { retry = nil }
    }

    /// The pairing was valid but could not be saved. Scanning the same code again retries it.
    public mutating func retryLater(_ code: String, now: Date = Date()) {
        if declined == code { declined = nil }
        retry = (code, now.addingTimeInterval(Self.retryDelay))
    }
}
