import Foundation

public enum ClientError: Error, LocalizedError, Equatable {
    case incompatibleVersion, invalidPairing, invalidFrame, invalidState, disconnected, queueFull, timeout, tlsRejected, protocolError
    public var errorDescription: String? {
        switch self {
        case .incompatibleVersion: return "Update Sotty on your Mac and export new pairing information to use instance control."
        case .invalidPairing: return "The pairing information is invalid."
        case .invalidFrame: return "The host sent an invalid frame."
        case .invalidState: return "The host sent an invalid terminal state."
        case .disconnected: return "The connection closed. Reconnect to continue."
        case .queueFull: return "The connection could not keep up. Reconnect to continue."
        case .timeout: return "The connection timed out.\n" + DiagnosticLog.shared.lastDial
        case .tlsRejected: return "This Mac's pairing code has changed. Scan the new code to reconnect."
        case .protocolError: return "The host sent an unexpected response."
        }
    }
}

public struct Pairing: Codable, Equatable, CustomStringConvertible, CustomReflectable {
    public let version: Int
    public let host: String
    public let port: UInt16
    public let fingerprint: String
    public let token: String
    /// Other addresses of the same Mac, tried in order when `host` cannot be reached. On a local
    /// network `host` is the Mac's `.local` name and these are its IP addresses, primary interface
    /// first; older Macs and Tailscale pairings leave it out.
    public let addresses: [String]?
    public var description: String { "Pairing(<redacted>)" }
    /// `dump` and debugger summaries go through the mirror; keep the token out of them too.
    public var customMirror: Mirror {
        Mirror(self, children: ["version": version, "host": host, "port": port, "addresses": addresses as Any, "fingerprint": fingerprint,
                                "token": "<redacted>"], displayStyle: .struct)
    }
    init(version: Int, host: String, port: UInt16, fingerprint: String, token: String, addresses: [String]?) {
        self.version = version; self.host = host; self.port = port
        self.fingerprint = fingerprint; self.token = token; self.addresses = addresses
    }
    public init(data: Data) throws {
        guard data.count <= 4096 else { throw ClientError.invalidPairing }
        do { self = try JSONDecoder().decode(Self.self, from: data) } catch { throw ClientError.invalidPairing }
        try validate()
    }
    /// Pairing information as text: pasted, or the payload of the QR code Sotty shows on the Mac.
    /// Both carry the same JSON.
    public init(text: String) throws {
        try self.init(data: Data(text.trimmingCharacters(in: .whitespacesAndNewlines).utf8))
    }
    public func validate() throws {
        let hex = CharacterSet(charactersIn: "0123456789abcdef")
        guard version == 2 else { throw ClientError.incompatibleVersion }
        guard port != 0, Self.isAddress(host), (addresses ?? []).count <= 16, (addresses ?? []).allSatisfy(Self.isAddress),
              [fingerprint, token].allSatisfy({ $0.utf8.count == 64 && $0.unicodeScalars.allSatisfy(hex.contains) }) else { throw ClientError.invalidPairing }
    }
    private static func isAddress(_ name: String) -> Bool {
        !name.isEmpty && name.utf8.count <= 253
            && !name.unicodeScalars.contains(where: { CharacterSet.whitespacesAndNewlines.contains($0) || CharacterSet.controlCharacters.contains($0) })
    }

    /// This pairing at the addresses the Mac reported on connecting (`reach`: host, then the
    /// others), or nil when they are the same or not a valid pairing. The address this phone
    /// actually reached the Mac at (`reached`) is kept first among the others when the Mac did not
    /// list it: the Mac cannot see a relay or forwarded address, and dropping it would strand a
    /// working pairing.
    public func moved(to reach: [String], keeping reached: String? = nil) -> Pairing? {
        guard let host = reach.first else { return nil }
        let kept = reached.flatMap { r in reach.contains { $0.lowercased() == r.lowercased() } ? nil : r }
        let others = Array(((kept.map { [$0] } ?? []) + reach.dropFirst()).prefix(16))
        let addresses = others.isEmpty ? nil : others
        guard host != self.host || addresses != self.addresses else { return nil }
        let moved = Pairing(version: version, host: host, port: port, fingerprint: fingerprint, token: token, addresses: addresses)
        return (try? moved.validate()) != nil ? moved : nil
    }

