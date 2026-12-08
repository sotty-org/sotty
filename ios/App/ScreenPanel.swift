import SwiftUI

/// The pane's screen as text, refreshed every second, with the keys a prompt asks for.
struct ScreenPanel: View {
    let terminal: Terminal
    @Environment(Model.self) private var model
    @State private var text: String?
    @State private var draft = ""

    private static let keys: [(label: String, key: String)] = [
        ("esc", "Escape"), ("tab", "Tab"), ("1", "1"), ("2", "2"), ("3", "3"),
        ("↑", "ArrowUp"), ("↓", "ArrowDown"), ("←", "ArrowLeft"), ("→", "ArrowRight"), ("return", "Enter"),
    ]

    var body: some View {
        VStack(spacing: 0) {
            ScrollView([.horizontal, .vertical]) {
                Text(text ?? "")
                    .font(.system(size: 11, design: .monospaced))
                    .fixedSize()
                    .padding(12)
                    .textSelection(.enabled)
            }
            .defaultScrollAnchor(.bottomLeading)
            .overlay { if text == nil { ProgressView() } }
            VStack(spacing: 8) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(Self.keys, id: \.key) { key in
                            Button(key.label) { model.press(key.key, in: terminal); refreshSoon() }
                                .font(.callout.monospaced())
                                .buttonStyle(.bordered)
                        }
                    }
                }
                HStack(spacing: 8) {
                    TextField("Type", text: $draft)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                        .background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 20))
                        .onSubmit(sendDraft)
                    Button("Send", action: sendDraft).disabled(draft.isEmpty)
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
