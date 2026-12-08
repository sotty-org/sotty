import SwiftUI

/// The app's colors. Color only carries meaning (waiting on you, added, removed, failed);
/// everything else is neutral, as on the Mac's sidebar.
enum Palette {
    static let tint = Color(.label)
    /// An agent waiting on you: the card's icon, the list's status dot.
    static let attention = Color.dynamic(0xB45309, 0xF5A524)
    /// Your messages and answers, the composer.
    static let fill = Color.dynamic(0xF0F0F0, 0x2C2C2E)
    /// The menu's first choice.
    static let strongFill = Color.dynamic(0xE8E8E8, 0x3A3A3C)
    /// The send button.
    static let primaryFill = Color(.label)
    static let primaryText = Color(.systemBackground)
    static let card = Color.dynamic(0xFFFFFF, 0x1C1C1E)
    /// Code, diffs and plans.
    static let surface = Color.dynamic(0xF6F6F6, 0x1C1C1E)
    static let addedFill = Color.dynamic(0xE6F4EA, 0x15331F)
    static let removedFill = Color.dynamic(0xFBEAEA, 0x3A1B1D)
    static let addedText = Color.dynamic(0x1A7F37, 0x4ADE80)
    static let removedText = Color.dynamic(0xC62828, 0xF87171)
}

extension Color {
    static func dynamic(_ light: UInt32, _ dark: UInt32) -> Color {
        Color(uiColor: UIColor { $0.userInterfaceStyle == .dark ? .hex(dark) : .hex(light) })
    }
}

private extension UIColor {
    static func hex(_ value: UInt32) -> UIColor {
        UIColor(red: CGFloat(value >> 16 & 0xFF) / 255, green: CGFloat(value >> 8 & 0xFF) / 255,
                blue: CGFloat(value & 0xFF) / 255, alpha: 1)
    }
}
