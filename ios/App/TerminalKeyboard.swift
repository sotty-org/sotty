import SwiftUI
import UIKit

struct TerminalKeyboard: UIViewRepresentable {
    let text: (String) -> Void
    let key: (String) -> Void
    let paste: (String) -> Void
    func makeUIView(context: Context) -> TerminalTextView {
        let view = TerminalTextView(); view.onText = text; view.onKey = key; view.onPaste = paste; return view
    }
    func updateUIView(_ view: TerminalTextView, context: Context) { view.onText = text; view.onKey = key; view.onPaste = paste }
    static func dismantleUIView(_ view: TerminalTextView, coordinator: ()) { view.resignFirstResponder() }
}
final class TerminalTextView: UITextView, UITextViewDelegate {
    var onText: ((String) -> Void)?
    var onKey: ((String) -> Void)?
    var onPaste: ((String) -> Void)?
    var readPasteText: () -> String? = { UIPasteboard.general.string }
    private var suppressCommit = false
    override init(frame: CGRect, textContainer: NSTextContainer?) {
        super.init(frame: frame, textContainer: textContainer)
        delegate = self; font = .monospacedSystemFont(ofSize: 16, weight: .regular)
        autocorrectionType = .no; autocapitalizationType = .none; spellCheckingType = .no
        smartQuotesType = .no; smartDashesType = .no; smartInsertDeleteType = .no
        backgroundColor = .clear; returnKeyType = .default
        accessibilityLabel = "Terminal Input"; accessibilityHint = "Type to send text to the controlled terminal."
    }
    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { DispatchQueue.main.async { [weak self] in
            guard let self, self.window != nil else { return }; self.becomeFirstResponder()
        } }
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    override func insertText(_ text: String) {
        if text == "\n", markedTextRange == nil { onKey?("Enter"); return }
        super.insertText(text); flushCommittedText()
    }
    override func paste(_ sender: Any?) {
        guard let pasted = readPasteText(), !pasted.isEmpty else { return }
        // A system Paste / Cmd-V is a paste operation, never an IME text commit.
        suppressCommit = true
        text = ""
        super.unmarkText()
        suppressCommit = false
        onPaste?(pasted)
    }
    override func deleteBackward() {
        if markedTextRange != nil || !text.isEmpty { super.deleteBackward() } else { onKey?("Backspace") }
    }
    override func unmarkText() { super.unmarkText(); flushCommittedText() }
    func textViewDidChange(_ textView: UITextView) { flushCommittedText() }
    private func flushCommittedText() {
        guard !suppressCommit, markedTextRange == nil, !text.isEmpty else { return }
        let committed = text ?? ""; text = ""; onText?(committed)
    }
    override var keyCommands: [UIKeyCommand]? {
        [UIKeyCommand.inputUpArrow: "ArrowUp", UIKeyCommand.inputDownArrow: "ArrowDown", UIKeyCommand.inputLeftArrow: "ArrowLeft", UIKeyCommand.inputRightArrow: "ArrowRight", UIKeyCommand.inputEscape: "Escape", "\t": "Tab"].map { input, name in
            let command = UIKeyCommand(input: input, modifierFlags: [], action: #selector(specialKey(_:)))
            command.title = name; command.wantsPriorityOverSystemBehavior = true; return command
        }
    }
    @objc private func specialKey(_ command: UIKeyCommand) { onKey?(command.title) }
}
