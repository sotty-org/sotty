import SwiftUI
import UIKit
import SottyClientCore

@MainActor final class TerminalInputSession {
    weak var receiver: TerminalTextView?
    func cancelComposition() { receiver?.cancelComposition() }
}

/// A hidden text view that owns the software keyboard, IME composition and hardware key presses.
struct TerminalKeyboard: UIViewRepresentable {
    let session: TerminalInputSession
    let terminal: UInt64
    let focused: Bool
    let focusChanged: (Bool) -> Void
    let compositionChanged: (String) -> Void
    let text: (String) -> Void
    /// Named keys from the software keyboard (Enter, Backspace) and hardware presses with modifiers.
    let key: (String, KeyModifiers) -> Void
    let paste: (String) -> Void
    var optionAsAlt = true
    func makeUIView(context: Context) -> TerminalTextView {
        let view = TerminalTextView(); session.receiver = view; return view
    }
    func updateUIView(_ view: TerminalTextView, context: Context) {
        if view.terminal != terminal { view.cancelComposition(); view.terminal = terminal }
        view.onText = text; view.onKey = key; view.onPaste = paste
        view.onComposition = compositionChanged; view.onFocus = focusChanged
        view.optionAsAlt = optionAsAlt
        view.wantsFocus = focused
        view.updateFocus()
    }
    static func dismantleUIView(_ view: TerminalTextView, coordinator: ()) { view.wantsFocus = false; view.cancelComposition(); _ = view.resignFirstResponder() }
}

extension KeyModifiers {
    init(_ flags: UIKeyModifierFlags) {
        self = []
        if flags.contains(.shift) { insert(.shift) }
        if flags.contains(.alternate) { insert(.alt) }
        if flags.contains(.control) { insert(.control) }
        if flags.contains(.command) { insert(.super) }
    }
}

