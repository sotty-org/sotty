// 拖放（kelp.h 的 kelp_window_drop_files、kelp_window_drop_text）：文件或文字拖到终端上松开，
// Rust 粘进落点下面的 pane，不改焦点。第一版不收只有图片数据的和 file promise。
// 本进程拖出来的 tab 和 pane（kelp.h 的"tab 和 pane 的拖放"）也落在这个 view 上：收不收、插到哪
// 一格都问 Rust（kelp_window_drop_hover），插入线由 Rust 画。

import AppKit
import CKelp

/// pasteboard 里能放进终端的东西。
enum DropContent: Equatable {
    /// 文件 URL。有它时只交文件：Finder 拖文件时也带文字。
    case files([URL])
    /// 第一项文字（别的 app 里选中的文字、浏览器拖出来的链接）。只带 URL、不带文字时是 URL 的文字。
    case text(String)

    /// TerminalView 注册的类型。
    static let types: [NSPasteboard.PasteboardType] = [.fileURL, .URL, .string]

    private static let fileURLsOnly: [NSPasteboard.ReadingOptionKey: Any] = [
        .urlReadingFileURLsOnly: true
    ]

    /// 能不能放。拖动途中每次移动都问，只看类型，不读内容。
    static func accepts(_ board: NSPasteboard) -> Bool {
        if board.canReadObject(forClasses: [NSURL.self], options: fileURLsOnly) { return true }
        return !isPromise(board) && board.availableType(from: [.string, .URL]) != nil
    }

    /// 松开时读内容。没有能放的（空的文字也算没有）时 nil。
    static func read(_ board: NSPasteboard) -> DropContent? {
        if let urls = board.readObjects(forClasses: [NSURL.self], options: fileURLsOnly) as? [URL],
            !urls.isEmpty
        {
            return .files(urls)
        }
        guard !isPromise(board) else { return nil }
        if let text = board.string(forType: .string), !text.isEmpty { return .text(text) }
        // 只带 URL、不带文字的拖动（【待验证】有没有浏览器这样拖）：交 URL 的文字。
        if let url = (board.readObjects(forClasses: [NSURL.self]) as? [URL])?.first {
            return .text(url.absoluteString)
        }
        return nil
    }

    /// file promise（Mail 附件、照片）：文件要等放下以后才写出来，第一版不收。它带着的文字（文件名
    /// 之类）也不交，免得粘进去的不是用户想要的。
    private static func isPromise(_ board: NSPasteboard) -> Bool {
        let promised = NSFilePromiseReceiver.readableDraggedTypes.map {
            NSPasteboard.PasteboardType($0)
        }
        return board.availableType(from: promised) != nil
    }
}

/// 本进程拖出来的 tab 或 pane（BEGIN_TAB_DRAG、BEGIN_PANE_DRAG 开的会话）。
enum ChromeDrop: Equatable {
    case tab(UInt64)
    case pane(UInt64)

    /// TerminalView 另外注册的类型。两种都不带 .string，不会被当成文字粘进终端。
    static let types = [TabDrag.type, PaneDrag.type]

    /// 别的东西、别的进程的拖动返回 nil。
    init?(_ info: NSDraggingInfo) {
        if let tab = TabDrag.tab(in: info) {
            self = .tab(tab)
        } else if let pane = PaneDrag.pane(in: info) {
            self = .pane(pane)
        } else {
            return nil
        }
    }

    /// kelp_window_drop_hover 的 kind。
    var kind: UInt8 {
        switch self {
        case .tab: UInt8(KELP_DROP_TAB)
        case .pane: UInt8(KELP_DROP_PANE)
        }
    }
}

extension TerminalView {
    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        dropOperation(sender)
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        dropOperation(sender)
    }

    /// Rust 清掉插入线。拖的是文件、文字时 Rust 没有插入线，什么也不做。
    override func draggingExited(_ sender: NSDraggingInfo?) {
        input?.dropExit()
    }

    /// 开着 sheet（确认、提示）时 Rust 不收，指针也不带 + 号。别的拒收（pane 已退出、路径不合
    /// 要求）要等松开才知道。tab 和 pane 收不收由 Rust 判断（挂着 sheet 时也是 Rust 拒）。
    private func dropOperation(_ sender: NSDraggingInfo) -> NSDragOperation {
        if let item = ChromeDrop(sender) {
            let point = topLeft(convert(sender.draggingLocation, from: nil))
            return input?.dropHover(item, at: point) != nil ? .move : []
        }
        return window?.attachedSheet == nil && DropContent.accepts(sender.draggingPasteboard) ? .copy : []
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let point = topLeft(convert(sender.draggingLocation, from: nil))
        // tab 和 pane：在松手的地方再问一次插到哪（自动滚动可能刚滚过），不收时返回 false：
        // pane 的拖动图像滑回原处，tab 的直接消失（TabDrag.swift 的 beginTabDrag）。
        if let item = ChromeDrop(sender) {
            guard let input, let index = input.dropHover(item, at: point) else { return false }
            input.drop(item, at: index)
            return true
        }
        guard let input, let content = DropContent.read(sender.draggingPasteboard) else {
            return false
        }
        // 被 Rust 拒了（确认框开着、pane 已经退出、路径不合要求）时返回 false：系统把拖的东西
        // 动画回原处。
        switch content {
        case let .files(urls): return input.dropFiles(urls, at: point)
        case let .text(text): return input.dropText(text, at: point)
        }
    }
}
