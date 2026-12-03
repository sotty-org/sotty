// 拖 pane（sotty.h 的 BEGIN_PANE_DRAG；docs/design/macos-shell.md）：在 Rust 画的抓手（pane 顶边中间的
// 三个点）上按下、拖过 4 pt，Rust 在那次 sotty_window_mouse_move 里发 BEGIN_PANE_DRAG，Swift 当场用这次
// leftMouseDragged 开拖动会话。之后同一个 tab 里重排、拖到自己或别的窗口的 tab 条上都是这一个会话，
// 源窗口自己的 view 也是目标；Esc 由会话取消。pasteboard 里只有 pane 的编号；只收本进程发起的拖动
// （draggingSource 是终端窗口的控制器），松在不收的地方（包括 app 外面）什么也不做，图像不滑回去，和
// tab 一样。落在哪里、做什么由指针下面那个窗口的 view 问 Rust（Drop.swift 的 ChromeDrop）；会话结束时
// 源窗口调 sotty_window_drag_end。拖动图像是 Rust 画的缩略图（DragImage），没有时用标题图。

import AppKit
import CSotty

/// BEGIN_PANE_DRAG 的数据，拷出来的（指针只在效果回调期间有效）。
struct PaneDrag: Equatable {
    var pane: UInt64
    /// 整个 pane，pt，原点在 view 左上角。
    var rect: CGRect
    /// 没有缩略图时拖动图像上的字。不写进日志（sotty.h）。
    var title: String
    /// Rust 画的缩略图，拷出来的。画不出来时 nil。
    var thumb: CGImage?

    init(pane: UInt64, rect: CGRect, title: String, thumb: CGImage? = nil) {
        self.pane = pane
        self.rect = rect
        self.title = title
        self.thumb = thumb
    }

    init(_ c: sotty_pane_drag_s) {
        self.init(
            pane: c.pane, rect: CGRect(x: c.rect.x, y: c.rect.y, width: c.rect.w, height: c.rect.h),
            title: Clipboard.string(c.title),
            thumb: DragImage.thumbnail(c.thumb, width: c.thumb_w, height: c.thumb_h, stride: c.thumb_stride))
    }

    /// pasteboard 的类型，内容是 pane 编号的十进制文字。
    static let type = NSPasteboard.PasteboardType("com.sotty.pane")

    var pasteboardItem: NSPasteboardItem {
        let item = NSPasteboardItem()
        item.setString(String(pane), forType: Self.type)
        return item
    }

    /// 拖过来的是本进程的哪个 pane。别的进程的拖动（draggingSource 是 nil）、别的东西都返回 nil。
    static func pane(in info: NSDraggingInfo) -> UInt64? {
        guard info.draggingSource is TerminalWindowController,
            let text = info.draggingPasteboard.string(forType: type)
        else { return nil }
        return UInt64(text)
    }

    /// 拖动图像：有缩略图用缩略图，没有时是 tab 那么大的一块，写着 pane 的标题。scale 是窗口的
    /// backingScaleFactor（缩略图是物理像素）。
    func image(scale: CGFloat) -> NSImage {
        thumb.map { DragImage.image($0, scale: scale) } ?? Self.image(title: title, width: rect.width)
    }

    /// 拖动图像：宽 width（夹到 80–240 pt）、高 28 pt 的圆角块，写着 title。拖 tab 也用它。
    static func image(title: String, width: CGFloat) -> NSImage {
        let size = NSSize(width: min(max(width, 80), 240), height: 28)
        return NSImage(size: size, flipped: false) { bounds in
            NSColor.windowBackgroundColor.withAlphaComponent(0.9).setFill()
            NSBezierPath(roundedRect: bounds.insetBy(dx: 1, dy: 1), xRadius: 6, yRadius: 6).fill()
            NSColor.separatorColor.setStroke()
            NSBezierPath(roundedRect: bounds.insetBy(dx: 1, dy: 1), xRadius: 6, yRadius: 6).stroke()
            let font = NSFont.systemFont(ofSize: NSFont.systemFontSize(for: .small))
            let style = NSMutableParagraphStyle()
            style.alignment = .center
            style.lineBreakMode = .byTruncatingTail
            let text = NSAttributedString(
                string: title,
                attributes: [.font: font, .foregroundColor: NSColor.labelColor, .paragraphStyle: style])
            let height = text.size().height
            text.draw(
                in: NSRect(x: 8, y: (bounds.height - height) / 2, width: bounds.width - 16, height: height))
            return true
        }
    }
}

