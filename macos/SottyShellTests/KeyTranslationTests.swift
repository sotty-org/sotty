// NSEvent 换成 sotty_key_s 的规则（sotty.h 里 sotty_key_s 的注释）。事件在进程内合成，不发给系统。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

final class KeyTranslationTests: XCTestCase {
    static func event(
        _ type: NSEvent.EventType, _ keyCode: UInt16, _ characters: String,
        ignoring: String? = nil, flags: NSEvent.ModifierFlags = [], isARepeat: Bool = false
    ) -> NSEvent {
        NSEvent.keyEvent(
            with: type, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0,
            context: nil, characters: characters,
            charactersIgnoringModifiers: ignoring ?? characters, isARepeat: isARepeat,
            keyCode: keyCode)!
    }

    static let press = UInt8(SOTTY_ACTION_PRESS.rawValue)
    static let released = UInt8(SOTTY_ACTION_RELEASE.rawValue)
    static let shift = UInt32(SOTTY_MOD_SHIFT)
    static let ctrl = UInt32(SOTTY_MOD_CTRL)
    static let alt = UInt32(SOTTY_MOD_ALT)
    static let superKey = UInt32(SOTTY_MOD_SUPER)

    /// 左 Option 的规则要按键盘布局把 keyCode 换回字符；不是 ABC/US 一类布局时跳过。
    func requireLatinLayout() throws {
        let a = Self.event(.keyDown, 0, "a")
        try XCTSkipUnless(
            a.characters(byApplyingModifiers: []) == "a", "needs a Latin keyboard layout")
    }

    func testPlainKeysPressRepeatAndRelease() {
        let a = KeyTranslation.fields(for: Self.event(.keyDown, 0, "a"))
        XCTAssertEqual(a?.action, Self.press)
        XCTAssertEqual(a?.mods, 0)
        XCTAssertEqual(a?.consumedMods, 0)
        XCTAssertEqual(a?.keycode, 0)
        XCTAssertEqual(a?.text, "a")

        let again = KeyTranslation.fields(for: Self.event(.keyDown, 0, "a", isARepeat: true))
        XCTAssertEqual(again?.action, UInt8(SOTTY_ACTION_REPEAT.rawValue))

        let up = KeyTranslation.fields(for: Self.event(.keyUp, 0, "a"))
        XCTAssertEqual(up?.action, Self.released)
        XCTAssertEqual(up?.text, "a", "releases carry text by the same rule")
    }

    func testControlAndCommandUseCharactersIgnoringModifiers() {
        let ctrlC = KeyTranslation.fields(
            for: Self.event(.keyDown, 8, "\u{03}", ignoring: "c", flags: .control))
        XCTAssertEqual(ctrlC?.text, "c")
        XCTAssertEqual(ctrlC?.mods, Self.ctrl)

        let cmdShiftD = KeyTranslation.fields(
            for: Self.event(.keyDown, 2, "D", ignoring: "D", flags: [.command, .shift]))
        XCTAssertEqual(cmdShiftD?.text, "D")
        XCTAssertEqual(cmdShiftD?.mods, Self.superKey | Self.shift)
    }

    func testRightOptionTypesTheComposedCharacter() {
        let flags = NSEvent.ModifierFlags(
            rawValue: NSEvent.ModifierFlags.option.rawValue | KeyTranslation.rightOption)
        let fields = KeyTranslation.fields(
            for: Self.event(.keyDown, 0, "å", ignoring: "a", flags: flags))
        XCTAssertEqual(fields?.text, "å")
        XCTAssertEqual(fields?.mods, Self.alt)
        XCTAssertEqual(fields?.consumedMods, Self.alt)
    }

    func testLeftOptionIsAlt() throws {
        try requireLatinLayout()
        let flags = NSEvent.ModifierFlags(
            rawValue: NSEvent.ModifierFlags.option.rawValue | KeyTranslation.leftOption)
        let fields = KeyTranslation.fields(
            for: Self.event(.keyDown, 0, "å", ignoring: "a", flags: flags))
        XCTAssertEqual(fields?.text, "a")
        XCTAssertEqual(fields?.mods, Self.alt)
        XCTAssertEqual(fields?.consumedMods, 0)
    }

    func testFunctionKeysHaveNoText() {
        let up = KeyTranslation.fields(for: Self.event(.keyDown, 0x7E, "\u{F700}"))
        XCTAssertEqual(up?.keycode, 0x7E)
        XCTAssertNil(up?.text)
    }

    func testModifierKeysPressAndRelease() {
        let leftOptionDown = NSEvent.ModifierFlags(
            rawValue: NSEvent.ModifierFlags.option.rawValue | KeyTranslation.leftOption)
        let down = KeyTranslation.fields(
            for: Self.event(.flagsChanged, 0x3A, "", flags: leftOptionDown))
        XCTAssertEqual(down?.action, Self.press)
        XCTAssertEqual(down?.keycode, 0x3A)
        XCTAssertNil(down?.text)

        let up = KeyTranslation.fields(for: Self.event(.flagsChanged, 0x3A, "", flags: []))
        XCTAssertEqual(up?.action, Self.released)

        // 右 Option 松开、左 Option 还按着：松开的是右边那个。
        let rightUp = KeyTranslation.fields(
            for: Self.event(.flagsChanged, 0x3D, "", flags: leftOptionDown))
        XCTAssertEqual(rightUp?.action, Self.released)

        XCTAssertNil(KeyTranslation.fields(for: Self.event(.flagsChanged, 0x00, "")))
    }
}