final class TerminalTextView: UITextView, UITextViewDelegate {
    var onText: ((String) -> Void)?
    var onKey: ((String, KeyModifiers) -> Void)?
    var onPaste: ((String) -> Void)?
    var onComposition: ((String) -> Void)?
    var onFocus: ((Bool) -> Void)?
    var terminal: UInt64?
    var wantsFocus = false
    var optionAsAlt = true
    var readPasteText: () -> String? = { UIPasteboard.general.string }
    private var suppressCommit = false
    private var handledPresses = Set<UIPress>()
    override init(frame: CGRect, textContainer: NSTextContainer?) {
        super.init(frame: frame, textContainer: textContainer)
        delegate = self; font = .monospacedSystemFont(ofSize: 16, weight: .regular)
        autocorrectionType = .no; autocapitalizationType = .none; spellCheckingType = .no
        smartQuotesType = .no; smartDashesType = .no; smartInsertDeleteType = .no
        backgroundColor = .clear; textColor = .clear; tintColor = .clear; returnKeyType = .default
        keyboardAppearance = .dark
        isAccessibilityElement = false
        textContainerInset = .zero; isScrollEnabled = false
        // The key bar replaces the shortcut bar above the software keyboard.
        inputAssistantItem.leadingBarButtonGroups = []; inputAssistantItem.trailingBarButtonGroups = []
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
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
            else if !self.wantsFocus, self.isFirstResponder { _ = self.resignFirstResponder() }
        }
    }
    func textViewDidBeginEditing(_ textView: UITextView) { onFocus?(true) }
    func textViewDidEndEditing(_ textView: UITextView) { onFocus?(false); onComposition?("") }
    override func insertText(_ text: String) {
        if text == "\n", markedTextRange == nil { onKey?("Enter", []); return }
        super.insertText(text); flushCommittedText()
    }
    override func paste(_ sender: Any?) {
        guard let pasted = readPasteText(), !pasted.isEmpty else { return }
        suppressCommit = true; text = ""; super.unmarkText(); suppressCommit = false
        onComposition?(""); onPaste?(pasted)
    }
    override func deleteBackward() {
        if markedTextRange != nil || !text.isEmpty { super.deleteBackward(); flushCommittedText() } else { onKey?("Backspace", []) }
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

    // MARK: Hardware keyboard

    /// Named keys go through key commands, which repeat while held. Every Shift/Alt/Ctrl
    /// combination is registered so modified arrows and Shift-Tab reach the terminal.
    private static let commandInputs: [(String, String)] = [
        (UIKeyCommand.inputUpArrow, "ArrowUp"), (UIKeyCommand.inputDownArrow, "ArrowDown"),
        (UIKeyCommand.inputLeftArrow, "ArrowLeft"), (UIKeyCommand.inputRightArrow, "ArrowRight"),
        (UIKeyCommand.inputEscape, "Escape"), ("\t", "Tab"),
        (UIKeyCommand.inputHome, "Home"), (UIKeyCommand.inputEnd, "End"),
        (UIKeyCommand.inputPageUp, "PageUp"), (UIKeyCommand.inputPageDown, "PageDown"), (UIKeyCommand.inputDelete, "Delete"),
    ]
    private static let modifierCombos: [UIKeyModifierFlags] = {
        let base: [UIKeyModifierFlags] = [.shift, .alternate, .control]
        return (0..<8).map { mask in base.enumerated().reduce(into: UIKeyModifierFlags()) { if mask & (1 << $1.offset) != 0 { $0.formUnion($1.element) } } }
    }()
    private static let commands: [UIKeyCommand] = {
        var list: [UIKeyCommand] = []
        for (input, name) in commandInputs {
            for flags in modifierCombos {
                let command = UIKeyCommand(input: input, modifierFlags: flags, action: #selector(namedKey(_:)))
                command.title = name; command.wantsPriorityOverSystemBehavior = true
                list.append(command)
            }
        }
        // Return and Backspace without modifiers stay with the text system.
        for (input, name) in [("\r", "Enter"), ("\u{8}", "Backspace")] {
            for flags in modifierCombos.dropFirst() {
                let command = UIKeyCommand(input: input, modifierFlags: flags, action: #selector(namedKey(_:)))
                command.title = name; command.wantsPriorityOverSystemBehavior = true
                list.append(command)
            }
        }
        return list
    }()
    override var keyCommands: [UIKeyCommand]? { markedTextRange == nil ? Self.commands : nil }
    @objc private func namedKey(_ command: UIKeyCommand) { onKey?(command.title, KeyModifiers(command.modifierFlags)) }

    /// Ctrl and Alt with a character key. Plain typing, Command shortcuts and composition fall through.
    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var rest = Set<UIPress>()
        for press in presses {
            if let key = press.key, HardwareKeyMap.named[key.keyCode.rawValue] == nil,
               case .key(let name, let mods)? = HardwareKeyMap.map(usage: key.keyCode.rawValue, ignoringModifiers: key.charactersIgnoringModifiers,
                                                                  modifiers: KeyModifiers(key.modifierFlags), composing: markedTextRange != nil,
                                                                  optionAsAlt: optionAsAlt) {
                handledPresses.insert(press)
                onKey?(name, KeyModifiers(rawValue: mods))
            } else { rest.insert(press) }
        }
        if !rest.isEmpty { super.pressesBegan(rest, with: event) }
    }
    private func unhandled(_ presses: Set<UIPress>) -> Set<UIPress> {
        let rest = presses.subtracting(handledPresses)
        return rest
    }
    override func pressesChanged(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        let rest = unhandled(presses); if !rest.isEmpty { super.pressesChanged(rest, with: event) }
    }
    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        let rest = unhandled(presses); handledPresses.subtract(presses)
        if !rest.isEmpty { super.pressesEnded(rest, with: event) }
    }
    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        let rest = unhandled(presses); handledPresses.subtract(presses)
        if !rest.isEmpty { super.pressesCancelled(rest, with: event) }
    }
}