/// 拖动会话的图像（源窗口开会话时记下，会话结束时清掉）：指针在 tab 条上时目标窗口藏起它
/// （SOTTY_DROP_HIDE_IMAGE），离开 tab 条时照这个放回去（Drop.swift）。
struct DragImage {
    var image: NSImage
    /// 指针落在图像的哪个比例位置：x 从左边、y 从下边算，0...1（规则见 Drop.swift 的"拖动图像的锚点"）。
    var anchor: CGPoint
    /// 图像现在摆多大（pt）。一般就是 image 的大小；从小长到大的过程中（DragGrowth）是中间的大小，
    /// 图像缩放着画。
    var size: NSSize

    init(image: NSImage, anchor: CGPoint, size: NSSize? = nil) {
        self.image = image
        self.anchor = anchor
        self.size = size ?? image.size
    }

    /// 指针在 pointer（view 的坐标，不翻转）时图像的 frame：指针落在图像的 anchor 比例位置上。
    func frame(at pointer: NSPoint) -> NSRect {
        NSRect(
            x: pointer.x - anchor.x * size.width, y: pointer.y - anchor.y * size.height, width: size.width,
            height: size.height)
    }

    /// 拖 tab 的锚点：指针在被拖的 tab 里的比例位置。rect 是 sotty.h 的坐标（pt，原点在左上角），
    /// top 是指针换成同一坐标系的位置；夹到 0...1，tab 没有宽高时取中间。
    static func anchor(_ top: CGPoint, in rect: CGRect) -> CGPoint {
        func fraction(_ v: CGFloat, _ start: CGFloat, _ length: CGFloat) -> CGFloat {
            length > 0 ? min(max((v - start) / length, 0), 1) : 0.5
        }
        // y 换成从下边算。
        return CGPoint(
            x: fraction(top.x, rect.minX, rect.width), y: 1 - fraction(top.y, rect.minY, rect.height))
    }

    /// 拖 pane 的锚点：顶边中间，和抓手在 pane 上的位置一样（开会话时指针刚离开抓手 4 pt）。
    static let paneAnchor = CGPoint(x: 0.5, y: 1)

    /// sotty.h 的缩略图拷成 CGImage：按 R、G、B、A 四个字节排，不透明，sRGB（和窗口 layer 一样）。
    /// 指针只在效果回调期间有效，这里整块拷走。NULL、宽高是 0、一行的字节数不够时 nil。
    static func thumbnail(
        _ pixels: UnsafePointer<UInt8>?, width: UInt32, height: UInt32, stride: UInt32
    ) -> CGImage? {
        guard let pixels, width > 0, height > 0, UInt64(stride) >= UInt64(width) * 4,
            let space = CGColorSpace(name: CGColorSpace.sRGB)
        else { return nil }
        let data = Data(bytes: pixels, count: Int(stride) * Int(height))
        guard let provider = CGDataProvider(data: data as CFData) else { return nil }
        // 字节序用默认的（大端，R、G、B、X），不加 byteOrder32Little。
        return CGImage(
            width: Int(width), height: Int(height), bitsPerComponent: 8, bitsPerPixel: 32,
            bytesPerRow: Int(stride), space: space,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue), provider: provider,
            decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }

    /// 缩略图做成拖动图像：物理像素除以 scale 换成 pt，裁成圆角，描一圈分隔线色的边。
    static func image(_ thumb: CGImage, scale: CGFloat) -> NSImage {
        let scale = max(scale, 1)
        let size = NSSize(width: CGFloat(thumb.width) / scale, height: CGFloat(thumb.height) / scale)
        return NSImage(size: size, flipped: false) { bounds in
            let shape = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 8, yRadius: 8)
            NSGraphicsContext.saveGraphicsState()
            shape.addClip()
            NSGraphicsContext.current?.cgContext.draw(thumb, in: bounds)
            NSGraphicsContext.restoreGraphicsState()
            NSColor.separatorColor.setStroke()
            shape.stroke()
            return true
        }
    }
}

