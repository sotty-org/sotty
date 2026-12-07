import SwiftUI

/// A tool call with its result once that has arrived.
struct Call: Equatable {
    let tool: ToolCall
    var result: ToolResult?
}

/// What the conversation shows, built from the session log's entries.
enum ChatItem: Identifiable {
    case user(id: Int, text: String)
    case agent(id: Int, text: String)
    /// Consecutive tool calls, folded into one sentence.
    case run(id: Int, calls: [Call])
    case edit(id: Int, call: Call)
    case todos(id: Int, items: [Todo])
    case plan(id: Int, call: Call, text: String)
    case question(id: Int, call: Call, questions: [Question])

    var id: Int {
        switch self {
        case let .user(id, _), let .agent(id, _), let .run(id, _), let .edit(id, _), let .todos(id, _),
             let .plan(id, _, _), let .question(id, _, _): id
        }
    }

    /// A change, question or plan the agent is still waiting on the user for.
    var awaitsAnswer: Bool {
        switch self {
        case let .edit(_, call), let .plan(_, call, _), let .question(_, call, _): call.result == nil
        default: false
        }
    }

    static func build(_ entries: [ChatEntry]) -> [ChatItem] {
        var results: [String: ToolResult] = [:]
        for case let .result(result) in entries where !result.id.isEmpty { results[result.id] = result }
        // Only the newest to-do list is shown as a list; earlier updates are steps of their run.
        let lastTodos = entries.lastIndex { if case let .tool(t) = $0 { t.name == "TodoWrite" } else { false } }
        var items: [ChatItem] = []
        var turnEnded = false
        // Claude Code 有时把计划只写进计划文件，ExitPlanMode 不带正文：用最近写进去的那份。
        var planFile: String?
        for (index, entry) in entries.enumerated() {
            switch entry {
            case let .user(text, _):
                items.append(.user(id: index, text: text))
            case let .agent(text):
                items.append(.agent(id: index, text: text))
            case let .tool(tool):
                let call = Call(tool: tool, result: results[tool.id])
                if case let .diff(files)? = tool.input, let file = files.first, file.path.contains("/.claude/plans/") {
                    // 写计划文件是计划卡的来源，不单独显示；改过的就不知道全文了。
                    planFile = tool.name == "Write" ? file.lines.map { String($0.dropFirst()) }.joined(separator: "\n") : nil
                    continue
                }
                switch (tool.name, tool.input) {
                case ("Edit", _), ("Write", _), ("MultiEdit", _), ("NotebookEdit", _):
                    items.append(.edit(id: index, call: call))
                case let ("TodoWrite", .todos(todos)?) where index == lastTodos:
                    items.append(.todos(id: index, items: todos))
                case let ("ExitPlanMode", .plan(text)?):
                    items.append(.plan(id: index, call: call, text: text))
                case ("ExitPlanMode", nil) where planFile != nil:
                    items.append(.plan(id: index, call: call, text: planFile ?? ""))
                case let ("AskUserQuestion", .questions(questions)?):
                    items.append(.question(id: index, call: call, questions: questions))
                default:
                    if !turnEnded, case let .run(id, calls) = items.last {
                        items[items.count - 1] = .run(id: id, calls: calls + [call])
                    } else {
                        items.append(.run(id: index, calls: [call]))
                    }
                }
            case .result, .other:
                continue
            case .done:
                turnEnded = true
                continue
            }
            turnEnded = false
        }
        return items
    }
}

// MARK: - Tool runs

/// What kind of work a tool does, for the run's sentence and its icon.
enum ToolKind: CaseIterable {
    case read, search, command, web, agent, todo, other

    init(_ name: String) {
        switch name {
        case "Read", "NotebookRead", "View Image": self = .read
        case "Grep", "Glob", "Search", "WebSearch", "ToolSearch": self = .search
        case "Bash", "Shell", "BashOutput", "KillShell", "Monitor": self = .command
        case "WebFetch": self = .web
        case "Task", "Agent", "SendMessage": self = .agent
        case "TodoWrite": self = .todo
        default: self = .other
        }
    }

    var symbol: String {
        switch self {
        case .read: "doc.text"
        case .search: "magnifyingglass"
        case .command: "terminal"
        case .web: "globe"
        case .agent: "person.2"
        case .todo: "checklist"
        case .other: "wrench.and.screwdriver"
        }
    }

    func phrase(_ count: Int) -> String {
        switch self {
        case .read: count == 1 ? "read a file" : "read \(count) files"
        case .search: count == 1 ? "searched once" : "searched \(count) times"
        case .command: count == 1 ? "ran a command" : "ran \(count) commands"
        case .web: count == 1 ? "fetched a page" : "fetched \(count) pages"
        case .agent: count == 1 ? "started an agent" : "started \(count) agents"
        case .todo: "updated the to-dos"
        case .other: count == 1 ? "used a tool" : "used \(count) tools"
        }
    }
}

