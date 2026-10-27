import SwiftUI
import UIKit

@MainActor final class TerminalInputSession: ObservableObject {
    weak var receiver: TerminalTextView?
    func cancelComposition() { receiver?.cancelComposition() }
}

struct TerminalKeyboard: UIViewRepresentable {
    let session: TerminalInputSession
    let terminal: UInt64
    let focused: Bool
    let focusChanged: (Bool) -> Void
    let compositionChanged: (String) -> Void
    let text: (String) -> Void
    let key: (String) -> Void
    let paste: (String) -> Void
    func makeUIView(context: Context) -> TerminalTextView {
        let view = TerminalTextView(); session.receiver = view; return view
    }
    func updateUIView(_ view: TerminalTextView, context: Context) {
        if view.terminal != terminal { view.cancelComposition(); view.terminal = terminal }
        view.onText = text; view.onKey = key; view.onPaste = paste
        view.onComposition = compositionChanged; view.onFocus = focusChanged
        view.wantsFocus = focused
        view.updateFocus()
    }
    static func dismantleUIView(_ view: TerminalTextView, coordinator: ()) { view.wantsFocus = false; view.cancelComposition(); view.resignFirstResponder() }
}
final class TerminalTextView: UITextView, UITextViewDelegate {
    var onText: ((String) -> Void)?
    var onKey: ((String) -> Void)?
    var onPaste: ((String) -> Void)?
    var onComposition: ((String) -> Void)?
    var onFocus: ((Bool) -> Void)?
    var terminal: UInt64?
    var wantsFocus = false
    var readPasteText: () -> String? = { UIPasteboard.general.string }
    private var suppressCommit = false
    override init(frame: CGRect, textContainer: NSTextContainer?) {
        super.init(frame: frame, textContainer: textContainer)
        delegate = self; font = .monospacedSystemFont(ofSize: 16, weight: .regular)
        autocorrectionType = .no; autocapitalizationType = .none; spellCheckingType = .no
        smartQuotesType = .no; smartDashesType = .no; smartInsertDeleteType = .no
        backgroundColor = .clear; textColor = .clear; tintColor = .clear; returnKeyType = .default
        isAccessibilityElement = false
        textContainerInset = .zero; isScrollEnabled = false
    }
    func cancelComposition() {
        suppressCommit = true; text = ""; super.unmarkText(); suppressCommit = false
        onComposition?("")
    }
    override func resignFirstResponder() -> Bool {
        cancelComposition()
        suppressCommit = true
        let resigned = super.resignFirstResponder()
        suppressCommit = false
        return resigned
    }
    override func didMoveToWindow() { super.didMoveToWindow(); updateFocus() }
    func updateFocus() {
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            if self.wantsFocus, self.window != nil, !self.isFirstResponder { self.becomeFirstResponder() }
            else if !self.wantsFocus, self.isFirstResponder { self.resignFirstResponder() }
        }
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    func textViewDidBeginEditing(_ textView: UITextView) { onFocus?(true) }
    func textViewDidEndEditing(_ textView: UITextView) { onFocus?(false); onComposition?("") }
    override func insertText(_ text: String) {
        if text == "\n", markedTextRange == nil { onKey?("Enter"); return }
        super.insertText(text); flushCommittedText()
    }
    override func paste(_ sender: Any?) {
        guard let pasted = readPasteText(), !pasted.isEmpty else { return }
        suppressCommit = true; text = ""; super.unmarkText(); suppressCommit = false
        onComposition?(""); onPaste?(pasted)
    }
    override func deleteBackward() {
        if markedTextRange != nil || !text.isEmpty { super.deleteBackward(); flushCommittedText() } else { onKey?("Backspace") }
    }
    override func setMarkedText(_ markedText: String?, selectedRange: NSRange) {
        super.setMarkedText(markedText, selectedRange: selectedRange); flushCommittedText()
    }
    override func unmarkText() { super.unmarkText(); flushCommittedText() }
    func textViewDidChange(_ textView: UITextView) { flushCommittedText() }
    private func flushCommittedText() {
        guard !suppressCommit else { return }
        if markedTextRange != nil { onComposition?(text ?? ""); return }
        onComposition?("")
        guard !text.isEmpty else { return }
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