    /// At most this many of `addresses` are tried after `host`, so at most five addresses per
    /// connection. Each one that cannot be reached costs up to `DialTiming.attempt` (3 s), which
    /// puts the worst case at about 15 s.
    public static let fallbackLimit = 4

    /// The addresses to try, in order: the one that last worked (when it still belongs to this
    /// pairing), then `host`, then up to `fallbackLimit` distinct `addresses`; no repeats, at most
    /// `fallbackLimit + 1` in all.
    public func dialOrder(preferring reached: String? = nil) -> [String] {
        func distinct(_ list: [String]) -> [String] {
            var seen: [String] = []
            for address in list where !seen.contains(where: { $0.lowercased() == address.lowercased() }) { seen.append(address) }
            return seen
        }
        let own = distinct([host] + (addresses ?? []))
        let first = Array(own.prefix(Self.fallbackLimit + 1))
        let lead = own.contains(where: { $0.lowercased() == reached?.lowercased() }) ? [reached!] : []
        return Array(distinct(lead + first).prefix(Self.fallbackLimit + 1))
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

public struct TerminalInfo: Decodable, Identifiable, Equatable {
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
    /// Normalized pane rectangle inside its tab. Nil when the host omits it or sends an invalid one.
    public let rect: PaneRect?
    public let status: PaneStatus?
    public init(terminal: UInt64, tab: UInt64, title: String, cwd: String?, cols: Int, rows: Int, owner: String, device: String?,
                connected: Bool, exited: Bool, rect: PaneRect? = nil, status: PaneStatus? = nil) {
        self.terminal = terminal; self.tab = tab; self.title = title; self.cwd = cwd; self.cols = cols; self.rows = rows
        self.owner = owner; self.device = device; self.connected = connected; self.exited = exited; self.rect = rect; self.status = status
    }
    private enum CodingKeys: String, CodingKey { case terminal, tab, title, cwd, cols, rows, owner, device, connected, exited, rect, status }
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        terminal = try c.decode(UInt64.self, forKey: .terminal); tab = try c.decode(UInt64.self, forKey: .tab)
        title = try c.decode(String.self, forKey: .title); cwd = try c.decodeIfPresent(String.self, forKey: .cwd)
        cols = try c.decode(Int.self, forKey: .cols); rows = try c.decode(Int.self, forKey: .rows)
        owner = try c.decode(String.self, forKey: .owner); device = try c.decodeIfPresent(String.self, forKey: .device)
        connected = try c.decode(Bool.self, forKey: .connected); exited = try c.decode(Bool.self, forKey: .exited)
        // Optional v2 extension fields: an older host omits them, a malformed value falls back to local layout.
        rect = (try? c.decodeIfPresent([Double].self, forKey: .rect)).flatMap(PaneRect.init(array:))
        status = PaneStatus(wire: try? c.decodeIfPresent(String.self, forKey: .status))
    }
}

/// Agent or command state reported by the host. Unknown values are ignored so the host can add more.
public enum PaneStatus: String, Equatable, CaseIterable {
    case working, blocked, done, doneSeen = "done_seen", error, bell
    init?(wire: String?) {
        guard let wire else { return nil }
        self.init(rawValue: wire)
    }
    /// Most urgent first; used when a tab summary has to be derived from its panes.
    public var urgency: Int {
        switch self {
        case .blocked: return 5
        case .error: return 4
        case .bell: return 3
        case .working: return 2
        case .done: return 1
        case .doneSeen: return 0
        }
    }
}

public struct PaneRect: Equatable {
    public let x: Double, y: Double, width: Double, height: Double
    public init(x: Double, y: Double, width: Double, height: Double) { self.x = x; self.y = y; self.width = width; self.height = height }
    public static let full = PaneRect(x: 0, y: 0, width: 1, height: 1)
    /// Accepts `[x, y, w, h]` inside the unit square, allowing the host's 4-decimal rounding.
    public init?(array: [Double]) {
        guard array.count == 4, array.allSatisfy(\.isFinite) else { return nil }
        let (x, y, w, h) = (array[0], array[1], array[2], array[3])
        let slack = 0.0002
        guard x >= 0, y >= 0, w > 0, h > 0, x + w <= 1 + slack, y + h <= 1 + slack else { return nil }
        self.init(x: x, y: y, width: w, height: h)
    }
    public func overlaps(_ other: PaneRect) -> Bool {
        let w = min(x + width, other.x + other.width) - max(x, other.x)
        let h = min(y + height, other.y + other.height) - max(y, other.y)
        return w > 0.001 && h > 0.001
    }
}

public struct TabGroupInfo: Decodable, Equatable {
    public let key: String
    public let title: String
    public init(key: String, title: String) { self.key = key; self.title = title }
}

/// One tab in a Mac window, from the optional `tabs` catalog array.
public struct TabInfo: Decodable, Equatable, Identifiable {
    public var id: UInt64 { tab }
    public let tab: UInt64
    public let window: UInt64
    public let windowIndex: Int
    public let index: Int
    public let active: Bool
    public let title: String
    public let group: TabGroupInfo?
    public let focused: UInt64?
    public let status: PaneStatus?
    public let bypass: Bool
    public init(tab: UInt64, window: UInt64, windowIndex: Int, index: Int, active: Bool = false, title: String,
                group: TabGroupInfo? = nil, focused: UInt64? = nil, status: PaneStatus? = nil, bypass: Bool = false) {
        self.tab = tab; self.window = window; self.windowIndex = windowIndex; self.index = index; self.active = active
        self.title = title; self.group = group; self.focused = focused; self.status = status; self.bypass = bypass
    }
    private enum CodingKeys: String, CodingKey { case tab, window, window_index, index, active, title, group, focused, status, bypass }
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        tab = try c.decode(UInt64.self, forKey: .tab); window = try c.decode(UInt64.self, forKey: .window)
        windowIndex = try c.decode(Int.self, forKey: .window_index); index = try c.decode(Int.self, forKey: .index)
        active = (try? c.decodeIfPresent(Bool.self, forKey: .active)) ?? false
        title = try c.decode(String.self, forKey: .title)
        group = try? c.decodeIfPresent(TabGroupInfo.self, forKey: .group)
        focused = try? c.decodeIfPresent(UInt64.self, forKey: .focused)
        status = PaneStatus(wire: try? c.decodeIfPresent(String.self, forKey: .status))
        bypass = (try? c.decodeIfPresent(Bool.self, forKey: .bypass)) ?? false
    }
}

