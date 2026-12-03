import XCTest
@testable import SottyClientCore

final class KeyInputTests: XCTestCase {
    func testOneShotModifiersApplyToTheNextKeyOnly() {
        var mods = OneShotModifiers()
        mods.toggle(.control)
        XCTAssertEqual(mods.consume(text: "C"), .key("c", mods: 4))
        XCTAssertEqual(mods.consume(text: "c"), .text("c"), "control is cleared after one key")
        mods.toggle(.alt)
        XCTAssertEqual(mods.consume(text: "B"), .key("B", mods: 2), "alt keeps the typed case")
        mods.toggle(.control); mods.toggle(.alt)
        XCTAssertEqual(mods.consume(key: "ArrowLeft"), .key("ArrowLeft", mods: 6))
        XCTAssertEqual(mods.consume(key: "ArrowLeft"), .key("ArrowLeft", mods: 0))
        mods.toggle(.control); mods.toggle(.control)
        XCTAssertEqual(mods.armed, [], "tapping a modifier twice turns it off")
        mods.toggle(.control)
        XCTAssertEqual(mods.consume(text: "你好"), .text("你好"), "an IME commit is not turned into a key")
        XCTAssertEqual(mods.armed, [])
        mods.toggle(.control)
        XCTAssertEqual(mods.consume(text: "\n"), .key("Enter", mods: 4))
        mods.toggle(.alt)
        XCTAssertEqual(mods.consume(key: "Tab", held: .shift), .key("Tab", mods: 3))
    }

    func testHardwareKeysWithModifiersAreSentAsKeys() {
        let ctrl: KeyModifiers = .control, alt: KeyModifiers = .alt
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x06, ignoringModifiers: "c", modifiers: ctrl, composing: false), .key("c", mods: 4))
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x06, ignoringModifiers: "C", modifiers: [.control, .shift], composing: false), .key("c", mods: 5))
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x05, ignoringModifiers: "b", modifiers: alt, composing: false), .key("b", mods: 2))
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x52, ignoringModifiers: "", modifiers: [], composing: false), .key("ArrowUp", mods: 0))
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x50, ignoringModifiers: "", modifiers: [.shift], composing: false), .key("ArrowLeft", mods: 1))
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x4f, ignoringModifiers: "", modifiers: [.alt], composing: false), .key("ArrowRight", mods: 2))
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x2b, ignoringModifiers: "\t", modifiers: [.shift], composing: false), .key("Tab", mods: 1))
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x29, ignoringModifiers: "", modifiers: [], composing: false), .key("Escape", mods: 0))
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x28, ignoringModifiers: "\r", modifiers: ctrl, composing: false), .key("Enter", mods: 4))
    }

    func testTextSystemKeepsPlainTypingCompositionAndCommandShortcuts() {
        XCTAssertNil(HardwareKeyMap.map(usage: 0x04, ignoringModifiers: "a", modifiers: [], composing: false))
        XCTAssertNil(HardwareKeyMap.map(usage: 0x04, ignoringModifiers: "a", modifiers: [.shift], composing: false))
        XCTAssertNil(HardwareKeyMap.map(usage: 0x19, ignoringModifiers: "v", modifiers: [.super], composing: false), "Cmd-V goes to paste")
        XCTAssertNil(HardwareKeyMap.map(usage: 0x06, ignoringModifiers: "c", modifiers: [.super, .control], composing: false), "any Command shortcut stays with the system")
        XCTAssertNil(HardwareKeyMap.map(usage: 0x52, ignoringModifiers: "", modifiers: [.super], composing: false))
        XCTAssertNil(HardwareKeyMap.map(usage: 0x52, ignoringModifiers: "", modifiers: [], composing: true), "arrows move within the IME candidate list")
        XCTAssertNil(HardwareKeyMap.map(usage: 0x28, ignoringModifiers: "\r", modifiers: [], composing: false))
        XCTAssertNil(HardwareKeyMap.map(usage: 0x2a, ignoringModifiers: "", modifiers: [], composing: false))
    }

    func testOptionCanBeLeftToTheTextSystem() {
        XCTAssertNil(HardwareKeyMap.map(usage: 0x0f, ignoringModifiers: "l", modifiers: [.alt], composing: false, optionAsAlt: false),
                     "Option-L types @ on a German layout")
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x06, ignoringModifiers: "c", modifiers: [.control, .alt], composing: false, optionAsAlt: false),
                       .key("c", mods: 6), "Ctrl+Option still reaches the terminal")
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x50, ignoringModifiers: "", modifiers: [.alt], composing: false, optionAsAlt: false),
                       .key("ArrowLeft", mods: 2), "named keys keep the Alt bit")
        XCTAssertEqual(HardwareKeyMap.map(usage: 0x0f, ignoringModifiers: "l", modifiers: [.alt], composing: false), .key("l", mods: 2), "on by default")
    }
}
