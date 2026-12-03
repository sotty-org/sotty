// TerminalView 把 NSEvent 交给 TerminalInput。窗口只建不显示，activationPolicy 是 prohibited；事件在
// 进程内合成，经 NSWindow.sendEvent 交给自己的窗口，不发给系统（AGENTS.md）。

import AppKit
import CSotty
import QuartzCore
import XCTest

@testable import SottyShell

@MainActor
final class Recorder: TerminalInput {
    var keys: [KeyFields] = []
    var equivalents: [KeyFields] = []
    var takesEquivalent = false
    func performKeyEquivalent(_ key: KeyFields) -> Bool {
        equivalents.append(key)
        return takesEquivalent
    }
    var buttons: [(press: Bool, button: UInt8, point: CGPoint, clicks: UInt8)] = []
    var moves: [CGPoint] = []
    var resizes: [(size: CGSize, scale: CGFloat)] = []
    var liveResizes: [Bool] = []
    var onResize: () -> Void = {}
    /// 按键、预编辑、提交按顺序记成一行行文字（TextInputTests 用）。
    var log: [String] = []
    var imeRect: NSRect?
    var began = 0
    var hasSelection = false
    var selection: String?
    /// 为 true 时 keyBegan 也记进 log（只有看先后的测试要）。
    var logsBegan = false

    func key(_ key: KeyFields) {
        keys.append(key)
        let text = key.text ?? String(format: "#%02X", key.keycode)
        log.append("key \(text)" + (key.composing ? " composing" : ""))
    }
    func imePreedit(_ text: String?, selected: NSRange) {
        log.append(text.map { "preedit \($0) \(selected.location),\(selected.length)" } ?? "preedit clear")
    }
    func imeCommit(_ text: String) { log.append("commit \(text)") }
    func selectionText() -> String? { selection }
    /// 无障碍快照（屏幕文字、光标、选区、编号），和被问了几次。nil 时 a11yView 返回 nil。
    var visible: String? = ""
    var cursor: Int?
    var selected: NSRange?
    var stamp: UInt64 = 1
    var visibleAsked = 0
    func a11yView() -> A11yView? {
        visibleAsked += 1
        return visible.map { A11yView(text: $0, stamp: stamp, cursor: cursor, selection: selected) }
    }
    /// 按范围、按点的查询，一次一行："rect 编号 位置,长度"、"index 编号 x,y"。编号对不上 stamp 时 nil。
    var queries: [String] = []
    var rect = CGRect(x: 10, y: 20, width: 8, height: 16)
    var index = 0
    func a11yRect(stamp: UInt64, range: NSRange) -> CGRect? {
        queries.append("rect \(stamp) \(range.location),\(range.length)")
        return stamp == self.stamp ? rect : nil
    }
    func a11yIndex(stamp: UInt64, at point: CGPoint) -> Int? {
        queries.append("index \(stamp) \(Int(point.x)),\(Int(point.y))")
        return stamp == self.stamp ? index : nil
    }
    /// tab 条、侧栏（ChromeAccessibilityTests）：Rust 给的 chrome，被问了几次，交回去的动作。
    var tabs = TabSnapshot.empty
    var chrome: A11yChrome?
    var chromeAsked = 0
    var performed: [String] = []
    var performTakes = true
    func a11yChrome() -> A11yChrome? {
        chromeAsked += 1
        return chrome
    }
    func a11yPerform(kind: UInt8, id: UInt64, action: UInt8) -> Bool {
        performed.append("\(kind) \(id) \(action)")
        return performTakes
    }
    /// 拖放，一次一行："files x,y 路径|路径" 或 "text x,y 文字"。
    var drops: [String] = []
    /// Rust 粘了没有。
    var dropTaken = true
    func dropFiles(_ urls: [URL], at point: CGPoint) -> Bool {
        drops.append("files \(Int(point.x)),\(Int(point.y)) " + urls.map(\.path).joined(separator: "|"))
        return dropTaken
    }
    func dropText(_ text: String, at point: CGPoint) -> Bool {
        drops.append("text \(Int(point.x)),\(Int(point.y)) \(text)")
        return dropTaken
    }
    /// 拖 tab、pane 时 Rust 的回答：空的是不收。
    var hover: DropHover = []
    func dropHover(_ item: ChromeDrop, at point: CGPoint) -> DropHover {
        drops.append("hover \(item) \(Int(point.x)),\(Int(point.y))")
        return hover
    }
    func dropExit() { drops.append("exit") }
    /// 松手时 Rust 收了没有。
    var performTaken = true
    func dropPerform(_ item: ChromeDrop, at point: CGPoint) -> Bool {
        drops.append("drop \(item) \(Int(point.x)),\(Int(point.y))")
        return performTaken
    }
    func keyBegan() {
        began += 1
        if logsBegan { log.append("began") }
    }
    func mouseButton(press: Bool, button: UInt8, mods: UInt32, at point: CGPoint, clickCount: UInt8) {
        buttons.append((press, button, point, clickCount))
    }
    func mouseMove(at point: CGPoint, mods: UInt32) { moves.append(point) }
    var exits = 0
    func mouseExit() { exits += 1 }
    func scroll(
        at point: CGPoint, dx: Double, dy: Double, precise: Bool, phase: UInt8,
        momentumPhase: UInt8, mods: UInt32
    ) {}
    func resize(size: CGSize, scale: CGFloat) {
        resizes.append((size, scale))
        onResize()
    }
    func liveResize(_ active: Bool) { liveResizes.append(active) }
}

