import Foundation

public enum ClientError: Error, LocalizedError, Equatable {
    case incompatibleVersion, invalidPairing, invalidFrame, invalidState, disconnected, queueFull, timeout, tlsRejected, protocolError
    public var errorDescription: String? {
        switch self {
        case .incompatibleVersion: return "Update Kelp on your Mac and export new pairing information to use instance control."
        case .invalidPairing: return "The pairing information is invalid."
        case .invalidFrame: return "The host sent an invalid frame."
        case .invalidState: return "The host sent an invalid terminal state."
        case .disconnected: return "The connection closed. Reconnect to continue."
        case .queueFull: return "The connection could not keep up. Reconnect to continue."
        case .timeout: return "The connection timed out."
        case .tlsRejected: return "The host certificate did not match the pairing information."
        case .protocolError: return "The host sent an unexpected response."
        }
    }
}

public struct Pairing: Codable, Equatable, CustomStringConvertible {
    public let version: Int
    public let host: String
    public let port: UInt16
    public let fingerprint: String
    public let token: String
    public var description: String { "Pairing(<redacted>)" }
    public init(data: Data) throws {
        guard data.count <= 4096 else { throw ClientError.invalidPairing }
        do { self = try JSONDecoder().decode(Self.self, from: data) } catch { throw ClientError.invalidPairing }
        try validate()
    }
    public func validate() throws {
        let hex = CharacterSet(charactersIn: "0123456789abcdef")
        guard version == 2 else { throw ClientError.incompatibleVersion }
        guard port != 0, !host.isEmpty, host.utf8.count <= 253,
              !host.unicodeScalars.contains(where: { CharacterSet.whitespacesAndNewlines.contains($0) || CharacterSet.controlCharacters.contains($0) }),
              [fingerprint, token].allSatisfy({ $0.utf8.count == 64 && $0.unicodeScalars.allSatisfy(hex.contains) }) else { throw ClientError.invalidPairing }
    }
}

public struct Geometry: Equatable {
    public var cols: Int
    public var rows: Int
    public var cellWidth: Int
    public var cellHeight: Int
    public init(cols: Int, rows: Int, cellWidth: Int, cellHeight: Int) {
        self.cols = max(2, min(512, cols)); self.rows = max(1, min(min(256, 16384 / self.cols), rows))
        self.cellWidth = max(1, min(65535 / self.cols, cellWidth)); self.cellHeight = max(1, min(65535 / self.rows, cellHeight))
    }
    public static let initial = Geometry(cols: 40, rows: 24, cellWidth: 18, cellHeight: 36)
}

public struct TerminalInfo: Codable, Identifiable, Equatable {
    public var id: UInt64 { terminal }
    public let terminal: UInt64
    public let tab: UInt64
    public let title: String
    public let cwd: String?
    public let cols: Int
    public let rows: Int
    public let owner: String
    public let device: String?
    public let connected: Bool
    public let exited: Bool
}

/// Instance-wide ownership; `mine` is scoped to this authenticated connection.
public struct HostControl: Codable, Equatable {
    public let owner: String
    public let device: String?
    public let connected: Bool
    public let mine: Bool
    public static let local = HostControl(owner: "local", device: nil, connected: true, mine: false)
}

public struct Glyph: Codable, Equatable {
    public let col: Int
    public let text: String
    public let width: Int
    public let fg: UInt32
    public let bg: UInt32
    public let flags: UInt32
}
public struct TerminalCursor: Codable, Equatable {
    public let row: Int
    public let col: Int
    public let visible: Bool
}
public struct TerminalState: Codable, Equatable {
    public let view: UInt64
    public let revision: UInt64
    public let cols: Int
    public let rows: Int
    public let foreground: UInt32
    public let background: UInt32
    public let cursor: TerminalCursor
    public let lines: [[Glyph]]
    public func validate() throws {
        guard (2...2048).contains(cols), (1...1024).contains(rows), lines.count == rows,
              foreground <= 0xffffff, background <= 0xffffff,
              !cursor.visible || ((0..<rows).contains(cursor.row) && (0..<cols).contains(cursor.col)) else { throw ClientError.invalidState }
        for line in lines {
            var end = 0
            for glyph in line {
                guard glyph.col >= end, (1...2).contains(glyph.width), glyph.col <= cols - glyph.width,
                      glyph.text.utf8.count <= 4096, glyph.fg <= 0xffffff, glyph.bg <= 0xffffff, glyph.flags <= 31 else { throw ClientError.invalidState }
                end = glyph.col + glyph.width
            }
        }
    }
}