struct ToolRunView: View {
    let calls: [Call]
    /// The agent is still working on this run.
    let live: Bool
    @State private var expanded = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button { withAnimation(.snappy) { expanded.toggle() } } label: {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Image(systemName: "chevron.right")
                        .font(.caption2.weight(.semibold))
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                    VStack(alignment: .leading, spacing: 2) {
                        Text(sentence)
                        if !expanded, let last = calls.last, live || calls.count == 1 {
                            Text(last.tool.detail.isEmpty ? last.tool.name : last.tool.detail)
                                .font(.caption.monospaced())
                                .foregroundStyle(.tertiary)
                                .lineLimit(1)
                        }
                    }
                    if live { ProgressView().controlSize(.mini) }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(expanded ? "Hides the steps" : "Shows each step")
            if expanded {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(Array(calls.enumerated()), id: \.offset) { _, call in CallRow(call: call) }
                }
                .padding(.leading, 14)
            }
        }
        .font(.footnote)
        .foregroundStyle(.secondary)
    }

    private var sentence: String {
        var counts: [ToolKind: Int] = [:]
        for call in calls { counts[ToolKind(call.tool.name), default: 0] += 1 }
        let phrases = ToolKind.allCases.compactMap { kind in counts[kind].map { kind.phrase($0) } }
        var text = phrases.joined(separator: ", ")
        text = text.prefix(1).uppercased() + text.dropFirst()
        let failed = calls.count { $0.result?.error == true }
        if failed > 0 { text += " · \(failed) failed" }
        return text
    }
}

/// One step of a run: the tool and what it was called with; tap for the full command and output.
private struct CallRow: View {
    let call: Call
    @State private var open = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Button { withAnimation(.snappy) { open.toggle() } } label: {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Image(systemName: ToolKind(call.tool.name).symbol)
                        .frame(width: 16)
                        .foregroundStyle(call.result?.error == true ? .red : .secondary)
                    Text(call.tool.name).fontWeight(.medium).foregroundStyle(.primary)
                    Text(call.tool.detail).lineLimit(open ? nil : 1)
                }
                .font(.caption.monospaced())
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!hasMore)
            if open {
                if case let .command(command)? = call.tool.input, command != call.tool.detail {
                    CodeBox(text: command)
                }
                if let result = call.result, !result.output.isEmpty {
                    CodeBox(text: result.output, failed: result.error)
                }
            }
        }
    }

    private var hasMore: Bool {
        if case let .command(command)? = call.tool.input, command != call.tool.detail { return true }
        return !(call.result?.output.isEmpty ?? true) || call.tool.detail.count > 40
    }
}

/// Monospaced text on a light fill, scrolling sideways.
struct CodeBox: View {
    let text: String
    var failed = false

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            Text(text)
                .font(.caption.monospaced())
                .foregroundStyle(failed ? Color.red : .primary)
                .fixedSize()
                .padding(10)
                .textSelection(.enabled)
        }
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 8))
    }
}

// MARK: - File changes

/// A change to one or more files: the actual diff once applied, the proposed one before.
struct EditCard: View {
    let call: Call

    var body: some View {
        let applied = call.result?.diff ?? []
        let files: [FileDiff] = if !applied.isEmpty {
            applied
        } else if case let .diff(proposed)? = call.tool.input {
            proposed
        } else {
            []
        }
        if files.isEmpty {
            ToolRunView(calls: [call], live: false)
        } else {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(Array(files.enumerated()), id: \.offset) { _, file in
                    DiffView(file: file, state: state)
                }
            }
        }
    }

    private var state: DiffView.State {
        guard let result = call.result else { return .proposed }
        return result.error ? .declined : .applied
    }
}

