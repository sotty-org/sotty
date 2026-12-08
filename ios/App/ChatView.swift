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
    /// The menu the user put aside with Not Now, until the Mac shows another.
    @State private var setAside: String?
    /// Answers given on this phone to the question form on screen, by question index; forgotten once
    /// no menu is shown.
    @State private var answers: (form: [String], byIndex: [Int: String]) = ([], [:])
    @FocusState private var composing: Bool

    var body: some View {
        let chat = model.chats[terminal.id]
        let entries = chat?.entries ?? []
        let card = chat?.prompt.flatMap { $0.key == setAside ? nil : $0 }
        // 卡片上已经有这份改动、提问或计划，对话里不再重复显示还没定下来的那条。
        let all = ChatItem.build(entries)
        let items = all.filter { card == nil || !$0.awaitsAnswer }
        ScrollViewReader { scroll in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    ForEach(items) { item in
                        ItemView(item: item, live: working && item.id == items.last?.id).id(item.id)
                    }
                    Color.clear.frame(height: 1).id(Self.bottom)
                }
                .padding(.horizontal)
                .padding(.vertical, 12)
            }
            .defaultScrollAnchor(.bottom)
            .scrollDismissesKeyboard(.interactively)
            .overlay {
                if chat?.loaded != true {
                    ProgressView()
                } else if entries.isEmpty {
                    ContentUnavailableView("No Messages Yet", systemImage: "bubble.left.and.bubble.right",
                                           description: Text("Messages you send here are typed into the terminal on your Mac."))
                }
            }
            .onChange(of: entries.count) { scroll.scrollTo(Self.bottom, anchor: .bottom) }
            .onChange(of: composing) { if composing { scroll.scrollTo(Self.bottom, anchor: .bottom) } }
            .onChange(of: card?.key) { scroll.scrollTo(Self.bottom, anchor: .bottom) }
            .onChange(of: chat?.prompt == nil) { _, gone in if gone { answers = ([], [:]) } }
        }
        .safeAreaInset(edge: .bottom) {
            if let prompt = card {
                PromptCard(prompt: prompt, terminal: terminal, plan: pendingPlan(all), ask: askStep(prompt),
                           showScreen: { showScreen = true }, notNow: { setAside = prompt.key },
                           answered: answered(prompt))
            } else {
                bottomBar(chat: chat, entries: entries)
            }
        }
        .onChange(of: terminal.preview?.at, initial: true) { model.markSeen(terminal.id) }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button("Screen", systemImage: "terminal") { showScreen = true }
            }
        }
        .sheet(isPresented: $showScreen) {
            NavigationStack {
                ScreenPanel(terminal: terminal)
                    .navigationTitle("Screen")
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .confirmationAction) { Button("Done") { showScreen = false } }
                    }
            }
        }
    }

    private static let bottom = -1
    private var working: Bool { terminal.status == .working }

    private func bottomBar(chat: Chat?, entries: [ChatEntry]) -> some View {
        VStack(spacing: 8) {
            if terminal.status == .blocked {
                Button {
                    if chat?.prompt != nil { setAside = nil } else { showScreen = true }
                } label: {
                    Label {
                        Text("Waiting for You")
                    } icon: {
                        Image(systemName: "hand.raised.fill").foregroundStyle(Palette.attention)
                    }
                    .fontWeight(.medium)
                    .frame(maxWidth: .infinity, minHeight: 44)
                    .background(Palette.fill, in: RoundedRectangle(cornerRadius: 14))
                }
                .buttonStyle(.plain)
            } else if working {
                WorkingLine(entries: entries) { model.press("Escape", in: terminal) }
            }
            HStack(alignment: .bottom, spacing: 8) {
                TextField("Message", text: $draft, axis: .vertical)
                    .lineLimit(1...6)
                    .focused($composing)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(Palette.fill, in: RoundedRectangle(cornerRadius: 20))
                SendButton(enabled: canSend, busy: sending, action: send)
            }
            if failed {
                Text("The message didn't reach the Mac.").font(.footnote).foregroundStyle(.red)
            } else if draft.utf8.count > sayLimit {
                Text("This message is too long to send.").font(.footnote).foregroundStyle(.red)
            }
        }
        .padding(.horizontal)
        .padding(.vertical, 8)
        .background(Color(.systemBackground))
    }

    /// The plan the agent asks to approve: the conversation ends on a plan still without an answer.
    /// An older unanswered plan (an interrupted turn) is not what the screen asks about.
    private func pendingPlan(_ items: [ChatItem]) -> String? {
        guard case let .plan(_, call, text)? = items.last, call.result == nil else { return nil }
        return text
    }

    /// The page of a question form the menu shows, with the answers given here to the same form.
    private func askStep(_ prompt: Prompt) -> AskStep? {
        guard var step = AskStep(prompt) else { return nil }
        if answers.form == step.headers { step.answers = answers.byIndex }
        return step
    }

    private func answered(_ prompt: Prompt) -> (Int, String) -> Void {
        let form = AskStep(prompt)?.headers ?? []
        return { index, answer in
            if answers.form != form { answers = (form, [:]) }
            answers.byIndex[index] = answer
        }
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
}

