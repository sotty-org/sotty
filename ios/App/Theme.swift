import SwiftUI
import SottyClientCore

enum Theme {
    static let accent = Color(rgb: 0x4cc38a)
    static let accentInk = Color(rgb: 0x06210f)
    static let accentDim = Color(rgb: 0x4cc38a).opacity(0.16)
    static let chrome = Color(rgb: 0x121417)
    static let surface = Color(rgb: 0x1a1d21)
    static let surface2 = Color(rgb: 0x22262b)
    static let separator = Color(rgb: 0x2a2e34)
    static let text = Color(rgb: 0xe9eaec)
    static let text2 = Color(rgb: 0x9aa0a8)
    static let text3 = Color(rgb: 0x666c74)
    static let amber = Color(rgb: 0xe6a23c)
    static let blue = Color(rgb: 0x5aa0ff)
    static let red = Color(rgb: 0xef6b6b)
    static let keycap = Color(rgb: 0x2a2e35)
    static let keycapText = Color(rgb: 0xe3e5e8)
    static let keyBar = Color(rgb: 0x16181c)
    static let keyBarBorder = Color(rgb: 0x23272d)
    static let sheet = Color(rgb: 0x1b1e22)
    static let paneFill = Color(rgb: 0x2d323c)
    static let paneStroke = Color(rgb: 0x3a404a)
    static let thumbnail = Color(rgb: 0x262a33)
    /// Terminal background before the host sends a state.
    static let terminalBackground: UInt32 = 0x111216
}

extension Color {
    init(rgb: UInt32) {
        self.init(.sRGB, red: Double((rgb >> 16) & 255) / 255, green: Double((rgb >> 8) & 255) / 255, blue: Double(rgb & 255) / 255)
    }
}

extension PaneStatus {
    var label: String {
        switch self {
        case .blocked: return "Needs Input"
        case .working: return "Running"
        case .done, .doneSeen: return "Done"
        case .error: return "Error"
        case .bell: return "Bell"
        }
    }
    var color: Color {
        switch self {
        case .blocked, .bell: return Theme.amber
        case .working: return Theme.blue
        case .done: return Theme.accent
        case .doneSeen: return Theme.text3
        case .error: return Theme.red
        }
    }
}

/// A plain dot (or a bell for bells) and the status name. No decorative AI icons.
struct StatusBadge: View {
    let status: PaneStatus
    var body: some View {
        HStack(spacing: 4) {
            if status == .bell { Image(systemName: "bell.fill").font(.system(size: 8)) }
            else { Circle().frame(width: 6, height: 6) }
            Text(status.label).font(.system(size: 11, weight: .semibold))
        }
        .foregroundStyle(status.color)
        .accessibilityElement(children: .combine)
    }
}