struct DiffView: View {
    enum State { case proposed, applied, declined }
    let file: FileDiff
    let state: State
    @SwiftUI.State private var expanded = false
    @SwiftUI.State private var width: CGFloat = 0
    private static let folded = 10

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                Image(systemName: "doc.text").foregroundStyle(.secondary)
                Text(file.name).fontWeight(.medium).lineLimit(1).truncationMode(.middle)
                if file.added > 0 { Text("+\(file.added)").foregroundStyle(.green) }
                if file.removed > 0 { Text("−\(file.removed)").foregroundStyle(.red) }
                Spacer(minLength: 4)
                switch state {
                case .proposed: Text("Proposed").foregroundStyle(.orange)
                case .declined: Text("Not Applied").foregroundStyle(.secondary)
                case .applied: EmptyView()
                }
            }
            .font(.footnote.monospacedDigit())
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            Divider()
            ScrollView(.horizontal, showsIndicators: false) {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(shown.enumerated()), id: \.offset) { _, line in
                        DiffLine(line: line)
                    }
                    // 至少和卡片一样宽：每行的底色都铺到最长那行或卡片边缘。
                    Color.clear.frame(width: width, height: 0)
                }
                .fixedSize(horizontal: true, vertical: false)
                .padding(.vertical, 4)
            }
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
            if file.lines.count > Self.folded {
                Divider()
                Button(expanded ? "Show Less" : "Show All \(file.lines.count) Lines") {
                    withAnimation(.snappy) { expanded.toggle() }
                }
                .font(.footnote)
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
            }
        }
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
        .opacity(state == .declined ? 0.6 : 1)
    }

    private var shown: ArraySlice<String> {
        expanded ? file.lines[...] : file.lines.prefix(Self.folded)
    }
}

private struct DiffLine: View {
    let line: String

    var body: some View {
        Text(line.isEmpty ? " " : line)
            .font(.caption.monospaced())
            .foregroundStyle(line.hasPrefix("@@") ? Color.secondary : .primary)
            .fixedSize()
            .padding(.horizontal, 12)
            .padding(.vertical, 1)
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            .background(tint)
            .textSelection(.enabled)
    }

    private var tint: Color {
        if line.hasPrefix("+") { return .green.opacity(0.15) }
        if line.hasPrefix("-") { return .red.opacity(0.15) }
        return .clear
    }
}

// MARK: - To-dos, plans, questions

struct TodoCard: View {
    let items: [Todo]

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label("To-Dos · \(items.count { $0.status == "completed" }) of \(items.count) done", systemImage: "checklist")
                .font(.footnote.weight(.medium))
                .foregroundStyle(.secondary)
            ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: symbol(item.status))
                        .foregroundStyle(item.status == "in_progress" ? Color.accentColor : .secondary)
                    Text(item.text)
                        .strikethrough(item.status == "completed")
                        .foregroundStyle(item.status == "completed" ? .secondary : .primary)
                        .fontWeight(item.status == "in_progress" ? .medium : .regular)
                }
                .font(.subheadline)
                .accessibilityElement(children: .combine)
                .accessibilityValue(label(item.status))
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
    }

    private func symbol(_ status: String) -> String {
        switch status {
        case "completed": "checkmark.circle.fill"
        case "in_progress": "circle.lefthalf.filled"
        default: "circle"
        }
    }

    private func label(_ status: String) -> String {
        switch status {
        case "completed": "Done"
        case "in_progress": "In progress"
        default: "Not started"
        }
    }
}

struct PlanCard: View {
    let call: Call
    let text: String
    @State private var expanded = false
    @State private var height: CGFloat = 0
    private static let folded: CGFloat = 220

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Label("Plan", systemImage: "list.bullet.clipboard").font(.footnote.weight(.medium))
                Spacer()
                if let result = call.result {
                    Text(result.error ? "Not Approved" : "Approved")
                        .font(.footnote)
                        .foregroundStyle(result.error ? Color.secondary : .green)
                }
            }
            .foregroundStyle(.secondary)
            // 先按全文排版再裁掉下面：只限高度的话每行会被截成省略号。
            MarkdownView(text: text)
                .fixedSize(horizontal: false, vertical: true)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
                .frame(maxHeight: expanded ? nil : Self.folded, alignment: .top)
                .clipped()
            if height > Self.folded {
                Button(expanded ? "Show Less" : "Show Full Plan") { withAnimation(.snappy) { expanded.toggle() } }
                    .font(.footnote)
            }
        }
        .padding(12)
        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 10))
    }
}

/// A question the agent asked, with the answer once given.
struct QuestionItem: View {
    let call: Call
    let questions: [Question]

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(questions.enumerated()), id: \.offset) { _, question in
                VStack(alignment: .leading, spacing: 4) {
                    Label(question.question, systemImage: "questionmark.bubble")
                        .font(.subheadline)
                    if let answer = answers[question.question] {
                        Text(answer)
                            .font(.subheadline.weight(.medium))
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(Color.accentColor.opacity(0.15), in: Capsule())
                            .padding(.leading, 26)
                    } else if call.result?.error == true {
                        Text("Not answered").font(.footnote).foregroundStyle(.secondary).padding(.leading, 26)
                    }
                }
            }
        }
    }

    /// Claude Code reports answers as `"question"="answer"` pairs.
    private var answers: [String: String] {
        guard let output = call.result?.output, call.result?.error == false else { return [:] }
        var found: [String: String] = [:]
        for match in output.matches(of: /"([^"]+)"="([^"]*)"/) { found[String(match.1)] = String(match.2) }
        return found
    }
}