public struct FontRole: OptionSet, Hashable {
    public let rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }
    public static let primary = Self(rawValue: 1)
    public static let symbols = Self(rawValue: 2)
}

/// A font file the host offers for download. `font` is the SHA-256 of the file and its cache key.
public struct HostFont: Codable, Equatable, Identifiable {
    public var id: String { font }
    public let font: String
    public let family: String
    public let style: String
    public let roleNames: [String]
    public let bytes: UInt64
    public let format: String
    public var roles: FontRole {
        var r: FontRole = []
        if roleNames.contains("primary") { r.insert(.primary) }
        if roleNames.contains("symbols") { r.insert(.symbols) }
        return r
    }
    public static let maximumBytes: UInt64 = 64 * 1024 * 1024
    public init(font: String, family: String, style: String, roles: [String], bytes: UInt64, format: String) {
        self.font = font; self.family = family; self.style = style; self.roleNames = roles; self.bytes = bytes; self.format = format
    }
    private enum CodingKeys: String, CodingKey { case font, family, style, roleNames = "roles", bytes, format }
    public var isValid: Bool {
        font.utf8.count == 64 && font.unicodeScalars.allSatisfy { "0123456789abcdef".unicodeScalars.contains($0) }
            && (1...Self.maximumBytes).contains(bytes) && ["ttf", "otf", "ttc"].contains(format)
            && family.utf8.count <= 256 && style.utf8.count <= 256 && !roles.isEmpty
    }
}

