import SwiftUI

/// The pane's screen as text, refreshed every second, with the keys a prompt asks for.
struct ScreenPanel: View {
    let terminal: Terminal
    @Environment(Model.self) private var model
    @State private var text: String?
    @State private var draft = ""

    /// Two rows that fit a phone's width, so no key hides off screen.
    private static let keys: [[(label: String, key: String)]] = [
        [("esc", "Escape"), ("tab", "Tab"), ("1", "1"), ("2", "2"), ("3", "3"), ("4", "4")],
        [("←", "ArrowLeft"), ("↑", "ArrowUp"), ("↓", "ArrowDown"), ("→", "ArrowRight"), ("return", "Enter")],
    ]

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                // 终端比手机宽：长行在手机宽度处折行，不横着滚；整行的分隔线画成一条线，不折成几行。
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                        if line.count >= 3, line.allSatisfy({ "─━═╌▔▁".contains($0) }) {
                            Divider().padding(.vertical, 8)
                        } else {
                            Text(line.isEmpty ? " " : String(line))
                        }
                    }
                }
                .font(.system(size: 12, design: .monospaced))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(12)
                .textSelection(.enabled)
            }
            .defaultScrollAnchor(.bottom)
            .overlay { if text == nil { ProgressView() } }
            VStack(spacing: 8) {
                ForEach(Self.keys.indices, id: \.self) { row in
                    HStack(spacing: 6) {
                        ForEach(Self.keys[row], id: \.key) { key in
                            Button { model.press(key.key, in: terminal); refreshSoon() } label: {
                                Text(key.label)
                                    .lineLimit(1)
                                    .fixedSize()
                                    .frame(maxWidth: key.key == "Enter" ? nil : .infinity, minHeight: 32)
                                    .padding(.horizontal, key.key == "Enter" ? 6 : 0)
                            }
                            .font(.callout.monospaced())
                            .buttonStyle(.bordered)
                        }
                    }
                }
                HStack(alignment: .bottom, spacing: 8) {
                    TextField("Type", text: $draft)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                        .background(Palette.fill, in: RoundedRectangle(cornerRadius: 20))
                        .onSubmit(sendDraft)
                    SendButton(enabled: !draft.isEmpty, action: sendDraft)
                }
            }
            .padding()
            .background(.bar)
        }
        .task {
            while !Task.isCancelled {
                if let screen = await model.screen(of: terminal) { text = screen }
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    /// The screen's lines without the empty rows above its first text.
    private var lines: [Substring] {
        (text ?? "").split(separator: "\n", omittingEmptySubsequences: false)
            .drop { $0.allSatisfy(\.isWhitespace) }
            .map { $0 }
    }

    /// Typed text goes in as typed, then Enter.
    private func sendDraft() {
        guard !draft.isEmpty else { return }
        model.type(draft, in: terminal)
        model.press("Enter", in: terminal)
        draft = ""
        refreshSoon()
    }

    private func refreshSoon() {
        Task {
            try? await Task.sleep(for: .milliseconds(150))
            if let screen = await model.screen(of: terminal) { text = screen }
        }
    }
}
