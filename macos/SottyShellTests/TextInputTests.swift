// 输入法（docs/design/macos-shell.md §3.4、第 2 阶段）。sotty-platform tests/macos_ime.rs 的场景改写成
// Swift，另加组字中的按键和控制字符、提交后重放方向键、取消组字。
//
// 进程内的测试走不到真的输入法（它只和活动 app 的 key window 打交道，测试不激活窗口）。所以
// keyDown 里的输入法换成模拟的闭包（view.interpret），按真实输入法的方式回调 setMarkedText 和
// insertText；不经 keyDown 的提交（字符检视器、听写、鼠标点候选词）直接调 NSTextInputClient 的
// 方法。真实输入法的验证在 §5.2 的手动步骤里。窗口只建不显示。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

@MainActor
final class TextInputTests: XCTestCase {
    var window: NSWindow!
    var view: TerminalView!
    var recorder: Recorder!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        window = NSWindow(
            contentRect: NSRect(x: 100, y: 200, width: 400, height: 300),
            styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        view = TerminalView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        window.contentView = view
        XCTAssertTrue(window.makeFirstResponder(view))
        recorder = Recorder()
        view.input = recorder
    }

    override func tearDown() async throws {
        view.input = nil
        window.close()
        XCTAssertFalse(window.isVisible, "the tests never show a window")
    }

