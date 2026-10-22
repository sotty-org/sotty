// NSEvent 的按键换成 kelp_key_s 的各项（kelp.h 里 kelp_key_s 的注释，规则和 winit 前端一样）。

import AppKit
import CKelp

/// 一次按键交给 Rust 的各项。text 先留成 Swift 字符串，调用时再转成 C 字符串。
struct KeyFields: Equatable {
    var action: UInt8
    var mods: UInt32
    var consumedMods: UInt32
    var keycode: UInt16
    var text: String?
    var unshiftedCodepoint: UInt32
}

enum KeyTranslation {
    /// 区分左右的修饰键位（IOKit 的 NX_DEVICE*KEYMASK），NSEvent.modifierFlags 的低位里带着。
    static let leftControl: UInt = 0x0000_0001
    static let leftShift: UInt = 0x0000_0002
    static let rightShift: UInt = 0x0000_0004
    static let leftCommand: UInt = 0x0000_0008
    static let rightCommand: UInt = 0x0000_0010
    static let leftOption: UInt = 0x0000_0020
    static let rightOption: UInt = 0x0000_0040
    static let rightControl: UInt = 0x0000_2000

    static func mods(_ flags: NSEvent.ModifierFlags) -> UInt32 {
        var mods: UInt32 = 0
        if flags.contains(.shift) { mods |= UInt32(KELP_MOD_SHIFT) }
        if flags.contains(.control) { mods |= UInt32(KELP_MOD_CTRL) }
        if flags.contains(.option) { mods |= UInt32(KELP_MOD_ALT) }
        if flags.contains(.command) { mods |= UInt32(KELP_MOD_SUPER) }
        return mods
    }

    /// keyDown、keyUp、flagsChanged 以外的事件，和不认识的修饰键，返回 nil。
    static func fields(for event: NSEvent) -> KeyFields? {
        let flags = event.modifierFlags
        var fields = KeyFields(
            action: UInt8(KELP_ACTION_PRESS.rawValue),
            mods: mods(flags),
            consumedMods: 0,
            keycode: event.keyCode,
            text: nil,
            unshiftedCodepoint: 0)
        switch event.type {
        case .flagsChanged:
            // 单按修饰键：按下还是松开，看这个键自己的位还在不在。
            guard let down = modifierIsDown(keycode: event.keyCode, flags: flags) else {
                return nil
            }
            fields.action = UInt8((down ? KELP_ACTION_PRESS : KELP_ACTION_RELEASE).rawValue)
            return fields
        case .keyDown:
            if event.isARepeat {
                fields.action = UInt8(KELP_ACTION_REPEAT.rawValue)
            }
        case .keyUp:
            fields.action = UInt8(KELP_ACTION_RELEASE.rawValue)
        default:
            return nil
        }
        let (text, consumed) = text(of: event)
        fields.text = text
        fields.consumedMods = consumed
        if let scalar = event.characters(byApplyingModifiers: [])?.unicodeScalars.first {
            fields.unshiftedCodepoint = scalar.value
        }
        return fields
    }

    /// 按着 Ctrl 或 ⌘：只算 Shift 的字符。按着右 Option：Option 组合出来的字符，打出可打印字符时
    /// consumed_mods 带 ALT。只按着左 Option：当 Alt 用，取去掉 Option 之后的字符。方向键、F 键
    /// 这类私用区字符（U+F700–U+F8FF）不给。
    static func text(of event: NSEvent) -> (String?, UInt32) {
        let flags = event.modifierFlags
        let raw = flags.rawValue
        var consumed: UInt32 = 0
        let text: String?
        if flags.contains(.control) || flags.contains(.command) {
            text = event.charactersIgnoringModifiers
        } else if flags.contains(.option) && raw & rightOption == 0 {
            text = event.characters(byApplyingModifiers: flags.subtracting(.option))
        } else {
            text = event.characters
            if flags.contains(.option), let text, isPrintable(text) {
                consumed = UInt32(KELP_MOD_ALT)
            }
        }
        guard let text, !text.isEmpty, let first = text.unicodeScalars.first,
            !isPrivateUse(first)
        else {
            return (nil, 0)
        }
        return (text, consumed)
    }

    /// flagsChanged 时这个修饰键是不是按着。不认识的键返回 nil。
    static func modifierIsDown(keycode: UInt16, flags: NSEvent.ModifierFlags) -> Bool? {
        let raw = flags.rawValue
        switch keycode {
        case 0x38: return raw & leftShift != 0
        case 0x3C: return raw & rightShift != 0
        case 0x3B: return raw & leftControl != 0
        case 0x3E: return raw & rightControl != 0
        case 0x3A: return raw & leftOption != 0
        case 0x3D: return raw & rightOption != 0
        case 0x37: return raw & leftCommand != 0
        case 0x36: return raw & rightCommand != 0
        case 0x39: return flags.contains(.capsLock)
        case 0x3F: return flags.contains(.function)
        default: return nil
        }
    }

    static func isPrivateUse(_ scalar: Unicode.Scalar) -> Bool {
        (0xF700...0xF8FF).contains(scalar.value)
    }

    static func isPrintable(_ text: String) -> Bool {
        !text.isEmpty && text.unicodeScalars.allSatisfy { $0.value >= 0x20 && $0.value != 0x7F }
    }
}
