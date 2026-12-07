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
    /// The start of the session's last message, for the list.
    let preview: Preview?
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

struct Preview: Decodable, Equatable {
    let text: String
    let fromAgent: Bool
    /// When the session log was last written.
    let at: Date

    private enum Keys: String, CodingKey { case text, fromAgent = "from_agent", at }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        text = try c.decode(String.self, forKey: .text)
        fromAgent = try c.decode(Bool.self, forKey: .fromAgent)
        at = Date(timeIntervalSince1970: try c.decode(Double.self, forKey: .at))
    }
}

enum ChatEntry: Decodable, Equatable {
    case user(String, at: Date?)
    case agent(String)
    case tool(ToolCall)
    case result(ToolResult)
    case done
    /// A kind this app doesn't know yet.
    case other

    private enum Keys: String, CodingKey { case kind, text, at }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "user":
            self = .user(try c.decode(String.self, forKey: .text),
                         at: try c.decodeIfPresent(Double.self, forKey: .at).map { Date(timeIntervalSince1970: $0 / 1000) })
        case "agent": self = .agent(try c.decode(String.self, forKey: .text))
        case "tool": self = .tool(try ToolCall(from: decoder))
        case "result": self = .result(try ToolResult(from: decoder))
        case "done": self = .done
        default: self = .other
        }
    }
}

struct ToolCall: Decodable, Equatable {
    let id: String
    let name: String
    let detail: String
    let input: ToolInput?

    private enum Keys: String, CodingKey { case id, name, detail, input }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
        name = try c.decode(String.self, forKey: .name)
        detail = try c.decode(String.self, forKey: .detail)
        input = try? c.decodeIfPresent(ToolInput.self, forKey: .input)
    }
}

enum ToolInput: Decodable, Equatable {
    case command(String)
    case diff([FileDiff])
    case todos([Todo])
    case plan(String)
    case questions([Question])

    private enum Keys: String, CodingKey { case kind, command, files, items, text }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "command": self = .command(try c.decode(String.self, forKey: .command))
        case "diff": self = .diff(try c.decode([FileDiff].self, forKey: .files))
        case "todos": self = .todos(try c.decode([Todo].self, forKey: .items))
        case "plan": self = .plan(try c.decode(String.self, forKey: .text))
        case "questions": self = .questions(try c.decode([Question].self, forKey: .items))
        default: throw DecodingError.dataCorruptedError(forKey: .kind, in: c, debugDescription: "unknown input")
        }
    }
}

struct ToolResult: Decodable, Equatable {
    let id: String
    let output: String
    let error: Bool
    let diff: [FileDiff]

    private enum Keys: String, CodingKey { case id, output, error, diff }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        id = try c.decode(String.self, forKey: .id)
        output = try c.decode(String.self, forKey: .output)
        error = try c.decode(Bool.self, forKey: .error)
        diff = try c.decodeIfPresent([FileDiff].self, forKey: .diff) ?? []
    }
}

/// One file's change as unified diff lines: `@@` hunk headers, the rest start with ` `, `+` or `-`.
struct FileDiff: Decodable, Equatable {
    let path: String
    let lines: [String]

    var added: Int { lines.count { $0.hasPrefix("+") } }
    var removed: Int { lines.count { $0.hasPrefix("-") } }
    var name: String { URL(fileURLWithPath: path).lastPathComponent }
}

struct Todo: Decodable, Equatable {
    let text: String
    /// `pending`, `in_progress` or `completed`.
    let status: String
}

struct Question: Decodable, Equatable {
    let header: String
    let question: String
    let options: [Choice]
    let multi: Bool
}

struct Choice: Decodable, Equatable {
    let label: String
    let hint: String

    private enum Keys: String, CodingKey { case label, hint }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        label = try c.decode(String.self, forKey: .label)
        hint = try c.decodeIfPresent(String.self, forKey: .hint) ?? ""
    }
}

/// A menu on the pane's screen that the agent waits on (a permission, a question, a plan).
struct Prompt: Decodable, Equatable {
    /// Sent back with the answer, so the Mac presses nothing if the menu changed.
    let key: String
    let title: String?
    let question: String?
    let body: [String]
    let options: [Choice]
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
    case prompt(view: UInt64, prompt: Prompt?)
    case other

    private enum Keys: String, CodingKey { case type, id, version, terminals, tabs, view, code, text, reset, entries, prompt }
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
        case "prompt":
            self = .prompt(view: try c.decode(UInt64.self, forKey: .view), prompt: try c.decodeIfPresent(Prompt.self, forKey: .prompt))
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
    case answer(terminal: UInt64, prompt: String, option: Int)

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
        case let .answer(terminal, prompt, option): body = ["type": "answer", "terminal": terminal, "prompt": prompt, "option": option]
        }
        body["id"] = id
        return (try? JSONSerialization.data(withJSONObject: body)) ?? Data()
    }
}
