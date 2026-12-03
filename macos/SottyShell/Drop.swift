// 拖放（sotty.h 的 sotty_window_drop_files、sotty_window_drop_text）：文件或文字拖到终端上松开，
// Rust 粘进落点下面的 pane，不改焦点。第一版不收只有图片数据的和 file promise。
// 本进程拖出来的 tab 和 pane（sotty.h 的"tab 和 pane 的拖放"）也落在这个 view 上：收不收、插到哪
// 一格都问 Rust（sotty_window_drop_hover），插入线由 Rust 画。

import AppKit
import CSotty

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

    /// tab 或 pane 的编号。
    var id: UInt64 {
        switch self {
        case let .tab(id), let .pane(id): id
        }
    }

    /// 开会话时 pasteboard 里放的：只有编号。
    var pasteboardItem: NSPasteboardItem {
        switch self {
        case let .tab(tab): TabDrag.pasteboardItem(tab)
        case let .pane(pane): PaneDrag(pane: pane, rect: .zero, title: "").pasteboardItem
        }
    }

    /// sotty_window_drop_hover、sotty_window_drop_perform 的 kind。
    var kind: UInt8 {
        switch self {
        case .tab: UInt8(SOTTY_DROP_TAB)
        case .pane: UInt8(SOTTY_DROP_PANE)
        }
    }
}

/// sotty_window_drop_hover 的回答（SOTTY_DROP_* 标志位）。空的是不收。
struct DropHover: OptionSet {
    let rawValue: UInt32
    /// 收：指针带 .move。
    static let accept = DropHover(rawValue: UInt32(SOTTY_DROP_ACCEPT))
    /// 指针在 tab 条上，Rust 在那里画被拖的东西：藏起系统的拖动图像。
    static let hideImage = DropHover(rawValue: UInt32(SOTTY_DROP_HIDE_IMAGE))
}

extension TerminalView {
    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        // 上一次离开时系统已经把图像换回会话的那张（NSDragging.h）。
        dragImageHidden = false
        return dropOperation(sender)
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        dropOperation(sender)
    }

    /// Rust 清掉提示。拖的是文件、文字时 Rust 没有提示，什么也不做。藏起的图像系统自己换回来：
    /// 目标改的图像只在指针在目标上时有效（NSDragging.h）。
    override func draggingExited(_ sender: NSDraggingInfo?) {
        dragImageHidden = false
        (sender?.draggingSource as? TerminalWindowController)?.flushSessionImage()
        input?.dropExit()
    }

    /// 开着 sheet（确认、提示）时 Rust 不收，指针也不带 + 号。别的拒收（pane 已退出、路径不合
    /// 要求）要等松开才知道。tab 和 pane 收不收由 Rust 判断（挂着 sheet 时也是 Rust 拒）。
    private func dropOperation(_ sender: NSDraggingInfo) -> NSDragOperation {
        if let item = ChromeDrop(sender) {
            let point = topLeft(convert(sender.draggingLocation, from: nil))
            let hover = input?.dropHover(item, at: point) ?? []
            hideDragImage(hover.contains(.hideImage), sender)
            return hover.contains(.accept) ? .move : []
        }
        return window?.attachedSheet == nil && DropContent.accepts(sender.draggingPasteboard) ? .copy : []
    }

    /// 拖动图像的锚点（sotty-10 定，2026-10-25）：指针落在图像里的比例位置，开会话时定下，之后不变。
    /// 拖 tab 时是指针在被拖的 tab 里的比例位置（手抓在 tab 左边 20%、中间高度，就落在图像左边 20%、
    /// 中间高度）；拖 pane 时是顶边中间（抓手的位置）。开会话时带了缩略图、先用标题图后来换成缩略图，
    /// 都按这一条放：换图只变大小，指针在图像里的位置不跳。放回藏起的图像也一样（DragImage.frame）。
    ///
    /// 图像分两层（NSDragging.h）：会话的图像（源窗口设的）和目标在 draggingUpdated 里改的，后者只在
    /// 指针在目标上时有效，离开时换回会话的。中途换图（DRAG_IMAGE）时源窗口改会话那层；图像藏着时先不改
    /// （免得露出来），记成待换，到这里放回、离开时再改（TerminalWindowController.flushSessionImage）。
    ///
    /// 藏起或放回拖动图像，变了才改。放回用源窗口记下的图像。源窗口没记着图像时不藏：藏了就放不回去。
    private func hideDragImage(_ hide: Bool, _ sender: NSDraggingInfo) {
        guard hide != dragImageHidden,
            let original = (sender.draggingSource as? TerminalWindowController)?.dragImage
        else { return }
        let at = convert(sender.draggingLocation, from: nil)
        sender.enumerateDraggingItems(
            options: [], for: self, classes: [NSPasteboardItem.self], searchOptions: [:]
        ) { item, _, _ in
            if hide {
                // 没有图像的一项（NSDraggingItem.h 的 imageComponentsProvider）。
                item.imageComponentsProvider = nil
            } else {
                item.setDraggingFrame(original.frame(at: at), contents: original.image)
            }
        }
        dragImageHidden = hide
        if !hide { (sender.draggingSource as? TerminalWindowController)?.flushSessionImage() }
    }

    /// tab 和 pane：松手时 Rust 当场画出结果，不要图像飞过去的动画（sotty.h）。AppKit 在
    /// prepareForDragOperation 和 performDragOperation 之间看这个值（NSDragging.h）。
    override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool {
        if ChromeDrop(sender) != nil { sender.animatesToDestination = false }
        return true
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let point = topLeft(convert(sender.draggingLocation, from: nil))
        // tab 和 pane：Rust 按松手的位置自己再算一次落点（自动滚动可能刚滚过），不收时返回 false：
        // 拖动图像直接消失，不滑回原处（TabDrag.swift 的 beginTabDrag、PaneDrag.swift 的 beginPaneDrag）。
        if let item = ChromeDrop(sender) {
            return input?.dropPerform(item, at: point) ?? false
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
