import SwiftUI

/// A page of Claude Code's question form, read from its menu: the session log gets the questions only
/// once the form is submitted. The row above the question, `Ask  Color ✔   Size   Submit`, names the
/// questions and marks the answered ones.
struct AskStep {
    let headers: [String]
    /// The question on screen, the first one not answered yet; nil on the review page.
    let index: Int?
    /// Answers given on this phone, by question index.
    var answers: [Int: String] = [:]

    init?(_ prompt: Prompt) {
        guard let row = prompt.title, row.hasPrefix("Ask ") else { return nil }
        var tabs = String(row.dropFirst(4)).split(separator: /\s{2,}/).map { $0.trimmingCharacters(in: .whitespaces) }
        if tabs.last == "Submit" { tabs.removeLast() }
        let review = prompt.options.first?.label == "Submit answers"
        headers = tabs.map { $0.replacing(/\s*✔$/, with: "") }
        index = review ? nil : tabs.firstIndex { !$0.hasSuffix("✔") }
        guard !headers.isEmpty, review || index != nil else { return nil }
    }
}

/// The menu the agent waits on (a permission, a question, a plan to approve), as buttons. Each
/// choice presses on the Mac exactly what picking it there would; the Mac presses nothing if its
/// screen no longer shows this menu.
struct PromptCard: View {
    let prompt: Prompt
    let terminal: Terminal
    /// The plan being approved, from the session log: the screen shows only part of it.
    let plan: String?
    /// Set when this menu is a page of the agent's question form.
    let ask: AskStep?
    let showScreen: () -> Void
    let notNow: () -> Void
    /// An answer given here to question `index`, to show on the following pages.
    let answered: (_ index: Int, _ answer: String) -> Void
    @Environment(Model.self) private var model
    @State private var pending: Int?
    @State private var failed = false
    @State private var writing = false
    @State private var draft = ""
    @FocusState private var composing: Bool