public enum TerminalInput {
    case text(String), paste(String), key(String, mods: Int), focus(Bool)
    public var wirePayload: InputPayload {
        switch self {
        case .text(let s): return InputPayload(kind: "text", text: s)
        case .paste(let s): return InputPayload(kind: "paste", text: s)
        case .key(let k, let mods): return InputPayload(kind: "key", key: k, mods: mods)
        case .focus(let f): return InputPayload(kind: "focus", focused: f)
        }
    }
}
public struct InputPayload: Encodable {
    var kind: String
    var text: String? = nil
    var key: String? = nil
    var mods: Int? = nil
    var focused: Bool? = nil
}
public struct ClientRequest: Encodable {
    public let id: UInt64
    public let type: String
    public var version: Int? = nil
    public var token: String? = nil
    public var device: String? = nil
    public var terminal: UInt64? = nil
    public var view: UInt64? = nil
    public var lease: UInt64? = nil
    public var seq: UInt64? = nil
    public var rows: Int? = nil
    public var cols: Int? = nil
    public var cell_width: Int? = nil
    public var cell_height: Int? = nil
    public var input: InputPayload? = nil
    public init(id: UInt64, type: String) { self.id = id; self.type = type }
    public mutating func setGeometry(_ size: Geometry) {
        cols = size.cols; rows = size.rows; cell_width = size.cellWidth; cell_height = size.cellHeight
    }
}

public enum ServerMessage {
    case welcome(id: UInt64, version: Int, epoch: String)
    case catalog(id: UInt64, terminals: [TerminalInfo], control: HostControl)
    case watching(id: UInt64, view: UInt64)
    case control(id: UInt64, lease: UInt64)
    case ack(id: UInt64, status: String, written: Int)
    case failure(id: UInt64?, code: String, message: String)
    case state(TerminalState)
    public static func decode(_ data: Data) throws -> Self {
        struct Envelope: Decodable {
            var type: String; var id: UInt64?; var version: Int?; var host_epoch: String?
            var control: HostControl?; var terminals: [TerminalInfo]?; var view: UInt64?; var terminal: UInt64?; var lease: UInt64?
            var status: String?; var written: Int?; var code: String?; var message: String?
        }
        let decoder = JSONDecoder()
        let e = try decoder.decode(Envelope.self, from: data)
        switch e.type {
        case "welcome": guard let id = e.id, let version = e.version, let epoch = e.host_epoch, epoch.utf8.count <= 128 else { throw ClientError.protocolError }; return .welcome(id: id, version: version, epoch: epoch)
        case "catalog": guard let id = e.id, let terminals = e.terminals, let control = e.control, ["local", "remote", "unowned"].contains(control.owner), terminals.count <= 4096 else { throw ClientError.protocolError }; return .catalog(id: id, terminals: terminals, control: control)
        case "watching": guard let id = e.id, let view = e.view else { throw ClientError.protocolError }; return .watching(id: id, view: view)
        case "control": guard let id = e.id, let lease = e.lease else { throw ClientError.protocolError }; return .control(id: id, lease: lease)
        case "ack": guard let id = e.id, let status = e.status else { throw ClientError.protocolError }; return .ack(id: id, status: status, written: e.written ?? 0)
        case "error": return .failure(id: e.id, code: e.code ?? "error", message: e.message ?? "The host rejected the request.")
        case "state": let state = try decoder.decode(TerminalState.self, from: data); try state.validate(); return .state(state)
        default: throw ClientError.protocolError
        }
    }
}

public struct FrameDecoder {
    public static let maximum = 4 * 1024 * 1024
    private var buffer = Data()
    public init() {}
    public mutating func append(_ bytes: Data) throws -> [Data] {
        guard buffer.count + bytes.count <= Self.maximum + 4 + 65536 else { throw ClientError.invalidFrame }
        buffer.append(bytes)
        var frames: [Data] = []
        while buffer.count >= 4 {
            let count = buffer.prefix(4).reduce(0) { ($0 << 8) | Int($1) }
            guard count > 0 && count <= Self.maximum else { throw ClientError.invalidFrame }
            guard buffer.count >= count + 4 else { break }
            frames.append(Data(buffer.dropFirst(4).prefix(count)))
            buffer.removeFirst(count + 4)
        }
        return frames
    }
    public static func encode(_ request: ClientRequest) throws -> Data {
        let bytes = try JSONEncoder().encode(request)
        guard !bytes.isEmpty && bytes.count <= maximum else { throw ClientError.invalidFrame }
        var length = UInt32(bytes.count).bigEndian
        var data = withUnsafeBytes(of: &length) { Data($0) }
        data.append(bytes)
        return data
    }
}
