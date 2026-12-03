// NSEvent 的按键换成 sotty_key_s 的各项（sotty.h 里 sotty_key_s 的注释，规则和 winit 前端一样）。

import AppKit
import CSotty

/// 一次按键交给 Rust 的各项。text 先留成 Swift 字符串，调用时再转成 C 字符串。
struct KeyFields: Equatable {
    var action: UInt8
    var mods: UInt32
    var consumedMods: UInt32
    var keycode: UInt16
    var text: String?
    var unshiftedCodepoint: UInt32
    /// 处于组字中或这次按键刚结束组字（sotty.h：为 true 时按下不交给终端）。
    var composing = false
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
        if flags.contains(.shift) { mods |= UInt32(SOTTY_MOD_SHIFT) }
        if flags.contains(.control) { mods |= UInt32(SOTTY_MOD_CTRL) }
        if flags.contains(.option) { mods |= UInt32(SOTTY_MOD_ALT) }
        if flags.contains(.command) { mods |= UInt32(SOTTY_MOD_SUPER) }
        return mods
    }

    /// keyDown、keyUp、flagsChanged 以外的事件，和不认识的修饰键，返回 nil。
    static func fields(for event: NSEvent) -> KeyFields? {
        let flags = event.modifierFlags
        var fields = KeyFields(
            action: UInt8(SOTTY_ACTION_PRESS.rawValue),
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
            fields.action = UInt8((down ? SOTTY_ACTION_PRESS : SOTTY_ACTION_RELEASE).rawValue)
            return fields
        case .keyDown:
            if event.isARepeat {
                fields.action = UInt8(SOTTY_ACTION_REPEAT.rawValue)
            }
        case .keyUp:
            fields.action = UInt8(SOTTY_ACTION_RELEASE.rawValue)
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
                consumed = UInt32(SOTTY_MOD_ALT)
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

    /// 交给 interpretKeyEvents 的事件。只按着左 Option 时它当 Alt，去掉 Option，输入法和按键
    /// 绑定看到的是不带 Option 的键（否则打出 å 这类字符）。修饰键不变时一定复用原来的事件：
    /// 换成新建的事件，韩文输入会坏（Ghostty SurfaceView_AppKit.swift 的注释，765ea37a）。
    static func translationEvent(for event: NSEvent) -> NSEvent {
        let flags = event.modifierFlags
        guard flags.contains(.option), flags.rawValue & rightOption == 0 else { return event }
        let stripped = flags.subtracting(.option)
        return NSEvent.keyEvent(
            with: event.type, location: event.locationInWindow, modifierFlags: stripped,
            timestamp: event.timestamp, windowNumber: event.windowNumber, context: nil,
            characters: event.characters(byApplyingModifiers: stripped) ?? "",
            charactersIgnoringModifiers: event.charactersIgnoringModifiers ?? "",
            isARepeat: event.isARepeat, keyCode: event.keyCode) ?? event
    }

    /// fn（地球键）按下了。听写默认从它开始，不经过 keyDown，所以它也算一次按键开始。别的修饰键不算：
    /// 切 tab 的 ⌘} 松开 ⌘ 时也有 flagsChanged，算的话 IME_CANCEL 之后 Rust 那层屏蔽马上就解除了
    /// （afb 复查）。代价【推断】：听写的快捷键改成按两下 Control 或 Command 时不经过 fn，取消组字后
    /// 紧接着这样听写，第一次的提交会被 Rust 丢掉。
    static func isFunctionKeyPress(_ event: NSEvent) -> Bool {
        event.type == .flagsChanged && event.keyCode == 0x3F && event.modifierFlags.contains(.function)
    }

    /// 单个 C0 控制字符。组字期间输入法攒下的、或者按键自己的（⌃H 这类），属于输入法，不交给
    /// 终端（Ghostty 也这样做）。
    static func isControl(_ text: String?) -> Bool {
        guard let text, text.unicodeScalars.count == 1, let scalar = text.unicodeScalars.first
        else { return false }
        return scalar.value < 0x20
    }

    static func isPrivateUse(_ scalar: Unicode.Scalar) -> Bool {
        (0xF700...0xF8FF).contains(scalar.value)
    }

    static func isPrintable(_ text: String) -> Bool {
        !text.isEmpty && text.unicodeScalars.allSatisfy { $0.value >= 0x20 && $0.value != 0x7F }
    }
}