    var body: some View {
        // 比屏幕还高时（大字号、选项多）整张卡片滚动，不把选项的说明截成省略号。
        ViewThatFits(in: .vertical) {
            content
            ScrollView { content }
        }
        .background {
            UnevenRoundedRectangle(topLeadingRadius: 22, topTrailingRadius: 22)
                .fill(Palette.card)
                .shadow(color: .black.opacity(0.08), radius: 16, y: -2)
                .ignoresSafeArea(edges: .bottom)
        }
        .onChange(of: prompt.key) { pending = nil; failed = false; writing = false; draft = "" }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: 12) {
            // 大字号下一行放不下时右上角的按钮换到标题下面，不把标题挤断。
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline) { heading; Spacer(); cornerButton }
                VStack(alignment: .leading, spacing: 6) { heading; cornerButton }
            }
            if let plan {
                ScrollView { MarkdownView(text: plan).padding(12) }
                    .frame(maxHeight: 240)
                    .fixedSize(horizontal: false, vertical: true)
                    .background(Palette.surface, in: RoundedRectangle(cornerRadius: 10))
            } else if let ask, ask.index == nil {
                review(ask)
            } else if ask == nil, !prompt.body.isEmpty {
                ScrollView {
                    VStack(alignment: .leading, spacing: 1) {
                        ForEach(Array(prompt.body.enumerated()), id: \.offset) { _, line in BodyLine(line: line) }
                    }
                    .padding(.vertical, 8)
                }
                .frame(maxHeight: 200)
                .fixedSize(horizontal: false, vertical: true)
                .background(Palette.surface, in: RoundedRectangle(cornerRadius: 10))
            }
            if let ask, let index = ask.index, ask.answers.keys.contains(where: { $0 < index }) {
                answers(ask, before: index)
            }
            if let question {
                Text(question)
                    .font(.subheadline.weight(.semibold))
                    // 写答案时只留问题的最后两行，给输入框和键盘腾地方。
                    .lineLimit(writing ? 2 : nil)
                    .truncationMode(.head)
            }
            if writing, let option = writeOption {
                composer(option)
            } else {
                VStack(spacing: 8) {
                    ForEach(Array(prompt.options.enumerated()), id: \.offset) { index, option in
                        if index == writeOption {
                            OptionButton(label: "Write Your Own Answer…", hint: "", systemImage: "pencil", pending: false) {
                                writing = true
                                composing = true
                            }
                        } else {
                            OptionButton(label: option.label, hint: option.hint, prominent: index == 0,
                                         pending: pending == index) { answer(index) }
                        }
                    }
                }
                .disabled(pending != nil)
            }
            HStack {
                if failed {
                    Text("The Mac's screen changed before your choice arrived.")
                        .font(.footnote)
                        .foregroundStyle(Palette.removedText)
                }
                Spacer()
                if !writing {
                    Button("Show Screen", systemImage: "terminal", action: showScreen)
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .padding(16)
        .fixedSize(horizontal: false, vertical: true)
    }

    private var heading: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Label(title, systemImage: "hand.raised.fill")
                .font(.headline)
                .labelStyle(TintedIcon())
                .fixedSize(horizontal: false, vertical: true)
            if let ask, let index = ask.index, ask.headers.count > 1 {
                Text("\(index + 1) of \(ask.headers.count)")
                    .font(.subheadline)
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
            }
        }
    }

    @ViewBuilder private var cornerButton: some View {
        if writing {
            Button("Cancel") { writing = false; composing = false }.font(.subheadline)
        } else {
            Button("Not Now", action: notNow).font(.subheadline)
        }
    }

    private var title: String {
        if plan != nil { return String(localized: "Review Plan") }
        if let ask { return ask.index.map { ask.headers[$0] } ?? String(localized: "Review Your Answers") }
        let title = prompt.title?.trimmingCharacters(in: CharacterSet(charactersIn: "☐☒✔ ")) ?? ""
        return title.isEmpty ? "\(terminal.agentName ?? "The agent") needs you" : title
    }

    /// A form's question is all the text between its tab row and its choices: the Mac splits a long
    /// question into body and question where it fails to rejoin lines of wide (CJK) characters.
    /// The review page has no question of its own.
    private var question: String? {
        guard let ask else { return prompt.question }
        guard ask.index != nil else { return nil }
        let lines = prompt.body + [prompt.question].compactMap { $0 }
        return lines.reduce("") { text, line in
            text.isEmpty || Self.wide(text.last) || Self.wide(line.first) ? text + line : text + " " + line
        }
    }

    private static func wide(_ character: Character?) -> Bool {
        guard let scalar = character?.unicodeScalars.first else { return false }
        return scalar.value >= 0x2E80
    }

    /// The form's free-text choice, which takes what is typed after picking it.
    private var writeOption: Int? {
        guard ask?.index != nil else { return nil }
        return prompt.options.firstIndex { $0.label.hasPrefix("Type something") }
    }

    /// Answers given on this phone to the questions before this one.
    private func answers(_ ask: AskStep, before index: Int) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(0..<index, id: \.self) { previous in
                if let answer = ask.answers[previous] { answerRow(ask.headers[previous], answer) }
            }
        }
        .font(.footnote)
    }

    private func answerRow(_ header: some StringProtocol, _ answer: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(header).foregroundStyle(.secondary)
            Text(answer)
                .fontWeight(.medium)
                .padding(.horizontal, 8)
                .padding(.vertical, 2)
                .background(Palette.fill, in: RoundedRectangle(cornerRadius: 8))
        }
    }

    /// The review page lists each answer as `Header:  answer`; a written note goes on its own line.
    /// The screen reader takes the last of these lines for the question.
    private func review(_ ask: AskStep) -> some View {
        let headers = Set(ask.headers)
        let lines = (prompt.body + [prompt.question].compactMap { $0 }).map { $0.trimmingCharacters(in: .whitespaces) }
        return VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                if let colon = line.firstIndex(of: ":"), headers.contains(String(line[..<colon])) {
                    answerRow(line[..<colon], line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces))
                } else if !line.isEmpty {
                    Text(line).foregroundStyle(.secondary)
                }
            }
        }
        .font(.footnote)
    }

    private func composer(_ option: Int) -> some View {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        return HStack(alignment: .bottom, spacing: 8) {
            TextField("Your Answer", text: $draft, axis: .vertical)
                .lineLimit(1...6)
                .focused($composing)
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(Palette.fill, in: RoundedRectangle(cornerRadius: 20))
            SendButton(enabled: !text.isEmpty && text.utf8.count <= sayLimit && pending == nil,
                       busy: pending != nil) { answer(option, writing: text) }
        }
    }

    /// Picks `option`; a written answer is pasted after it and entered, as typing it on the Mac would.
    private func answer(_ option: Int, writing text: String? = nil) {
        pending = option
        failed = false
        Task {
            var ok = await model.answer(option, of: prompt, in: terminal)
            if ok, let text { ok = await model.say(text, to: terminal) }
            if ok, let index = ask?.index {
                answered(index, text ?? prompt.options[option].label)
            }
            // 成功了就等 Mac 报告菜单没了或换了（会换掉这张卡）；一直没动静就解锁，可以再选。
            if ok { try? await Task.sleep(for: .seconds(5)) }
            guard pending == option else { return }
            pending = nil
            failed = !ok
        }
    }
}