/// A folder the host can open a new tab in, from the optional `folders` catalog array. `key` is
/// opaque and is the only thing sent back; `path` is for display only. The last folder is always
/// the Mac's home folder, whose key is either "home" or, when a tab's folder group is the home
/// folder, that group's key; so the key can change from one catalog to the next.
public struct HostFolder: Decodable, Equatable, Identifiable {
    public var id: String { key }
    public let key: String
    public let title: String
    public let path: String
    public init(key: String, title: String, path: String) { self.key = key; self.title = title; self.path = path }
    public static let limit = 32
    var isValid: Bool {
        (1...1024).contains(key.utf8.count) && title.utf8.count <= 256 && path.utf8.count <= 4096
            && !key.unicodeScalars.contains(where: CharacterSet.controlCharacters.contains)
    }
}

/// Everything a catalog carries. `tabs` is nil when the host predates the tab structure extension;
/// `folders` is nil when it cannot open or close tabs.
public struct HostCatalog: Equatable {
    public var terminals: [TerminalInfo]
    public var control: HostControl
    public var tabs: [TabInfo]?
    public var fonts: [HostFont]
    public var folders: [HostFolder]?
    /// The Mac's home folder: the last of `folders`.
    public var homeFolder: HostFolder? { folders?.last }
    public init(terminals: [TerminalInfo] = [], control: HostControl = .local, tabs: [TabInfo]? = nil, fonts: [HostFont] = [],
                folders: [HostFolder]? = nil) {
        self.terminals = terminals; self.control = control; self.tabs = tabs; self.fonts = fonts; self.folders = folders
    }
    public static let empty = HostCatalog()
}

public struct FontChunk: Equatable {
    public let font: String
    public let offset: UInt64
    public let total: UInt64
    public let data: Data
    public init(font: String, offset: UInt64, total: UInt64, data: Data) { self.font = font; self.offset = offset; self.total = total; self.data = data }
    public static let maximumBytes = 64 * 1024
    public var isLast: Bool { offset + UInt64(data.count) == total }
}

/// Drops elements that do not decode instead of failing the whole array.
struct Lossy<T: Decodable>: Decodable {
    let value: T?
    init(from decoder: Decoder) throws { value = try? T(from: decoder) }
}

/// Instance-wide ownership; `mine` is scoped to this authenticated connection.
public struct HostControl: Codable, Equatable {
    public init(owner: String, device: String?, connected: Bool, mine: Bool) { self.owner = owner; self.device = device; self.connected = connected; self.mine = mine }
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
    /// `wheel`: `lines` positive scrolls back, at the cell under the finger. The host turns it into
    /// what the program asked for (mouse wheel or arrow keys).
    case text(String), paste(String), key(String, mods: Int), focus(Bool), wheel(lines: Int, col: Int, row: Int)
    public var wirePayload: InputPayload {
        switch self {
        case .text(let s): return InputPayload(kind: "text", text: s)
        case .paste(let s): return InputPayload(kind: "paste", text: s)
        case .key(let k, let mods): return InputPayload(kind: "key", key: k, mods: mods)
        case .focus(let f): return InputPayload(kind: "focus", focused: f)
        case .wheel(let lines, let col, let row): return InputPayload(kind: "wheel", lines: lines, col: col, row: row)
        }
    }
}
extension TerminalInput {
    /// This input followed by `next` as one, when they can be sent as one: text after text (up to
    /// the 16 KiB a request carries), or wheel steps in the same direction at the same cell.
    func merged(with next: TerminalInput) -> TerminalInput? {
        switch (self, next) {
        case (.text(let a), .text(let b)) where a.utf8.count + b.utf8.count <= 16 * 1024: return .text(a + b)
        case (.wheel(let a, let col, let row), .wheel(let b, let col2, let row2)) where col == col2 && row == row2 && (a > 0) == (b > 0):
            return .wheel(lines: a + b, col: col, row: row)
        default: return nil
        }
    }
    var byteCount: Int {
        switch self {
        case .text(let s), .paste(let s): return s.utf8.count
        default: return 16
        }
    }
}
public struct InputPayload: Encodable {
    var kind: String
    var text: String? = nil
    var key: String? = nil
    var mods: Int? = nil
    var focused: Bool? = nil
    var lines: Int? = nil
    var col: Int? = nil
    var row: Int? = nil
}

