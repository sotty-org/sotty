// 不显示的系统文本编辑状态：使用 AppKit 的文字/选区操作，所有像素由 Rust 绘制。
import AppKit

@MainActor
final class SettingsTextEditor: NSObject, NSTextViewDelegate {
    let textView = NSTextView(frame: NSRect(x:0, y:0, width:10000, height:30))
    private(set) var id: String?
    var rect = NSRect.zero
    var changed: () -> Void = {}
    private var updating = false
    private var anchor = 0
    private let history = UndoManager()
    func undoManager(for view: NSTextView) -> UndoManager? { history }

    override init() {
        super.init()
        textView.isRichText = false
        textView.isFieldEditor = true
        textView.allowsUndo = true
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.font = .systemFont(ofSize:13)
        textView.delegate = self
    }
    func begin(id: String, text: String, selectAll: Bool) {
        updating = true
        self.id = id
        textView.string = text
        textView.undoManager?.removeAllActions()
        let count = text.utf16.count
        textView.setSelectedRange(NSRange(location:selectAll ? 0 : count, length:selectAll ? count : 0))
        updating = false
    }
    func end() {
        updating = true
        id = nil
        textView.unmarkText()
        updating = false
    }
    func textDidChange(_ notification: Notification) { if !updating { changed() } }
    func textViewDidChangeSelection(_ notification: Notification) { if !updating { changed() } }

    private func index(at x: CGFloat) -> Int {
        let text = textView.string as NSString
        let font = textView.font ?? .systemFont(ofSize:13)
        var index = 0, previous: CGFloat = 0
        while index < text.length {
            let next = NSMaxRange(text.rangeOfComposedCharacterSequence(at:index))
            let width = (text.substring(to:next) as NSString).size(withAttributes:[.font:font]).width
            if x - 8 < (previous + width) / 2 { return index }
            previous = width; index = next
        }
        return text.length
    }
    func placeCaret(at x: CGFloat) {
        anchor = index(at:x)
        textView.setSelectedRange(NSRange(location:anchor,length:0))
    }
    func selectTo(_ x: CGFloat) {
        let end = index(at:x)
        textView.setSelectedRange(NSRange(location:min(anchor,end),length:abs(anchor-end)))
    }
}

extension DrawnSettingsView: NSTextInputClient {
    func insertText(_ string: Any, replacementRange: NSRange) {
        guard editor.id != nil else { return }
        let plain = (string as? NSAttributedString)?.string ?? (string as? String) ?? ""
        // 设置输入是单行，粘贴/听写的换行不成为下一条设置动作。
        let text = plain.replacingOccurrences(of:"\r",with:" ").replacingOccurrences(of:"\n",with:" ")
        editor.textView.insertText(text, replacementRange:replacementRange)
        editingChanged()
    }
    func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        guard editor.id != nil else { return }
        editor.textView.setMarkedText(string, selectedRange:selectedRange, replacementRange:replacementRange)
        editingChanged()
    }
    func unmarkText() {
        guard editor.id != nil else { return }
        editor.textView.unmarkText(); editingChanged()
    }
    func hasMarkedText() -> Bool { editor.id != nil && editor.textView.hasMarkedText() }
    func markedRange() -> NSRange { editor.id == nil ? NSRange(location:NSNotFound,length:0) : editor.textView.markedRange() }
    func selectedRange() -> NSRange { editor.id == nil ? NSRange(location:NSNotFound,length:0) : editor.textView.selectedRange() }
    func validAttributesForMarkedText() -> [NSAttributedString.Key] { [.underlineStyle] }
    func attributedSubstring(forProposedRange range: NSRange, actualRange: NSRangePointer?) -> NSAttributedString? {
        guard editor.id != nil, let storage = editor.textView.textStorage,
              range.location != NSNotFound, range.location <= storage.length else { return nil }
        let r = NSRange(location:range.location,length:min(range.length,storage.length-range.location))
        actualRange?.pointee = r
        return storage.attributedSubstring(from:r)
    }
    func characterIndex(for point: NSPoint) -> Int { editor.id == nil ? NSNotFound : editor.textView.selectedRange().location }
    func firstRect(forCharacterRange range: NSRange, actualRange: NSRangePointer?) -> NSRect {
        guard editor.id != nil else { return .zero }
        actualRange?.pointee = range
        // Rust 更新的编辑框坐标随滚动/缩放刷新；候选窗保持在当前控件下方。
        return screenRect(editor.rect)
    }
    override func doCommand(by selector: Selector) {
        guard editor.id != nil else { return }
        switch NSStringFromSelector(selector) {
        case "insertNewline:", "insertNewlineIgnoringFieldEditor:": finishEditing(commit:true)
        case "insertTab:": finishEditing(commit:true); input(["type":"key","key":"tab"])
        case "insertBacktab:": finishEditing(commit:true); input(["type":"key","key":"backtab"])
        case "cancelOperation:":
            if editor.textView.hasMarkedText() { editor.textView.unmarkText(); editingChanged() }
            else { finishEditing(commit:false) }
        default: editor.textView.doCommand(by:selector); editingChanged()
        }
    }
}