private struct OptionButton: View {
    let label: String
    let hint: String
    var systemImage: String?
    var prominent = false
    let pending: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                if let systemImage { Image(systemName: systemImage).foregroundStyle(.secondary) }
                VStack(alignment: .leading, spacing: 2) {
                    // 去掉只对 Mac 键盘有用的快捷键提示，如 "(shift+tab)"。
                    Text(label.replacing(/\s*\((shift|ctrl|esc|tab)[^)]*\)$/, with: ""))
                        .fontWeight(prominent ? .semibold : .medium)
                        .foregroundStyle(systemImage == nil ? .primary : .secondary)
                    // 说明是 Mac 键盘操作（"shift+tab to …"）的不显示。
                    if !hint.isEmpty, hint.firstMatch(of: /^(shift|ctrl|esc|tab)\b/) == nil {
                        Text(hint)
                            .font(.caption)
                            .opacity(0.7)
                    }
                }
                .multilineTextAlignment(.leading)
                Spacer(minLength: 0)
                if pending { ProgressView() }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 11)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            // One prominent choice per card: the first, which is where the Mac's cursor starts.
            // It is filled; the others are only outlined.
            .background(prominent ? Palette.strongFill : .clear, in: RoundedRectangle(cornerRadius: 14))
            .overlay {
                if !prominent { RoundedRectangle(cornerRadius: 14).strokeBorder(Color(.separator), lineWidth: 0.5) }
            }
            .contentShape(RoundedRectangle(cornerRadius: 14))
        }
        .buttonStyle(.plain)
    }
}

private struct TintedIcon: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        HStack(spacing: 6) {
            configuration.icon.foregroundStyle(Palette.attention)
            configuration.title
        }
    }
}

/// A line of the menu's context; Claude Code shows a proposed edit as `12 -old` / `12 +new`.
private struct BodyLine: View {
    let line: String

    var body: some View {
        Text(line.isEmpty ? " " : line)
            .font(.caption.monospaced())
            .padding(.horizontal, 12)
            .padding(.vertical, 1)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(tint)
            .textSelection(.enabled)
    }

    private var tint: Color {
        guard let mark = line.firstMatch(of: /^\s*\d+\s([+-])/)?.1 else { return .clear }
        return mark == "+" ? Palette.addedFill : Palette.removedFill
    }
}
