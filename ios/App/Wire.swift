import Foundation

/// The protocol version this app speaks (`sotty_remote::wire::VERSION`).
let wireVersion = 3
/// Most bytes (UTF-8) one message to the agent may have (`wire::SAY_MAX`).
let sayLimit = 16 * 1024

/// A Mac terminal pane, as the catalog lists it.
struct Terminal: Decodable, Identifiable, Equatable {
    let terminal: UInt64
    let tab: UInt64
    let title: String
    let cwd: String?
    let exited: Bool
    let status: Status?
    /// `claude`, `codex`, `agy` or another CLI's name.
    let agent: String?
    var id: UInt64 { terminal }
    /// Claude Code and Codex keep a session log the Mac can read as a chat.
    var hasChat: Bool { agent == "claude" || agent == "codex" }
    var folder: String? { cwd.map { URL(fileURLWithPath: $0).lastPathComponent } }
}

enum Status: String, Decodable {
    case working, blocked, done, doneSeen = "done_seen", error, bell
}

struct Tab: Decodable, Equatable {
    let tab: UInt64
    let window: UInt64
    let windowIndex: UInt32
    let index: UInt32
    let title: String

    enum CodingKeys: String, CodingKey { case tab, window, windowIndex = "window_index", index, title }
}

enum ChatEntry: Decodable, Equatable {
    case user(String)
    case agent(String)
    case tool(name: String, detail: String)
    case done

    private enum Keys: String, CodingKey { case kind, text, name, detail }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "user": self = .user(try c.decode(String.self, forKey: .text))
        case "agent": self = .agent(try c.decode(String.self, forKey: .text))
        case "tool": self = .tool(name: try c.decode(String.self, forKey: .name), detail: try c.decode(String.self, forKey: .detail))
        default: self = .done
        }
    }
}

/// What the Mac sends. Messages this app does not use decode as `.other`.
enum Incoming: Decodable {
    case welcome(version: Int)
    case catalog(terminals: [Terminal], tabs: [Tab])
    case watching(id: UInt64, view: UInt64)
    case ack(id: UInt64)
    case error(id: UInt64?, code: String)
    case screen(id: UInt64, text: String)
    case chat(view: UInt64, reset: Bool, entries: [ChatEntry])
    case other

    private enum Keys: String, CodingKey { case type, id, version, terminals, tabs, view, code, text, reset, entries }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "welcome": self = .welcome(version: try c.decode(Int.self, forKey: .version))
        case "catalog":
            self = .catalog(terminals: try c.decode([Terminal].self, forKey: .terminals),
                            tabs: try c.decodeIfPresent([Tab].self, forKey: .tabs) ?? [])
        case "watching": self = .watching(id: try c.decode(UInt64.self, forKey: .id), view: try c.decode(UInt64.self, forKey: .view))
        case "ack": self = .ack(id: try c.decode(UInt64.self, forKey: .id))
        case "error": self = .error(id: try c.decodeIfPresent(UInt64.self, forKey: .id), code: try c.decode(String.self, forKey: .code))
        case "screen": self = .screen(id: try c.decode(UInt64.self, forKey: .id), text: try c.decode(String.self, forKey: .text))
        case "chat":
            self = .chat(view: try c.decode(UInt64.self, forKey: .view), reset: try c.decode(Bool.self, forKey: .reset),
                         entries: try c.decode([ChatEntry].self, forKey: .entries))
        default: self = .other
        }
    }
}

/// What the app sends. `id` is filled in by the model.
enum Outgoing {
    case hello(token: String, device: String)
    case catalog
    case chat(terminal: UInt64)
    case unwatch(view: UInt64)
    case say(terminal: UInt64, text: String)
    case key(terminal: UInt64, name: String)
    case text(terminal: UInt64, text: String)
    case screen(terminal: UInt64)

    func json(id: UInt64) -> Data {
        var body: [String: Any]
        switch self {
        case let .hello(token, device): body = ["type": "hello", "version": wireVersion, "token": token, "device": device]
        case .catalog: body = ["type": "catalog"]
        case let .chat(terminal): body = ["type": "chat", "terminal": terminal]
        case let .unwatch(view): body = ["type": "unwatch", "view": view]
        case let .say(terminal, text): body = ["type": "say", "terminal": terminal, "text": text]
        case let .key(terminal, name): body = ["type": "type", "terminal": terminal, "input": ["kind": "key", "key": name, "mods": 0]]
        case let .text(terminal, text): body = ["type": "type", "terminal": terminal, "input": ["kind": "text", "text": text]]
        case let .screen(terminal): body = ["type": "screen", "terminal": terminal]
        }
        body["id"] = id
        return (try? JSONSerialization.data(withJSONObject: body)) ?? Data()
    }
}