extension TerminalWindowController: NSDraggingSource {
    /// 这次按下的事件。测试换掉：进程内合成的事件不经过 NSApp，currentEvent 是 nil。
    static var currentEvent: () -> NSEvent? = { NSApp.currentEvent }
    /// 开拖动会话，开了返回 true。最后一个参数：取消或松在不收的地方时，拖动图像滑不滑回起点（tab 和
    /// pane 都不滑，见 TabDrag.swift 的 beginTabDrag 和 beginPaneDrag）。测试换成记录调用：
    /// 真的拖动要等真的鼠标松开。view 不在显示着的窗口里时不开，见 openDraggingSession。
    static var beginDraggingSession: (NSView, [NSDraggingItem], NSEvent, NSDraggingSource, Bool) -> Bool = {
        view, items, event, source, slidesBack in
        guard view.window?.isVisible == true else { return false }
        return openDraggingSession(view, items, event, source, slidesBack)
    }
    /// 真的开会话。用户只能在显示着的窗口里拖；测试的窗口都不显示，哪个用例忘了换掉
    /// beginDraggingSession 也走不到这里（【实测】2026-10-23 走到过一次：xctest 停在 NSCoreDragManager
    /// 里等真的鼠标松开，停了 3 个小时）。测试换成计数的，查不显示的窗口走不到这里。
    static var openDraggingSession: (NSView, [NSDraggingItem], NSEvent, NSDraggingSource, Bool) -> Bool = {
        let session = $0.beginDraggingSession(with: $1, event: $2, source: $3)
        session.animatesToStartingPositionsOnCancelOrFail = $4
        // 中途换图（DRAG_IMAGE）要用。
        ($3 as? TerminalWindowController)?.dragSession = session
        return true
    }
    /// 把会话的拖动图像换成 dragImage。测试换成计数的：NSDraggingSession 建不出来。
    static var replaceSessionImage: (TerminalWindowController) -> Void = { $0.replaceSessionImage() }
    /// 屏幕上这一点最上面的窗口号。测试换掉：不显示的窗口不在屏幕上。
    static var windowNumberAt: (NSPoint) -> Int = {
        NSWindow.windowNumber(at: $0, belowWindowWithWindowNumber: 0)
    }

    func draggingSession(
        _ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext
    ) -> NSDragOperation {
        Self.dragOperations(context)
    }

    /// 只在 app 里能放：拖到 Finder、别的 app 上不行，松手就取消（pane）或开新窗口（tab，TabDrag.swift）。
    static func dragOperations(_ context: NSDraggingContext) -> NSDragOperation {
        context == .withinApplication ? .move : []
    }

    func draggingSession(
        _ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation
    ) {
        sessionEnded(at: screenPoint, operation: operation)
    }

    /// 拖动会话结束了（pane 和 tab 都走这里；测试直接调，NSDraggingSession 建不出来）。拖的是 tab
    /// 时先看要不要开新窗口（TabDrag.swift），再告诉 Rust 拖完了（sotty.h：所有结局都调，开新窗口的
    /// 要在 sotty_tab_move_to_new_window 之后），最后补报指针。
    func sessionEnded(at screenPoint: NSPoint, operation: NSDragOperation) {
        stopGrowth()
        dragImage = nil
        dragItem = nil
        dragSession = nil
        sessionImageStale = false
        if let tab = draggedTab {
            draggedTab = nil
            tabDragEnded(tab, at: screenPoint, dropped: operation != [])
        }
        dragEnd()
        dragEnded(at: screenPoint)
    }

    /// sotty_window_drag_end。窗口已经关了（tab、pane 挪走以后拆空了）时 handle 是 nil，不调：Rust
    /// 释放窗口时自己收尾。
    func dragEnd() {
        guard let handle else { return }
        sotty_window_drag_end(handle)
    }

    /// 拖动期间 view 收不到移动事件：Rust 还当指针停在抓手上（光标是张开的手）。松手时按落点上最上面
    /// 的终端窗口补一次：是这个窗口，就在 view 里报移动、在外面报离开；是别的终端窗口，这个窗口报
    /// 离开，那个窗口按那一点报（它的分隔线、抓手、链接上的光标当场就对）；不是终端窗口，只报离开。
    /// 不能按这个窗口报移动：Rust 会按被盖住的抓手、分隔线改全局光标。窗口已经关了（pane 挪走以后
    /// 拆空了）时 handle 是 nil，mouseMove、mouseExit 什么也不做。
    func dragEnded(at screenPoint: NSPoint) {
        if runtime?.dragSource === self { runtime?.dragSource = nil }
        let number = Self.windowNumberAt(screenPoint)
        let top =
            number == window.windowNumber
            ? self : runtime?.windows.first { $0.window.windowNumber == number }
        if top !== self { mouseExit() }
        top?.pointerMoved(toScreen: screenPoint)
    }

    /// 指针在屏幕上的 screenPoint：在 view 里报移动，不在报离开。
    private func pointerMoved(toScreen screenPoint: NSPoint) {
        let point = view.convert(window.convertPoint(fromScreen: screenPoint), from: nil)
        if view.bounds.contains(point) {
            mouseMove(at: view.topLeft(point), mods: 0)
        } else {
            mouseExit()
        }
    }