/// One step of a replica stream. `seq` is the stream position the frame starts at; a frame that
/// does not start where the replica is means the stream must be subscribed again.
public enum MirrorFrame: Equatable {
    /// The host's terminal exported; replaces the replica. Cell pixels are the host's.
    case snapshot(seq: UInt64, data: Data, cellWidth: Int, cellHeight: Int)
    case output(seq: UInt64, data: Data)
    case resize(seq: UInt64, cols: Int, rows: Int, cellWidth: Int, cellHeight: Int)
    /// The host's state when the stream reaches `seq`; a replica there that disagrees starts over.
    case digest(seq: UInt64, value: UInt64)
    fileprivate struct Wire: Decodable {
        var kind: String; var seq: UInt64; var data: String?; var value: String?
        var cols: Int?; var rows: Int?; var cell_width: Int?; var cell_height: Int?
    }
    fileprivate init(_ w: Wire) throws {
        let cells = (w.cell_width ?? 0, w.cell_height ?? 0)
        switch (w.kind, w.data.flatMap { Data(base64Encoded: $0) }) {
        case ("snapshot", let data?): self = .snapshot(seq: w.seq, data: data, cellWidth: cells.0, cellHeight: cells.1)
        case ("output", let data?): self = .output(seq: w.seq, data: data)
        case ("resize", _):
            guard let cols = w.cols, let rows = w.rows, (1...4096).contains(cols), (1...4096).contains(rows) else { throw ClientError.protocolError }
            self = .resize(seq: w.seq, cols: cols, rows: rows, cellWidth: cells.0, cellHeight: cells.1)
        case ("digest", _):
            guard let value = w.value.flatMap({ UInt64($0, radix: 16) }) else { throw ClientError.protocolError }
            self = .digest(seq: w.seq, value: value)
        default: throw ClientError.protocolError
        }
    }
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
    public var font: String? = nil
    public var offset: UInt64? = nil
    public var folder: String? = nil
    /// Set only on `new_tab`, where `.any` is sent as an explicit null.
    public var window: WindowChoice? = nil
    public var tab: UInt64? = nil
    /// `mirror`: the parser version the replica speaks, and where it can continue from.
    public var replica: String? = nil
    public var from: UInt64? = nil
    public init(id: UInt64, type: String) { self.id = id; self.type = type }
    public mutating func setGeometry(_ size: Geometry) {
        cols = size.cols; rows = size.rows; cell_width = size.cellWidth; cell_height = size.cellHeight
    }
}

/// The window a new tab opens in: a `tabs[].window` ID, or the host's choice (null on the wire).
public enum WindowChoice: Encodable, Equatable {
    case any, window(UInt64)
    public init(_ window: UInt64?) { self = window.map(Self.window) ?? .any }
    public var id: UInt64? { if case .window(let id) = self { return id } else { return nil } }
    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .any: try c.encodeNil()
        case .window(let id): try c.encode(id)
        }
    }
}