    func event(
        _ code: UInt16, _ chars: String, ignoring: String? = nil,
        flags: NSEvent.ModifierFlags = []
    ) -> NSEvent {
        NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
            windowNumber: window.windowNumber, context: nil, characters: chars,
            charactersIgnoringModifiers: ignoring ?? chars, isARepeat: false, keyCode: code)!
    }

    /// 按一个键；ime 是这次按键里输入法做的事（nil 时什么也不做，相当于输入法不处理）。
    func press(_ e: NSEvent, ime: ((TerminalView) -> Void)? = nil) {
        view.interpret = { [unowned view] _ in ime?(view!) }
        window.sendEvent(e)
    }

    /// 做一步，返回这一步交给 Rust 的东西。
    func step(_ f: () -> Void) -> [String] {
        recorder.log.removeAll()
        f()
        return recorder.log
    }

    static let none = NSRange(location: NSNotFound, length: 0)

    // MARK: macos_ime 的场景

    func testInsertsOutsideKeyDownAreCommits() {
        let a = event(0, "a")
        XCTAssertEqual(step { press(a) { $0.insertText("a", replacementRange: Self.none) } }, ["key a"])
        // 字符检视器、听写：没有组字，在 keyDown 外面提交。
        XCTAssertEqual(step { view.insertText("。", replacementRange: Self.none) }, ["commit 。"])
        XCTAssertEqual(step { press(a) }, ["key a"])
        // 字符检视器插入 emoji 时给的是 NSAttributedString。
        XCTAssertEqual(
            step { view.insertText(NSAttributedString(string: "😀"), replacementRange: Self.none) },
            ["commit 😀"])
        XCTAssertEqual(step { press(a) }, ["key a"])
        XCTAssertFalse(view.hasMarkedText())
    }

    func testClickingACandidateCommitsAndTheNextKeyIsNotSwallowed() {
        let got = step {
            view.setMarkedText(
                "zhong", selectedRange: NSRange(location: 5, length: 0),
                replacementRange: Self.none)
            view.insertText("中", replacementRange: Self.none)
        }
        XCTAssertEqual(got, ["preedit zhong 5,0", "preedit clear", "commit 中"])
        XCTAssertFalse(view.hasMarkedText())
        XCTAssertEqual(step { press(event(0, "a")) }, ["key a"])
    }

    func testControlCharactersOutsideKeyDownAreDropped() {
        XCTAssertEqual(step { view.insertText("\t", replacementRange: Self.none) }, [])
        XCTAssertEqual(step { press(event(0, "a")) }, ["key a"])
    }

    func testRightOptionTypesTheCharacter() {
        let flags = NSEvent.ModifierFlags(
            rawValue: NSEvent.ModifierFlags.option.rawValue | KeyTranslation.rightOption)
        let e = event(0, "å", ignoring: "a", flags: flags)
        XCTAssertTrue(KeyTranslation.translationEvent(for: e) === e, "right option goes as is")
        XCTAssertEqual(step { press(e) { $0.insertText("å", replacementRange: Self.none) } }, ["key å"])
    }

    func testLeftOptionIsAltForTheInputMethodToo() throws {
        let a = event(0, "a")
        try XCTSkipUnless(a.characters(byApplyingModifiers: []) == "a", "needs a Latin layout")
        let flags = NSEvent.ModifierFlags(
            rawValue: NSEvent.ModifierFlags.option.rawValue | KeyTranslation.leftOption)
        let e = event(0, "å", ignoring: "a", flags: flags)
        let translated = KeyTranslation.translationEvent(for: e)
        XCTAssertFalse(translated.modifierFlags.contains(.option))
        XCTAssertEqual(translated.characters, "a")
        var seen: NSEvent?
        view.interpret = { seen = $0 }
        XCTAssertEqual(step { window.sendEvent(e) }, ["key a"])
        XCTAssertEqual(seen?.characters, "a", "the input method sees the key without Option")
    }

    func testUnchangedModifiersReuseTheEvent() {
        let e = event(0, "A", flags: .shift)
        XCTAssertTrue(KeyTranslation.translationEvent(for: e) === e, "Korean input needs the same event")
    }

    // MARK: 组字

    func testPinyinComposeAndCommit() {
        let n = step {
            press(event(45, "n")) {
                $0.setMarkedText(
                    "n", selectedRange: NSRange(location: 1, length: 0),
                    replacementRange: Self.none)
            }
        }
        XCTAssertEqual(n, ["preedit n 1,0", "key n composing"], "the key itself does not reach the shell")
        XCTAssertTrue(view.hasMarkedText())
        XCTAssertEqual(view.markedRange(), NSRange(location: 0, length: 1))
        // 空格选第一个候选：提交，空格本身不交。
        let space = step { press(event(49, " ")) { $0.insertText("你", replacementRange: Self.none) } }
        XCTAssertEqual(space, ["preedit clear", "commit 你"])
        XCTAssertFalse(view.hasMarkedText())
    }

    func testBackspaceThatEndsTheCompositionIsNotSentToTheShell() {
        view.setMarkedText("n", selectedRange: NSRange(location: 1, length: 0), replacementRange: Self.none)
        let got = step {
            press(event(51, "\u{7f}")) { $0.unmarkText() }
        }
        XCTAssertEqual(got, ["preedit clear", "key \u{7f} composing"])
    }

    func testControlKeysDuringCompositionBelongToTheInputMethod() {
        view.setMarkedText("ni", selectedRange: NSRange(location: 2, length: 0), replacementRange: Self.none)
        XCTAssertEqual(step { press(event(4, "\u{08}", ignoring: "h", flags: .control)) }, [])
        // 输入法攒下的控制字符同样不交。
        XCTAssertEqual(
            step {
                press(event(4, "\u{08}", ignoring: "h", flags: .control)) {
                    $0.insertText("\u{08}", replacementRange: Self.none)
                }
            }, ["preedit clear"])
    }

    /// 韩文在音节交界处：一个键里先提交「한」，再开始组「ㄱ」。Rust 的 commit 会先清预编辑，所以
    /// 提交以后要再报一次新的（ac9 复查）。
    func testACommitFollowedByANewCompositionKeepsThePreedit() {
        view.setMarkedText("한", selectedRange: NSRange(location: 1, length: 0), replacementRange: Self.none)
        let got = step {
            press(event(15, "r")) {
                $0.insertText("한", replacementRange: Self.none)
                $0.setMarkedText(
                    "ㄱ", selectedRange: NSRange(location: 1, length: 0), replacementRange: Self.none)
            }
        }
        XCTAssertEqual(got, ["preedit clear", "preedit ㄱ 1,0", "commit 한", "preedit ㄱ 1,0"])
        XCTAssertTrue(view.hasMarkedText())
    }

    /// keyDown 里 insertText("")：当作没插入，按键照常交出，不交 text 为空的键（ac9 复查）。
    func testAnEmptyInsertLeavesTheKeysText() {
        XCTAssertEqual(step { press(event(0, "a")) { $0.insertText("", replacementRange: Self.none) } }, ["key a"])
    }

    func testPunctuationWithoutCompositionIsTheKeysText() {
        // 拼音下的逗号：输入法直接插入全角逗号，交给 Rust 的是这个键，text 是插入的字。
        let got = step { press(event(43, ",")) { $0.insertText("，", replacementRange: Self.none) } }
        XCTAssertEqual(got, ["key ，"])
        XCTAssertEqual(recorder.keys.last?.keycode, 43)
    }

    func testControlTextFromTheInputMethodKeepsTheKeyRules() {
        // ⌃C：插入的是控制字符时，text 照按键规则给（按着 Ctrl 时是 charactersIgnoringModifiers）。
        let got = step {
            press(event(8, "\u{03}", ignoring: "c", flags: .control)) {
                $0.insertText("\u{03}", replacementRange: Self.none)
            }
        }
        XCTAssertEqual(got, ["key c"])
    }

    func testArrowsReplayAfterTheInputMethodCommits() {
        func composeThenPress(_ e: NSEvent) -> [String] {
            view.setMarkedText("한", selectedRange: NSRange(location: 1, length: 0), replacementRange: Self.none)
            return step { press(e) { $0.insertText("한", replacementRange: Self.none) } }
        }
        XCTAssertEqual(composeThenPress(event(0x7C, "\u{F703}")), ["preedit clear", "commit 한", "key #7C"])
        XCTAssertEqual(composeThenPress(event(0x7B, "\u{F702}")), ["preedit clear", "commit 한"])
        XCTAssertEqual(
            composeThenPress(event(0x7B, "\u{F702}", flags: .shift)),
            ["preedit clear", "commit 한", "key #7B"])
        // 回车提交日文：回车本身不交。
        XCTAssertEqual(composeThenPress(event(0x24, "\r")), ["preedit clear", "commit 한"])
    }

    // MARK: IME_CANCEL

    /// IME_CANCEL 之后 Rust 丢掉输入法的文字，直到 sotty_window_key_began。keyDown 要在交给输入法
    /// 之前报，这次按键里的预编辑、提交才不会被丢；fn 按下也报（听写从它开始），别的修饰键不报
    /// （⌘} 切 tab 后松开 ⌘ 就会解除屏蔽）。
    func testEachKeyBeginsBeforeTheInputMethodSeesIt() {
        recorder.logsBegan = true
        let n = step {
            press(event(45, "n")) {
                $0.setMarkedText(
                    "n", selectedRange: NSRange(location: 1, length: 0), replacementRange: Self.none)
            }
        }
        XCTAssertEqual(n, ["began", "preedit n 1,0", "key n composing"])
        // 拼音下的标点：只有提交，没有别的输入。
        view.unmarkText()
        let comma = step { press(event(43, ",")) { $0.insertText("，", replacementRange: Self.none) } }
        XCTAssertEqual(comma, ["began", "key ，"])
        func flags(_ code: UInt16, _ flags: NSEvent.ModifierFlags) -> NSEvent {
            NSEvent.keyEvent(
                with: .flagsChanged, location: .zero, modifierFlags: flags, timestamp: 0,
                windowNumber: window.windowNumber, context: nil, characters: "",
                charactersIgnoringModifiers: "", isARepeat: false, keyCode: code)!
        }
        XCTAssertEqual(step { window.sendEvent(flags(0x3F, .function)) }.first, "began", "fn down")
        for (code, mods, name) in [
            (UInt16(0x3F), NSEvent.ModifierFlags(), "fn up"), (0x37, .command, "⌘ down"),
            (0x37, [], "⌘ up"), (0x3B, .control, "⌃ down"),
            (0x37, [.function, .command], "⌘ down with fn held"),
        ] {
            recorder.began = 0
            window.sendEvent(flags(code, mods))
            XCTAssertEqual(recorder.began, 0, name)
        }
        // 不在 keyDown 里的提交（字符检视器）不算按键。
        XCTAssertEqual(step { view.insertText("😀", replacementRange: Self.none) }, ["commit 😀"])
    }

    func testCancellingIgnoresWhatTheInputMethodSendsMeanwhile() {
        view.setMarkedText("zhong", selectedRange: NSRange(location: 5, length: 0), replacementRange: Self.none)
        view.discardMarkedText = { [unowned view] in
            view!.setMarkedText("zh", selectedRange: NSRange(location: 2, length: 0), replacementRange: Self.none)
            view!.insertText("中", replacementRange: Self.none)
        }
        // Rust 已经清掉了预编辑，不再报清除。
        XCTAssertEqual(step { view.cancelComposition() }, [])
        XCTAssertFalse(view.hasMarkedText())
        XCTAssertEqual(step { view.insertText("。", replacementRange: Self.none) }, ["commit 。"])
    }

    // MARK: 候选窗位置

    func testFirstRectIsTheLastImeRectOnScreen() {
        recorder.imeRect = NSRect(x: 10, y: 20, width: 8, height: 16)
        let expected = { (width: CGFloat) in
            self.window.convertToScreen(
                self.view.convert(NSRect(x: 10, y: 300 - 36, width: width, height: 16), to: nil))
        }
        var actual = Self.none
        let rect = view.firstRect(forCharacterRange: NSRange(location: 0, length: 1), actualRange: &actual)
        XCTAssertEqual(rect, expected(8))
        XCTAssertEqual(actual, NSRange(location: 0, length: 1))
        // 没有选中范围（听写的指示器）：宽度 0。
        XCTAssertEqual(view.firstRect(forCharacterRange: NSRange(location: 3, length: 0), actualRange: nil), expected(0))
    }

    func testPressAndHoldIsOffForSottyOnly() {
        SottyMain.registerDefaults()
        let registered = UserDefaults.standard.volatileDomain(forName: UserDefaults.registrationDomain)
        XCTAssertEqual(registered["ApplePressAndHoldEnabled"] as? Bool, false)
    }
}
