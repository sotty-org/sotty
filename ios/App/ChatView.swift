import SwiftUI

/// One pane: the agent's conversation when its session log can be read, otherwise its screen.
struct ChatView: View {
    let terminalID: UInt64
    @Environment(Model.self) private var model
    @State private var showScreen = false

    var body: some View {
        Group {
            if let terminal = model.terminals.first(where: { $0.id == terminalID }) {
                if terminal.hasChat {
                    Conversation(terminal: terminal, showScreen: $showScreen)
                        .onAppear { model.open(terminal) }
                        .onDisappear { model.close(terminal) }
                } else {
                    ScreenPanel(terminal: terminal)
                }
            } else {
                ContentUnavailableView("This Terminal Has Closed", systemImage: "terminal")
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .navigationTitle(model.terminals.first { $0.id == terminalID }.map { $0.agentName ?? $0.title } ?? "")
    }
}

private struct Conversation: View {
    let terminal: Terminal
    @Binding var showScreen: Bool
    @Environment(Model.self) private var model
    @State private var draft = ""
    @State private var sending = false
    @State private var failed = false
    @FocusState private var composing: Bool

    var body: some View {
        let chat = model.chats[terminal.id]
        ScrollViewReader { scroll in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    ForEach(items(chat?.entries ?? [])) { item in
                        ItemView(item: item).id(item.id)
                    }
                    Color.clear.frame(height: 1).id(Item.bottom)
                }
                .padding(.horizontal)
                .padding(.vertical, 12)
            }
            .defaultScrollAnchor(.bottom)
            .scrollDismissesKeyboard(.interactively)
            .overlay {
                if chat?.loaded != true {
                    ProgressView()
                } else if chat?.entries.isEmpty == true {
                    ContentUnavailableView("No Messages Yet", systemImage: "bubble.left.and.bubble.right",
                                           description: Text("Messages you send here are typed into the terminal on your Mac."))
                }
            }
            .onChange(of: chat?.entries.count) { scroll.scrollTo(Item.bottom, anchor: .bottom) }
            .onChange(of: composing) { if composing { scroll.scrollTo(Item.bottom, anchor: .bottom) } }
        }
        .safeAreaInset(edge: .bottom) { composer }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("Screen", systemImage: "terminal") { showScreen = true }
            }
        }
        .sheet(isPresented: $showScreen) {
            NavigationStack { ScreenPanel(terminal: terminal).navigationTitle("Screen").navigationBarTitleDisplayMode(.inline) }
                .presentationDetents([.medium, .large])
        }
    }

    private var composer: some View {
        VStack(spacing: 8) {
            if terminal.status == .blocked {
                Button { showScreen = true } label: {
                    Label("Waiting for You", systemImage: "hand.raised.fill")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.bordered)
                .tint(.orange)
            }
            HStack(alignment: .bottom, spacing: 8) {
                if terminal.status == .working {
                    Button { model.press("Escape", in: terminal) } label: {
                        Image(systemName: "stop.fill").frame(width: 34, height: 34)
                    }
                    .buttonStyle(.bordered)
                    .clipShape(Circle())
                    .accessibilityLabel("Interrupt")
                }
                TextField("Message", text: $draft, axis: .vertical)
                    .lineLimit(1...6)
                    .focused($composing)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 20))
                Button(action: send) {
                    Image(systemName: sending ? "ellipsis" : "arrow.up")
                        .fontWeight(.semibold)
                        .frame(width: 34, height: 34)
                        .foregroundStyle(.white)
                        .background(canSend ? Color.accentColor : Color(.tertiaryLabel), in: Circle())
                }
                .disabled(!canSend)
                .accessibilityLabel("Send")
            }
            if failed {
                Text("The message didn't reach the Mac.").font(.footnote).foregroundStyle(.red)
            } else if draft.utf8.count > sayLimit {
                Text("This message is too long to send.").font(.footnote).foregroundStyle(.red)
            }
        }
        .padding(.horizontal)
        .padding(.vertical, 8)
        .background(.bar)
    }

    private var canSend: Bool {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        return !sending && model.phase == .online && !text.isEmpty && text.utf8.count <= sayLimit
    }

    private func send() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        sending = true
        failed = false
        Task {
            let ok = await model.say(text, to: terminal)
            sending = false
            if ok { draft = "" } else { failed = true }
        }
    }

    /// Runs of tool calls fold into one row; the end of a turn is only a gap.
    private func items(_ entries: [ChatEntry]) -> [Item] {
        var items: [Item] = []
        for (index, entry) in entries.enumerated() {
            switch entry {
            case let .tool(name, detail):
                if case let .tools(id, calls) = items.last {
                    items[items.count - 1] = .tools(id: id, calls: calls + [(name, detail)])
                } else {
                    items.append(.tools(id: index, calls: [(name, detail)]))
                }
            case let .user(text): items.append(.user(id: index, text: text))
            case let .agent(text): items.append(.agent(id: index, text: text))
            case .done: break
            }
        }
        return items
    }
}

private enum Item: Identifiable {
    case user(id: Int, text: String)
    case agent(id: Int, text: String)
    case tools(id: Int, calls: [(name: String, detail: String)])

    static let bottom = -1
    var id: Int {
        switch self {
        case let .user(id, _), let .agent(id, _), let .tools(id, _): id
        }
    }
}

private struct ItemView: View {
    let item: Item
    @State private var expanded = false

    var body: some View {
        switch item {
        case let .user(_, text):
            Text(text)
                .padding(.horizontal, 14)
                .padding(.vertical, 9)
                .foregroundStyle(.white)
                .background(Color.accentColor, in: RoundedRectangle(cornerRadius: 18))
                .frame(maxWidth: .infinity, alignment: .trailing)
                .padding(.leading, 48)
                .textSelection(.enabled)
        case let .agent(_, text):
            Text(markdown(text))
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
        case let .tools(_, calls):
            VStack(alignment: .leading, spacing: 6) {
                Button { withAnimation(.snappy) { expanded.toggle() } } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "chevron.right")
                            .font(.caption2.weight(.semibold))
                            .rotationEffect(.degrees(expanded ? 90 : 0))
                        Text(calls.count == 1 ? "1 step" : "\(calls.count) steps")
                        if !expanded, let last = calls.last {
                            Text("\(last.name) \(last.detail)").lineLimit(1).foregroundStyle(.tertiary)
                        }
                    }
                }
                .buttonStyle(.plain)
                if expanded {
                    ForEach(Array(calls.enumerated()), id: \.offset) { _, call in
                        HStack(alignment: .firstTextBaseline, spacing: 6) {
                            Text(call.name).fontWeight(.medium)
                            Text(call.detail).foregroundStyle(.secondary).lineLimit(2)
                        }
                        .font(.caption.monospaced())
                        .padding(.leading, 16)
                    }
                }
            }
            .font(.footnote)
            .foregroundStyle(.secondary)
        }
    }

    private func markdown(_ text: String) -> AttributedString {
        (try? AttributedString(markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(text)
    }
}