@MainActor
final class TerminalViewTests: XCTestCase {
    var window: NSWindow!
    var view: TerminalView!
    var recorder: Recorder!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 300),
            styleMask: [.titled, .resizable, .fullSizeContentView], backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        view = TerminalView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        window.contentView = view
        XCTAssertTrue(window.makeFirstResponder(view))
        recorder = Recorder()
        view.input = recorder
        XCTAssertFalse(window.isVisible)
    }

    override func tearDown() async throws {
        view.input = nil
        window.close()
        XCTAssertFalse(window.isVisible, "the tests never show a window")
    }

    func key(_ type: NSEvent.EventType, _ code: UInt16, _ chars: String, flags: NSEvent.ModifierFlags = [])
        -> NSEvent
    {
        NSEvent.keyEvent(
            with: type, location: .zero, modifierFlags: flags, timestamp: 0,
            windowNumber: window.windowNumber, context: nil, characters: chars,
            charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code)!
    }

    func testKeysReachTheInput() {
        window.sendEvent(key(.keyDown, 0, "a"))
        window.sendEvent(key(.keyUp, 0, "a"))
        window.sendEvent(key(.keyDown, 0x24, "\r"))
        XCTAssertEqual(recorder.keys.map(\.keycode), [0, 0, 0x24])
        XCTAssertEqual(
            recorder.keys.map(\.action),
            [SOTTY_ACTION_PRESS, SOTTY_ACTION_RELEASE, SOTTY_ACTION_PRESS].map { UInt8($0.rawValue) })
        XCTAssertEqual(recorder.keys.map(\.text), ["a", "a", "\r"])
    }

    func testCommandBindingsReachTheCoreBeforeTheInputMethod() {
        var interpreted = 0
        view.interpret = { _ in interpreted += 1 }
        recorder.takesEquivalent = true
        XCTAssertTrue(view.performKeyEquivalent(with: key(.keyDown, 0x0B, "b", flags: [.command, .shift])))
        XCTAssertEqual(recorder.equivalents.count, 1)
        XCTAssertEqual(recorder.equivalents.first?.mods, UInt32(SOTTY_MOD_SUPER | SOTTY_MOD_SHIFT))
        XCTAssertTrue(recorder.keys.isEmpty)
        XCTAssertEqual(interpreted, 0)
        XCTAssertEqual(recorder.began, 0, "a rejected equivalent must not reset composition state")

        recorder.takesEquivalent = false
        XCTAssertFalse(view.performKeyEquivalent(with: key(.keyDown, 0x0B, "b", flags: .command)))
        XCTAssertEqual(recorder.equivalents.count, 2)
        XCTAssertTrue(recorder.keys.isEmpty, "an unbound equivalent is not sent to the PTY here")
    }

    func testEquivalentsPreserveRepeatAndComposition() throws {
        recorder.takesEquivalent = true
        view.markedText = "ni"
        let repeated = try XCTUnwrap(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 0,
            windowNumber: window.windowNumber, context: nil, characters: "t",
            charactersIgnoringModifiers: "t", isARepeat: true, keyCode: 0x11))
        XCTAssertTrue(view.performKeyEquivalent(with: repeated))
        XCTAssertEqual(recorder.equivalents.first?.action, UInt8(SOTTY_ACTION_REPEAT.rawValue))
        XCTAssertEqual(recorder.equivalents.first?.composing, true)
    }

    func testEquivalentsDoNotStealNativeFieldInput() {
        recorder.takesEquivalent = true
        let field = NSTextField(frame: NSRect(x: 10, y: 10, width: 100, height: 24))
        view.addSubview(field)
        XCTAssertTrue(window.makeFirstResponder(field))
        XCTAssertTrue(window.firstResponder is NSText)
        _ = view.performKeyEquivalent(with: key(.keyDown, 0x00, "a", flags: .command))
        XCTAssertTrue(recorder.equivalents.isEmpty)
        XCTAssertTrue(window.makeFirstResponder(view))
        _ = view.performKeyEquivalent(with: key(.keyUp, 0x08, "c", flags: .command))
        _ = view.performKeyEquivalent(with: key(.keyDown, 0x08, "c", flags: .control))
        XCTAssertTrue(recorder.equivalents.isEmpty)
    }

    func testModifierKeysReachTheInput() {
        let shift = NSEvent.ModifierFlags(
            rawValue: NSEvent.ModifierFlags.shift.rawValue | KeyTranslation.leftShift)
        window.sendEvent(key(.flagsChanged, 0x38, "", flags: shift))
        window.sendEvent(key(.flagsChanged, 0x38, ""))
        XCTAssertEqual(
            recorder.keys.map(\.action),
            [SOTTY_ACTION_PRESS, SOTTY_ACTION_RELEASE].map { UInt8($0.rawValue) })
        XCTAssertEqual(recorder.keys.first?.mods, UInt32(SOTTY_MOD_SHIFT))
    }

    func testResizingReportsPointsAndScale() {
        window.setContentSize(NSSize(width: 640, height: 480))
        let last = recorder.resizes.last
        XCTAssertEqual(last?.size, CGSize(width: 640, height: 480))
        XCTAssertEqual(last?.scale, window.backingScaleFactor)
    }

    /// wgpu 直接画进 backing layer（SOTTY_SURFACE_CA_METAL_LAYER）。它的 scale 跟着窗口，在推给 Rust
    /// 之前设好。
    func testTheBackingLayerIsAMetalLayerAtTheWindowScale() {
        XCTAssertTrue(view.layer is CAMetalLayer)
        XCTAssertTrue(view.metalLayer === view.layer)
        XCTAssertEqual(view.metalLayer.contentsScale, window.backingScaleFactor)
        view.metalLayer.contentsScale = 0.5
        var seen: CGFloat?
        let layer = view.metalLayer
        recorder.onResize = { seen = layer.contentsScale }
        view.viewDidChangeBackingProperties()
        XCTAssertEqual(view.metalLayer.contentsScale, window.backingScaleFactor)
        XCTAssertEqual(seen, window.backingScaleFactor, "set before Rust is told")
    }

    /// 拖窗口边缘的开始和结束交给 Rust（拖动期间网格停在开始拖时的位置）。真的拖动要用户来做，这里直接调
    /// AppKit 会调的那两个方法。
    func testLiveResizeStartAndEndReachRust() {
        view.viewWillStartLiveResize()
        view.viewDidEndLiveResize()
        XCTAssertEqual(recorder.liveResizes, [true, false])
    }

    func testMousePositionsAreTopLeftPoints() {
        let down = NSEvent.mouseEvent(
            with: .leftMouseDown, location: NSPoint(x: 10, y: 20), modifierFlags: [],
            timestamp: 0, windowNumber: window.windowNumber, context: nil, eventNumber: 0,
            clickCount: 2, pressure: 1)!
        view.mouseDown(with: down)
        let drag = NSEvent.mouseEvent(
            with: .leftMouseDragged, location: NSPoint(x: 30, y: 40), modifierFlags: [],
            timestamp: 0, windowNumber: window.windowNumber, context: nil, eventNumber: 0,
            clickCount: 1, pressure: 1)!
        view.mouseDragged(with: drag)
        XCTAssertEqual(recorder.buttons.first?.press, true)
        XCTAssertEqual(recorder.buttons.first?.button, 0)
        XCTAssertEqual(recorder.buttons.first?.clicks, 2)
        XCTAssertEqual(recorder.buttons.first?.point, CGPoint(x: 10, y: view.bounds.height - 20))
        XCTAssertEqual(recorder.moves, [CGPoint(x: 30, y: view.bounds.height - 40)])
    }

    // MARK: Services

    /// 有选区、只发送字符串时 view 才接 Services；文字写进服务给的 pasteboard（这里是私有的）。
    func testServicesGetTheSelection() {
        func takes(_ send: NSPasteboard.PasteboardType?, _ back: NSPasteboard.PasteboardType?) -> Bool {
            (view.validRequestor(forSendType: send, returnType: back) as? TerminalView) === view
        }
        XCTAssertFalse(takes(.string, nil), "no selection")
        recorder.hasSelection = true
        XCTAssertTrue(takes(.string, nil))
        XCTAssertFalse(takes(.string, .string), "nothing comes back into a terminal")
        XCTAssertFalse(takes(.png, nil))
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        // 只选中了空白：有选区，没有文字。
        XCTAssertFalse(view.writeSelection(to: board, types: [.string]))
        recorder.selection = "ls -la"
        XCTAssertFalse(view.writeSelection(to: board, types: [.png]))
        XCTAssertTrue(view.writeSelection(to: board, types: [.string]))
        XCTAssertEqual(board.string(forType: .string), "ls -la")
    }

    // MARK: 拖放

    /// 只实现用得到的两样：pasteboard 和位置（窗口坐标）。
    final class Drag: NSObject, NSDraggingInfo {
        let draggingPasteboard: NSPasteboard
        var draggingLocation: NSPoint
        /// 拖动的来源：本进程开的拖动才有，别的进程的是 nil。
        let draggingSource: Any?
        @MainActor init(_ board: NSPasteboard, at location: NSPoint, source: Any? = nil) {
            draggingPasteboard = board
            draggingLocation = location
            draggingSource = source
        }
        var draggingDestinationWindow: NSWindow? { nil }
        var draggingSourceOperationMask: NSDragOperation { .every }
        var draggedImageLocation: NSPoint { .zero }
        var draggedImage: NSImage? { nil }
        var draggingSequenceNumber: Int { 1 }
        func slideDraggedImage(to screenPoint: NSPoint) {}
        var draggingFormation: NSDraggingFormation = .default
        var animatesToDestination = false
        var numberOfValidItemsForDrop = 1
        /// 拖动的各项（目标改图像时交给 block），enumerated 数调了几次。
        var items: [NSDraggingItem] = []
        var enumerated = 0
        func enumerateDraggingItems(
            options enumOpts: NSDraggingItemEnumerationOptions = [], for view: NSView?,
            classes classArray: [AnyClass], searchOptions: [NSPasteboard.ReadingOptionKey: Any] = [:],
            using block: (NSDraggingItem, Int, UnsafeMutablePointer<ObjCBool>) -> Void
        ) {
            enumerated += 1
            var stop: ObjCBool = false
            for (index, item) in items.enumerated() {
                block(item, index, &stop)
                if stop.boolValue { break }
            }
        }
        var springLoadingHighlight: NSSpringLoadingHighlight { .none }
        func resetSpringLoading() {}
    }

    /// 有文件 URL 只交文件；没有时交第一项文字；只有图片、file promise、空的都不收。位置换成原点
    /// 在左上角。pasteboard 是私有的，不碰通用剪贴板。
    func testDropsFilesOrText() {
        XCTAssertEqual(
            Set(view.registeredDraggedTypes), [.fileURL, .URL, .string, TabDrag.type, PaneDrag.type])
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let drag = Drag(board, at: NSPoint(x: 30, y: 260))
        func offer(_ fill: () -> Void) -> (entered: NSDragOperation, updated: NSDragOperation, taken: Bool) {
            board.clearContents()
            fill()
            return (view.draggingEntered(drag), view.draggingUpdated(drag), view.performDragOperation(drag))
        }

        let text = offer { board.setString("echo hi", forType: .string) }
        XCTAssertEqual(text.entered, .copy)
        XCTAssertEqual(text.updated, .copy)
        XCTAssertTrue(text.taken)
        // Finder 拖文件：文件 URL 和文字都有，只交文件，一次交完。
        let files = offer {
            board.writeObjects([
                URL(fileURLWithPath: "/tmp/a b") as NSURL, URL(fileURLWithPath: "/etc/hosts") as NSURL,
            ])
            board.addTypes([.string], owner: nil)
            board.setString("a b", forType: .string)
        }
        XCTAssertEqual(files.entered, .copy)
        XCTAssertTrue(files.taken)
        XCTAssertEqual(recorder.drops, ["text 30,40 echo hi", "files 30,40 /tmp/a b|/etc/hosts"])

        // 浏览器拖链接：URL 和文字都有，URL 不是文件，当文字交。
        recorder.drops = []
        let link = offer {
            let item = NSPasteboardItem()
            item.setString("https://example.com/a", forType: .URL)
            item.setString("https://example.com/a", forType: .string)
            board.writeObjects([item])
        }
        XCTAssertEqual(link.entered, .copy)
        XCTAssertTrue(link.taken)
        XCTAssertEqual(recorder.drops, ["text 30,40 https://example.com/a"])
        // 只带 URL、不带文字：交 URL 的文字。
        recorder.drops = []
        let bare = offer {
            let item = NSPasteboardItem()
            item.setString("https://example.com/b", forType: .URL)
            board.writeObjects([item])
        }
        XCTAssertEqual(bare.entered, .copy)
        XCTAssertTrue(bare.taken)
        XCTAssertEqual(recorder.drops, ["text 30,40 https://example.com/b"])

        recorder.drops = []
        let image = offer { board.setData(Data([0x89, 0x50, 0x4E, 0x47]), forType: .png) }
        XCTAssertEqual(image.entered, [])
        XCTAssertEqual(image.updated, [])
        XCTAssertFalse(image.taken)
        let promise = NSPasteboard.PasteboardType(NSFilePromiseReceiver.readableDraggedTypes[0])
        let promised = offer {
            board.declareTypes([promise, .string], owner: nil)
            board.setData(Data(), forType: promise)
            board.setString("Invoice.pdf", forType: .string)
        }
        XCTAssertEqual(promised.entered, [])
        XCTAssertFalse(promised.taken)
        XCTAssertFalse(offer { board.setString("", forType: .string) }.taken, "empty text")
        XCTAssertFalse(offer {}.taken, "nothing")
        XCTAssertEqual(recorder.drops, [])

        // Rust 没粘（确认框开着、pane 已经退出）：照它的结果返回 false。
        recorder.dropTaken = false
        XCTAssertFalse(offer { board.setString("echo hi", forType: .string) }.taken)
        XCTAssertFalse(offer { board.writeObjects([URL(fileURLWithPath: "/tmp") as NSURL]) }.taken)
        XCTAssertEqual(recorder.drops.count, 2)
    }

    /// 本进程拖出来的 tab、pane：收不收问 input（Rust），收时给 .move；松手交给 input，原样返回它的
    /// 结果，不再先问一次。别的进程拖来的同类型（没有来源）、不是终端窗口拖来的不当 tab、pane，也不当
    /// 文字。松手前关掉飞过去的动画（文件、文字不管）。离开时告诉 input。
    func testTabsAndPanesAskWhereTheyLand() {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let source = TerminalWindowController(contentSize: NSSize(width: 200, height: 100), runtime: nil)
        defer { source.detach() }
        func offer(_ item: NSPasteboardItem, source: Any? = source) -> (NSDragOperation, Bool) {
            board.clearContents()
            board.writeObjects([item])
            let drag = Drag(board, at: NSPoint(x: 30, y: 260), source: source)
            return (view.draggingUpdated(drag), view.performDragOperation(drag))
        }
        let pane = PaneDrag(pane: 9, rect: .zero, title: "")

        recorder.hover = .accept
        XCTAssertTrue(offer(TabDrag.pasteboardItem(7)) == (.move, true))
        XCTAssertTrue(offer(pane.pasteboardItem) == (.move, true))
        XCTAssertEqual(
            recorder.drops,
            ["hover tab(7) 30,40", "drop tab(7) 30,40", "hover pane(9) 30,40", "drop pane(9) 30,40"])

        recorder.drops = []
        recorder.hover = []
        recorder.performTaken = false
        XCTAssertTrue(offer(TabDrag.pasteboardItem(7)) == ([], false), "Rust refuses")
        XCTAssertEqual(recorder.drops, ["hover tab(7) 30,40", "drop tab(7) 30,40"])
        recorder.hover = .hideImage
        XCTAssertTrue(offer(TabDrag.pasteboardItem(7)).0 == [], "no accept, no move")

        recorder.drops = []
        recorder.hover = .accept
        recorder.performTaken = true
        XCTAssertTrue(offer(TabDrag.pasteboardItem(7), source: nil) == ([], false), "another process")
        XCTAssertTrue(offer(TabDrag.pasteboardItem(7), source: NSObject()) == ([], false), "not a terminal window")
        XCTAssertTrue(offer(pane.pasteboardItem, source: NSObject()) == ([], false), "not a terminal window")
        XCTAssertEqual(recorder.drops, [])

        board.clearContents()
        board.writeObjects([TabDrag.pasteboardItem(7)])
        let drag = Drag(board, at: NSPoint(x: 30, y: 260), source: source)
        drag.animatesToDestination = true
        XCTAssertTrue(view.prepareForDragOperation(drag))
        XCTAssertFalse(drag.animatesToDestination)
        board.clearContents()
        board.setString("echo hi", forType: .string)
        drag.animatesToDestination = true
        XCTAssertTrue(view.prepareForDragOperation(drag))
        XCTAssertTrue(drag.animatesToDestination, "text keeps the system animation")

        view.draggingExited(nil)
        XCTAssertEqual(recorder.drops, ["exit"])
    }

    /// 指针在 tab 条上（Rust 回答带 hideImage）时藏起拖动图像，离开 tab 条放回源窗口记下的那张，和
    /// 指针的相对位置不变；回答没变时不再改。离开 view 再进来时从"没藏"算起（系统已经换回来了）。
    /// 源窗口没记着图像时不藏：藏了就放不回去。
    func testTheDragImageHidesOverTheStrip() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        board.writeObjects([TabDrag.pasteboardItem(7)])
        let source = TerminalWindowController(contentSize: NSSize(width: 200, height: 100), runtime: nil)
        defer { source.detach() }
        let image = NSImage(size: NSSize(width: 40, height: 20))
        // 指针在图像左边一半、下边 1/4 的地方。
        source.dragImage = DragImage(image: image, anchor: CGPoint(x: 0.5, y: 0.25))
        let drag = Drag(board, at: NSPoint(x: 30, y: 260), source: source)
        let item = NSDraggingItem(pasteboardWriter: TabDrag.pasteboardItem(7))
        item.setDraggingFrame(NSRect(x: 10, y: 255, width: 40, height: 20), contents: image)
        drag.items = [item]
        // 调图像的 block，不读 imageComponents：单独建的 NSDraggingItem 第一次读以后就缓存着（【实测】
        // 2026-10-25，之后换了 block 也还是旧的）。block 是 nil 就是没有图像。
        func contents() -> Any? { item.imageComponentsProvider?().first?.contents }

        recorder.hover = .accept
        XCTAssertEqual(view.draggingEntered(drag), .move)
        XCTAssertEqual(drag.enumerated, 0, "not over the strip: leave the image alone")
        XCTAssertTrue(contents() as AnyObject === image)

        recorder.hover = [.accept, .hideImage]
        XCTAssertEqual(view.draggingUpdated(drag), .move)
        XCTAssertNil(contents(), "hidden over the strip")
        XCTAssertEqual(view.draggingUpdated(drag), .move)
        XCTAssertEqual(drag.enumerated, 1, "unchanged answer: no second change")

        recorder.hover = .accept
        drag.draggingLocation = NSPoint(x: 60, y: 200)
        XCTAssertEqual(view.draggingUpdated(drag), .move)
        XCTAssertEqual(drag.enumerated, 2)
        XCTAssertTrue(contents() as AnyObject === image, "back off the strip")
        let local = view.convert(NSPoint(x: 60, y: 200), from: nil)
        XCTAssertEqual(item.draggingFrame, NSRect(x: local.x - 20, y: local.y - 5, width: 40, height: 20))

        recorder.hover = [.accept, .hideImage]
        _ = view.draggingUpdated(drag)
        XCTAssertNil(contents())
        view.draggingExited(drag)
        // 系统离开时换回图像；再进来、不在 tab 条上时不用再放回。
        item.setDraggingFrame(NSRect(x: 10, y: 255, width: 40, height: 20), contents: image)
        let before = drag.enumerated
        recorder.hover = .accept
        _ = view.draggingEntered(drag)
        XCTAssertEqual(drag.enumerated, before)

        // 松手以后不发 draggingExited：下一次拖进来同样从"没藏"算起。
        recorder.hover = [.accept, .hideImage]
        _ = view.draggingUpdated(drag)
        XCTAssertNil(contents())
        _ = view.performDragOperation(drag)
        item.setDraggingFrame(NSRect(x: 10, y: 255, width: 40, height: 20), contents: image)
        _ = view.draggingEntered(drag)
        XCTAssertNil(contents(), "hidden again in the next drag")
        view.draggingExited(drag)
        item.setDraggingFrame(NSRect(x: 10, y: 255, width: 40, height: 20), contents: image)

        source.dragImage = nil
        recorder.hover = [.accept, .hideImage]
        _ = view.draggingUpdated(drag)
        _ = view.draggingUpdated(drag)
        XCTAssertNotNil(contents(), "hidden only while the source can put it back")
        view.draggingExited(drag)
    }

    /// sotty.h 的缩略图：R、G、B、A 四个字节，sRGB，一行可能比宽乘 4 长。2×1 的红、蓝两个像素画出来
    /// 还是红、蓝（R、B 没反），行尾的填充不当像素；NULL、宽高是 0、一行不够长时没有图。拷的是一份：
    /// 原来的内存改了也不影响。做成拖动图像时按 scale 换成 pt。
    func testThumbnailsKeepTheirColors() throws {
        var bytes: [UInt8] = [255, 0, 0, 255, 0, 0, 255, 255, 7, 7, 7, 7]
        let thumb = try XCTUnwrap(
            bytes.withUnsafeBufferPointer { DragImage.thumbnail($0.baseAddress, width: 2, height: 1, stride: 12) })
        bytes = Array(repeating: 0, count: 12)
        XCTAssertEqual(thumb.width, 2)
        XCTAssertEqual(thumb.height, 1)
        XCTAssertEqual(thumb.colorSpace?.name, CGColorSpace.sRGB)

        // 画进一块已知格式（sRGB、RGBA、8 位）的位图里读回来。
        var out = [UInt8](repeating: 0, count: 8)
        let space = try XCTUnwrap(CGColorSpace(name: CGColorSpace.sRGB))
        out.withUnsafeMutableBytes { raw in
            let context = CGContext(
                data: raw.baseAddress, width: 2, height: 1, bitsPerComponent: 8, bytesPerRow: 8, space: space,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
            context?.draw(thumb, in: CGRect(x: 0, y: 0, width: 2, height: 1))
        }
        XCTAssertEqual(Array(out[0..<4]), [255, 0, 0, 255], "red stays red")
        XCTAssertEqual(Array(out[4..<8]), [0, 0, 255, 255], "blue stays blue")

        let one: [UInt8] = [1, 2, 3, 255]
        one.withUnsafeBufferPointer { p in
            XCTAssertNil(DragImage.thumbnail(nil, width: 1, height: 1, stride: 4))
            XCTAssertNil(DragImage.thumbnail(p.baseAddress, width: 0, height: 1, stride: 4))
            XCTAssertNil(DragImage.thumbnail(p.baseAddress, width: 1, height: 0, stride: 4))
            XCTAssertNil(DragImage.thumbnail(p.baseAddress, width: 1, height: 1, stride: 3))
            XCTAssertNotNil(DragImage.thumbnail(p.baseAddress, width: 1, height: 1, stride: 4))
        }

        XCTAssertEqual(DragImage.image(thumb, scale: 2).size, NSSize(width: 1, height: 0.5))
        let pane = PaneDrag(pane: 1, rect: CGRect(x: 0, y: 0, width: 300, height: 200), title: "t", thumb: thumb)
        XCTAssertEqual(pane.image(scale: 1).size, NSSize(width: 2, height: 1))
        let titled = PaneDrag(pane: 1, rect: CGRect(x: 0, y: 0, width: 300, height: 200), title: "t")
        XCTAssertEqual(titled.image(scale: 2).size, NSSize(width: 240, height: 28), "no thumb: the title image")

        // 效果里的结构：thumb 有就拷出来，NULL 时没有。
        let red: [UInt8] = [255, 0, 0, 255]
        red.withUnsafeBufferPointer { p in
            var tab = sotty_tab_drag_s()
            tab.tab = 3
            XCTAssertNil(TabDrag.Start(tab).thumb)
            (tab.thumb, tab.thumb_w, tab.thumb_h, tab.thumb_stride) = (p.baseAddress, 1, 1, 4)
            XCTAssertEqual(TabDrag.Start(tab).thumb?.width, 1)
            var pane = sotty_pane_drag_s()
            pane.pane = 4
            XCTAssertNil(PaneDrag(pane).thumb)
            (pane.thumb, pane.thumb_w, pane.thumb_h, pane.thumb_stride) = (p.baseAddress, 1, 1, 4)
            XCTAssertEqual(PaneDrag(pane).thumb?.width, 1)
        }
    }

    /// VoiceOver：终端区是 text area，value 是屏幕文字。被问时才取，画完一帧（accessibilityFrameDrawn）
    /// 之前不再问 Rust。
    func testVoiceOverReadsTheScreen() {
        XCTAssertTrue(view.isAccessibilityElement())
        XCTAssertEqual(view.accessibilityRole(), .textArea)
        XCTAssertEqual(view.accessibilityLabel(), "Terminal")
        XCTAssertEqual(recorder.visibleAsked, 0, "nothing is fetched up front")
        recorder.visible = "sotty>\n你好 ok"
        XCTAssertEqual(view.accessibilityValue() as? String, "sotty>\n你好 ok")
        XCTAssertEqual(view.accessibilityNumberOfCharacters(), 11)
        XCTAssertEqual(view.accessibilityVisibleCharacterRange(), NSRange(location: 0, length: 11))
        recorder.visible = "sotty> ls"
        XCTAssertEqual(view.accessibilityValue() as? String, "sotty>\n你好 ok", "kept until a frame")
        XCTAssertEqual(recorder.visibleAsked, 1)
        view.accessibilityFrameDrawn()
        XCTAssertEqual(view.accessibilityValue() as? String, "sotty> ls")
        XCTAssertEqual(recorder.visibleAsked, 2)
        // 取不到（正在画）时是空屏，不缓存：下次再问。
        view.accessibilityFrameDrawn()
        recorder.visible = nil
        XCTAssertEqual(view.accessibilityValue() as? String, "")
        recorder.visible = "back"
        XCTAssertEqual(view.accessibilityValue() as? String, "back")
    }

    /// 按范围取的文字从同一份缓存截（UTF-16 的范围），越界的部分截掉。
    func testVoiceOverReadsARange() {
        recorder.visible = "sotty>\n你好 ok"
        XCTAssertEqual(view.accessibilityString(for: NSRange(location: 6, length: 2)), "你好")
        XCTAssertEqual(view.accessibilityAttributedString(for: NSRange(location: 0, length: 4))?.string, "sotty")
        XCTAssertEqual(view.accessibilityString(for: NSRange(location: 9, length: 10)), "ok")
        XCTAssertEqual(view.accessibilityString(for: NSRange(location: 11, length: 0)), "")
        XCTAssertNil(view.accessibilityString(for: NSRange(location: 12, length: 1)))
        XCTAssertEqual(recorder.visibleAsked, 1)
        // 两头落在 surrogate pair、组合字符中间时扩到完整的字符。
        recorder.visible = "a😀e\u{301}b"
        view.accessibilityFrameDrawn()
        XCTAssertEqual(view.accessibilityString(for: NSRange(location: 2, length: 1)), "😀")
        XCTAssertEqual(view.accessibilityString(for: NSRange(location: 4, length: 1)), "e\u{301}")
        XCTAssertEqual(view.accessibilityString(for: NSRange(location: 0, length: 2)), "a😀")
    }

    /// 插入点、选区、按行的查询都从同一份快照算。行尾的 \n 算这一行；光标藏起来时插入点在末尾。
    func testVoiceOverFindsTheCaretAndLines() {
        recorder.visible = "sotty>\n你好 ok\n"
        recorder.cursor = 9
        XCTAssertEqual(view.accessibilitySelectedTextRange(), NSRange(location: 9, length: 0))
        XCTAssertEqual(view.accessibilityInsertionPointLineNumber(), 1)
        XCTAssertEqual(view.accessibilityLine(for: 0), 0)
        XCTAssertEqual(view.accessibilityLine(for: 5), 0, "the newline ends its line")
        XCTAssertEqual(view.accessibilityLine(for: 6), 1)
        XCTAssertEqual(view.accessibilityLine(for: 12), 2, "the end is the last line")
        XCTAssertEqual(view.accessibilityRange(forLine: 0), NSRange(location: 0, length: 6))
        XCTAssertEqual(view.accessibilityRange(forLine: 1), NSRange(location: 6, length: 6))
        XCTAssertEqual(view.accessibilityRange(forLine: 2), NSRange(location: 12, length: 0))
        XCTAssertEqual(view.accessibilityRange(forLine: 3).location, NSNotFound)
        XCTAssertEqual(recorder.visibleAsked, 1)

        recorder.selected = NSRange(location: 2, length: 7)
        view.accessibilityFrameDrawn()
        XCTAssertEqual(view.accessibilitySelectedTextRange(), NSRange(location: 2, length: 7))
        XCTAssertEqual(view.accessibilityInsertionPointLineNumber(), 0)
        (recorder.selected, recorder.cursor) = (nil, nil)
        view.accessibilityFrameDrawn()
        XCTAssertEqual(view.accessibilitySelectedTextRange(), NSRange(location: 12, length: 0))
    }

    /// 按范围的外框、按点的下标带着快照的编号问；Rust 的坐标原点在左上角，换成屏幕坐标。
    func testVoiceOverAsksForFramesAndPoints() throws {
        recorder.visible = "sotty>\n😀 ok"
        recorder.stamp = 7
        let frame = view.accessibilityFrame(for: NSRange(location: 6, length: 2))
        let window = try XCTUnwrap(view.window)
        let local = view.convert(window.convertFromScreen(frame), from: nil)
        XCTAssertEqual(local, NSRect(x: 10, y: 300 - 36, width: 8, height: 16))
        XCTAssertEqual(recorder.queries, ["rect 7 6,2"])

        recorder.index = 6
        let point = window.convertPoint(toScreen: view.convert(NSPoint(x: 15, y: 290), to: nil))
        XCTAssertEqual(view.accessibilityRange(for: point), NSRange(location: 6, length: 2), "the whole emoji")
        XCTAssertEqual(recorder.queries.last, "index 7 15,10")
        recorder.index = 11
        XCTAssertEqual(view.accessibilityRange(for: point), NSRange(location: 11, length: 0), "the end")

        // 画过一帧以后 Rust 换了编号：用的是新快照的编号。旧编号对不上时给 .zero、NSNotFound。
        recorder.stamp = 8
        XCTAssertEqual(view.accessibilityFrame(for: NSRange(location: 0, length: 1)), .zero)
        XCTAssertEqual(view.accessibilityRange(for: point).location, NSNotFound)
        view.accessibilityFrameDrawn()
        XCTAssertNotEqual(view.accessibilityFrame(for: NSRange(location: 0, length: 1)), .zero)
        XCTAssertEqual(recorder.queries.last, "rect 8 0,1")
    }

    /// 选区、插入点变了：VoiceOver 开着时，画完帧 100 ms 后看一次，变了才发 .selectedTextChanged；这期间
    /// 再画的帧不再排。VoiceOver 关着时不建定时器。
    func testVoiceOverHearsTheCaretMove() {
        let saved = (Accessibility.voiceOverEnabled, Accessibility.schedule, Accessibility.post)
        defer { (Accessibility.voiceOverEnabled, Accessibility.schedule, Accessibility.post) = saved }
        var voiceOver = false
        var timers: [(delay: TimeInterval, fire: @MainActor () -> Void)] = []
        var cancelled = 0
        var posted: [NSAccessibility.Notification] = []
        Accessibility.voiceOverEnabled = { voiceOver }
        Accessibility.schedule = { delay, body in
            timers.append((delay, body))
            return { cancelled += 1 }
        }
        Accessibility.post = { element, notification, _ in
            XCTAssertTrue(element as AnyObject === self.view)
            posted.append(notification)
        }
        recorder.visible = "sotty> ls"
        recorder.cursor = 6

        view.accessibilityFrameDrawn()
        XCTAssertTrue(timers.isEmpty, "no timer while VoiceOver is off")
        XCTAssertEqual(recorder.visibleAsked, 0)

        voiceOver = true
        view.accessibilityFrameDrawn()
        view.accessibilityFrameDrawn()
        XCTAssertEqual(timers.map(\.delay), [0.1], "frames in the window share one check")
        timers.removeFirst().fire()
        XCTAssertEqual(posted, [.selectedTextChanged])
        // 光标没动：不再发。
        view.accessibilityFrameDrawn()
        timers.removeFirst().fire()
        XCTAssertEqual(posted, [.selectedTextChanged])
        recorder.cursor = 7
        view.accessibilityFrameDrawn()
        timers.removeFirst().fire()
        XCTAssertEqual(posted, [.selectedTextChanged, .selectedTextChanged])

        // 排着的时候窗口关了：取消，之后照样能再排。
        view.accessibilityFrameDrawn()
        view.cancelSelectionCheck()
        XCTAssertEqual(cancelled, 1)
        view.accessibilityFrameDrawn()
        XCTAssertEqual(timers.count, 2)
    }

    /// 选区的文字只在有选区时取（取要拿内核锁）。
    func testVoiceOverReadsTheSelection() {
        recorder.selection = "secret"
        XCTAssertNil(view.accessibilitySelectedText(), "no selection")
        recorder.hasSelection = true
        XCTAssertEqual(view.accessibilitySelectedText(), "secret")
        view.input = nil
        XCTAssertNil(view.accessibilitySelectedText())
        XCTAssertEqual(view.accessibilityValue() as? String, "")
    }

    /// attachedSheet 由测试指定：真的挂 sheet 会显示窗口。
    final class SheetWindow: NSWindow {
        var shownSheet: NSWindow?
        override var attachedSheet: NSWindow? { shownSheet }
    }

    /// 开着 sheet（确认、提示）时 Rust 不收：拖到上面指针不带 + 号。
    func testNoDropWhileASheetIsOpen() {
        let sheetWindow = SheetWindow(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 300), styleMask: [.titled],
            backing: .buffered, defer: false)
        sheetWindow.isReleasedWhenClosed = false
        defer { sheetWindow.close() }
        sheetWindow.contentView = view
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        board.clearContents()
        board.setString("echo hi", forType: .string)
        let drag = Drag(board, at: NSPoint(x: 30, y: 260))
        XCTAssertEqual(view.draggingEntered(drag), .copy)
        sheetWindow.shownSheet = NSWindow()
        XCTAssertEqual(view.draggingEntered(drag), [])
        XCTAssertEqual(view.draggingUpdated(drag), [])
        XCTAssertFalse(sheetWindow.isVisible)
    }
}
