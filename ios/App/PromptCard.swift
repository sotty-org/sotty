import SwiftUI

/// The menu the agent waits on (a permission, a question, a plan to approve), as buttons. Each
/// choice presses on the Mac exactly what picking it there would; the Mac presses nothing if its
/// screen no longer shows this menu.
struct PromptCard: View {
    let prompt: Prompt
    let terminal: Terminal
    /// The plan being approved, from the session log: the screen shows only part of it.
    let plan: String?
    let showScreen: () -> Void
    let notNow: () -> Void
    @Environment(Model.self) private var model
    @State private var pending: Int?
    @State private var failed = false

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
        .onChange(of: prompt.key) { pending = nil; failed = false }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: 12) {
            // 大字号下一行放不下时 Not Now 换到标题下面，不把标题挤断。
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline) { heading; Spacer(); notNowButton }
                VStack(alignment: .leading, spacing: 6) { heading; notNowButton }
            }
            if let plan {
                ScrollView { MarkdownView(text: plan).padding(12) }
                    .frame(maxHeight: 240)
                    .fixedSize(horizontal: false, vertical: true)
                    .background(Palette.surface, in: RoundedRectangle(cornerRadius: 10))
            } else if !prompt.body.isEmpty {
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
            if let question = prompt.question {
                Text(question).font(.subheadline.weight(.semibold))
            }
            VStack(spacing: 8) {
                ForEach(Array(prompt.options.enumerated()), id: \.offset) { index, option in
                    OptionButton(option: option, prominent: index == 0, pending: pending == index) { answer(index) }
                        .disabled(pending != nil)
                }
            }
            HStack {
                if failed {
                    Text("The Mac's screen changed before your choice arrived.")
                        .font(.footnote)
                        .foregroundStyle(Palette.removedText)
                }
                Spacer()
                Button("Show Screen", systemImage: "terminal", action: showScreen)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(16)
        .fixedSize(horizontal: false, vertical: true)
    }

    private var heading: some View {
        Label(title, systemImage: "hand.raised.fill")
            .font(.headline)
            .labelStyle(TintedIcon())
            .fixedSize(horizontal: false, vertical: true)
    }

    private var notNowButton: some View {
        Button("Not Now", action: notNow).font(.subheadline)
    }

    private var title: String {
        if plan != nil { return String(localized: "Review Plan") }
        let title = prompt.title?.trimmingCharacters(in: CharacterSet(charactersIn: "☐☒✔ ")) ?? ""
        return title.isEmpty ? "\(terminal.agentName ?? "The agent") needs you" : title
    }

    private func answer(_ option: Int) {
        pending = option
        failed = false
        Task {
            let ok = await model.answer(option, of: prompt, in: terminal)
            // 成功了就等 Mac 报告菜单没了或换了（会换掉这张卡）；一直没动静就解锁，可以再选。
            if ok { try? await Task.sleep(for: .seconds(5)) }
            guard pending == option else { return }
            pending = nil
            failed = !ok
        }
    }
}

private struct OptionButton: View {
    let option: Choice
    let prominent: Bool
    let pending: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    // 去掉只对 Mac 键盘有用的快捷键提示，如 "(shift+tab)"。
                    Text(option.label.replacing(/\s*\((shift|ctrl|esc|tab)[^)]*\)$/, with: ""))
                        .fontWeight(prominent ? .semibold : .medium)
                    // 说明是 Mac 键盘操作（"shift+tab to …"）的不显示。
                    if !option.hint.isEmpty, option.hint.firstMatch(of: /^(shift|ctrl|esc|tab)\b/) == nil {
                        Text(option.hint)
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