public enum ServerMessage {
    /// `reach` is the Mac's current pairing address list (host first), sent by newer Macs.
    case welcome(id: UInt64, version: Int, epoch: String, reach: [String]? = nil)
    case catalog(id: UInt64, catalog: HostCatalog)
    case watching(id: UInt64, view: UInt64)
    case control(id: UInt64, lease: UInt64)
    case ack(id: UInt64, status: String, written: Int)
    case failure(id: UInt64?, code: String, message: String)
    case state(TerminalState)
    case fontChunk(id: UInt64, chunk: FontChunk)
    case tabOpened(id: UInt64, tab: UInt64, terminal: UInt64)
    case tabClosed(id: UInt64, tab: UInt64)
    case mirror(view: UInt64, frames: [MirrorFrame])
    public static func decode(_ data: Data) throws -> Self {
        struct Envelope: Decodable {
            var type: String; var id: UInt64?; var version: Int?; var host_epoch: String?; var host: String?; var addresses: [String]?
            var control: HostControl?; var terminals: [TerminalInfo]?; var view: UInt64?; var terminal: UInt64?; var lease: UInt64?
            var status: String?; var written: Int?; var code: String?; var message: String?
            var tabs: [Lossy<TabInfo>]?; var fonts: [Lossy<HostFont>]?; var folders: [Lossy<HostFolder>]?; var tab: UInt64?
            var font: String?; var offset: UInt64?; var total: UInt64?; var data: String?
            var frames: [MirrorFrame.Wire]?
        }
        let decoder = JSONDecoder()
        let e = try decoder.decode(Envelope.self, from: data)
        switch e.type {
        case "welcome": guard let id = e.id, let version = e.version, let epoch = e.host_epoch, epoch.utf8.count <= 128 else { throw ClientError.protocolError }
            return .welcome(id: id, version: version, epoch: epoch, reach: e.host.map { [$0] + (e.addresses ?? []) })
        case "catalog":
            guard let id = e.id, let terminals = e.terminals, let control = e.control, ["local", "remote", "unowned"].contains(control.owner),
                  terminals.count <= 4096, (e.tabs?.count ?? 0) <= 4096, (e.fonts?.count ?? 0) <= 64,
                  (e.folders?.count ?? 0) <= 256 else { throw ClientError.protocolError }
            let tabs = e.tabs.map { $0.compactMap(\.value) }
            let fonts = Array((e.fonts ?? []).compactMap(\.value).filter(\.isValid).prefix(8))
            // Present, even empty, means the host understands new_tab and close_tab.
            let folders = e.folders.map { list in
                var keys = Set<String>()
                return Array(list.compactMap(\.value).filter { $0.isValid && keys.insert($0.key).inserted }.prefix(HostFolder.limit))
            }
            return .catalog(id: id, catalog: HostCatalog(terminals: terminals, control: control, tabs: tabs, fonts: fonts, folders: folders))
        case "mirror":
            guard let view = e.view, let frames = e.frames else { throw ClientError.protocolError }
            return .mirror(view: view, frames: try frames.map(MirrorFrame.init))
        case "tab_opened":
            guard let id = e.id, let tab = e.tab, let terminal = e.terminal else { throw ClientError.protocolError }
            return .tabOpened(id: id, tab: tab, terminal: terminal)
        case "tab_closed":
            guard let id = e.id, let tab = e.tab else { throw ClientError.protocolError }
            return .tabClosed(id: id, tab: tab)
        case "font_chunk":
            guard let id = e.id, let font = e.font, let offset = e.offset, let total = e.total, let encoded = e.data,
                  encoded.utf8.count <= (FontChunk.maximumBytes / 3 + 1) * 4, let data = Data(base64Encoded: encoded),
                  data.count <= FontChunk.maximumBytes, total <= HostFont.maximumBytes, offset <= total, UInt64(data.count) <= total - offset
            else { throw ClientError.protocolError }
            return .fontChunk(id: id, chunk: FontChunk(font: font, offset: offset, total: total, data: data))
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