    /// BEGIN_PANE_DRAG：还在 leftMouseDragged 的处理里（sotty_window_mouse_move 的派发），
    /// NSApp.currentEvent 就是这次拖动。指针落在拖动图像的顶边中间（paneAnchor）。取消、松在不收的
    /// 地方时图像不滑回起点（sotty.h）：pane 本来就没动，Rust 当场画出原样。拖动会话开了就返回，拖动
    /// 在之后的事件里进行。拖动期间 Runtime 留着自己：AppKit 没说会不会留着来源，而拖动途中窗口可能关掉
    /// （别的 pane 退出了，被拖的 pane 成了 tab 里唯一的一个，整个 tab 挪走，窗口空了）。开不了会话
    /// （窗口没显示、当前事件不是这个窗口的拖动）时当场告诉 Rust 拖完了：sotty.h 允许在这次效果回调里调。
    func beginPaneDrag(_ drag: PaneDrag) {
        guard let event = Self.currentEvent(), event.type == .leftMouseDragged, event.window === window
        else {
            dragEnd()
            return
        }
        let image = drag.image(scale: window.backingScaleFactor)
        let dragImage = DragImage(image: image, anchor: DragImage.paneAnchor)
        if beginSession(.pane(drag.pane), dragImage, event: event, slidesBack: false) {
            runtime?.dragSource = self
        } else {
            dragEnd()
        }
    }

    /// 开拖动会话，开了就记下拖的是什么和图像（dragItem、dragImage）。图像摆在 frame（view 的坐标）；
    /// 没给时指针落在图像的锚点上。
    func beginSession(
        _ drag: ChromeDrop, _ image: DragImage, frame: NSRect? = nil, event: NSEvent, slidesBack: Bool
    ) -> Bool {
        let item = NSDraggingItem(pasteboardWriter: drag.pasteboardItem)
        let pointer = view.convert(event.locationInWindow, from: nil)
        item.setDraggingFrame(frame ?? image.frame(at: pointer), contents: image.image)
        guard Self.beginDraggingSession(view, [item], event, self, slidesBack) else { return false }
        dragItem = drag
        dragImage = image
        return true
    }

    /// DRAG_IMAGE：缩略图画好了。像素只在这次回调期间有效，先拷下来（Debug 构建设了
    /// SOTTY_FAKE_THUMB_DELAY_MS 时晚一点再用）。
    func dragImageArrived(_ c: sotty_drag_image_s) {
        guard
            let thumb = DragImage.thumbnail(c.thumb, width: c.thumb_w, height: c.thumb_h, stride: c.thumb_stride)
        else { return }
        let (kind, id) = (c.kind, c.id)
        if let delay = Self.fakeThumbDelay {
            let timer = Timer(timeInterval: delay, repeats: false) { [weak self] _ in
                MainActor.assumeIsolated { self?.useDragImage(thumb, kind: kind, id: id) }
            }
            RunLoop.main.add(timer, forMode: .common)
            return
        }
        useDragImage(thumb, kind: kind, id: id)
    }

    /// 换成缩略图。kind、id 对不上正在拖的东西、会话已经结束（dragItem 是 nil）时不管。新图沿用原来的
    /// 锚点（Drop.swift 的"拖动图像的锚点"），先按现在的大小摆，再长到缩略图的大小（DragGrowth.swift）。
    func useDragImage(_ thumb: CGImage, kind: UInt8, id: UInt64) {
        guard let item = dragItem, item.kind == kind, item.id == id, let old = dragImage else { return }
        let image = DragImage.image(thumb, scale: window.backingScaleFactor)
        dragImage = DragImage(image: image, anchor: old.anchor, size: old.size)
        growDragImage(to: image.size)
    }

    /// 会话的图像换成 dragImage 现在的样子。哪个窗口正藏着图像时只记下，放回时再换
    /// （flushSessionImage），免得改了会话那层把藏着的图露出来。
    func showSessionImage() {
        if (runtime?.windows ?? [self]).contains(where: { $0.view.dragImageHidden }) {
            sessionImageStale = true
        } else {
            Self.replaceSessionImage(self)
        }
    }

    /// 有待换的图像时换掉会话的（目标放回藏起的图像、指针离开目标时调）。
    func flushSessionImage() {
        guard sessionImageStale else { return }
        sessionImageStale = false
        Self.replaceSessionImage(self)
    }

    /// 真的换会话的图像：源窗口这一层，坐标是这个 view 的。
    func replaceSessionImage() {
        guard let session = dragSession, let image = dragImage else { return }
        let pointer = view.convert(window.convertPoint(fromScreen: session.draggingLocation), from: nil)
        session.enumerateDraggingItems(
            options: [], for: view, classes: [NSPasteboardItem.self], searchOptions: [:]
        ) { item, _, _ in
            item.setDraggingFrame(image.frame(at: pointer), contents: image.image)
        }
    }
}