/// The round send button of every text field that goes to the Mac.
struct SendButton: View {
    let enabled: Bool
    var busy = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: busy ? "ellipsis" : "arrow.up")
                .fontWeight(.semibold)
                .frame(width: 34, height: 34)
                .foregroundStyle(enabled ? Palette.primaryText : Color(.systemBackground))
                .background(enabled ? Palette.primaryFill : Color(.tertiaryLabel), in: Circle())
        }
        .disabled(!enabled)
        .accessibilityLabel("Send")
    }
}

/// What the agent is doing now and for how long, with a way to stop it.
private struct WorkingLine: View {
    let entries: [ChatEntry]
    let stop: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            ProgressView().controlSize(.small)
            VStack(alignment: .leading, spacing: 1) {
                TimelineView(.periodic(from: .now, by: 1)) { context in
                    Text(elapsed(at: context.date).map { "Working · \($0)" } ?? "Working")
                        .font(.subheadline.weight(.medium))
                        .monospacedDigit()
                }
                if let doing {
                    Text(doing).font(.caption.monospaced()).foregroundStyle(.secondary).lineLimit(1)
                }
            }
            Spacer(minLength: 0)
            Button(action: stop) {
                Image(systemName: "stop.fill").frame(width: 30, height: 30)
            }
            .buttonStyle(.bordered)
            .clipShape(Circle())
            .accessibilityLabel("Interrupt")
        }
    }

    /// Since the message that started this turn.
    private func elapsed(at now: Date) -> String? {
        let start = entries.reversed().lazy.compactMap { if case let .user(_, at) = $0 { at } else { nil } }.first
        guard let start, now.timeIntervalSince(start) < 12 * 3600 else { return nil }
        return Duration.seconds(max(0, now.timeIntervalSince(start).rounded()))
            .formatted(.time(pattern: now.timeIntervalSince(start) >= 3600 ? .hourMinuteSecond : .minuteSecond))
    }

    /// The last step, if the agent has taken one since it last said something.
    private var doing: String? {
        for entry in entries.reversed() {
            switch entry {
            case let .tool(tool): return tool.detail.isEmpty ? tool.name : "\(tool.name) \(tool.detail)"
            case .agent, .user, .done: return nil
            default: continue
            }
        }
        return nil
    }
}

private struct ItemView: View {
    let item: ChatItem
    let live: Bool

    var body: some View {
        switch item {
        case let .user(_, text):
            Text(text)
                .padding(.horizontal, 14)
                .padding(.vertical, 9)
                .background(Palette.fill, in: RoundedRectangle(cornerRadius: 18))
                .frame(maxWidth: .infinity, alignment: .trailing)
                .padding(.leading, 48)
                .textSelection(.enabled)
        case let .agent(_, text):
            MarkdownView(text: text)
        case let .run(_, calls):
            ToolRunView(calls: calls, live: live)
        case let .edit(_, call):
            EditCard(call: call)
        case let .todos(_, items):
            TodoCard(items: items)
        case let .plan(_, call, text):
            PlanCard(call: call, text: text)
        case let .question(_, call, questions):
            QuestionItem(call: call, questions: questions)
        }
    }
}
