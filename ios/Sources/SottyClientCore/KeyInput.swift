import Foundation

/// Modifier bits of the direct protocol's `key` input.
public struct KeyModifiers: OptionSet, Hashable {
    public let rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }
    public static let shift = Self(rawValue: 1)
    public static let alt = Self(rawValue: 2)
    public static let control = Self(rawValue: 4)
    public static let `super` = Self(rawValue: 8)
}

/// Ctrl and Alt on the key bar apply to the next key only, then turn off.
public struct OneShotModifiers: Equatable {
    public private(set) var armed: KeyModifiers = []
    public init() {}
    public mutating func toggle(_ modifier: KeyModifiers) { armed.formSymmetricDifference(modifier) }
    public mutating func clear() { armed = [] }

    /// Typed or committed text. With a modifier armed, a single character becomes a key with
    /// those modifiers; longer text (an IME commit) is sent as typed and the modifiers are dropped.
    public mutating func consume(text: String) -> TerminalInput {
        defer { armed = [] }
        guard !armed.isEmpty, text.count == 1 else { return .text(text) }
        if text == "\n" || text == "\r" { return .key("Enter", mods: armed.rawValue) }
        if text == "\t" { return .key("Tab", mods: armed.rawValue) }
        return .key(armed.contains(.control) ? text.lowercased() : text, mods: armed.rawValue)
    }

    /// A named key such as `Escape` or `ArrowUp`, plus any modifiers held on a hardware keyboard.
    public mutating func consume(key: String, held: KeyModifiers = []) -> TerminalInput {
        defer { armed = [] }
        return .key(key, mods: armed.union(held).rawValue)
    }
}

/// Maps a hardware key press to terminal input. Returns nil when the text system should handle
/// the press instead: plain typing, IME composition, and Command shortcuts such as Cmd-V.
public enum HardwareKeyMap {
    /// USB HID keyboard usage IDs (UIKeyboardHIDUsage raw values).
    public static let named: [Int: String] = [
        0x28: "Enter", 0x58: "Enter", 0x29: "Escape", 0x2a: "Backspace", 0x2b: "Tab",
        0x4f: "ArrowRight", 0x50: "ArrowLeft", 0x51: "ArrowDown", 0x52: "ArrowUp",
        0x4a: "Home", 0x4b: "PageUp", 0x4c: "Delete", 0x4d: "End", 0x4e: "PageDown",
    ]

    /// With `optionAsAlt` off, Option with a character key goes to the text system, so dead keys and
    /// layouts that type `@`, `[` or `]` with Option still work; Ctrl+Option and Option with named
    /// keys such as arrows are still sent with the Alt bit.
    public static func map(usage: Int, ignoringModifiers: String, modifiers: KeyModifiers, composing: Bool, optionAsAlt: Bool = true) -> TerminalInput? {
        guard !composing, !modifiers.contains(.super) else { return nil }
        if let name = named[usage] {
            // Unmodified Return and Backspace stay with the text system, which already sends them
            // and keeps keyboard dictation and autocorrection paths intact.
            if modifiers.isEmpty, name == "Enter" || name == "Backspace" { return nil }
            return .key(name, mods: modifiers.rawValue)
        }
        guard modifiers.contains(.control) || (modifiers.contains(.alt) && optionAsAlt), ignoringModifiers.count == 1 else { return nil }
        let key = modifiers.contains(.control) ? ignoringModifiers.lowercased() : ignoringModifiers
        return .key(key, mods: modifiers.rawValue)
    }
}

extension TerminalInput: Equatable {
    public static func == (a: TerminalInput, b: TerminalInput) -> Bool {
        switch (a, b) {
        case let (.text(x), .text(y)), let (.paste(x), .paste(y)): return x == y
        case let (.key(k1, m1), .key(k2, m2)): return k1 == k2 && m1 == m2
        case let (.focus(x), .focus(y)): return x == y
        case let (.wheel(l1, c1, r1), .wheel(l2, c2, r2)): return l1 == l2 && c1 == c2 && r1 == r2
        default: return false
        }
    }
}
