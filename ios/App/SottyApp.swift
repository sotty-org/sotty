import SwiftUI

@main
struct SottyApp: App {
    @State private var model = Model()
    @Environment(\.scenePhase) private var scene

    var body: some Scene {
        WindowGroup {
            NavigationStack {
                if model.macs.isEmpty { PairView() } else { AgentsView() }
            }
            .environment(model)
            .tint(Palette.tint)
            .onChange(of: scene, initial: true) { _, phase in
                switch phase {
                case .active: model.setActive(true)
                case .background: model.setActive(false)
                default: break
                }
            }
        }
    }
}

extension Terminal {
    var agentName: String? {
        switch agent {
        case "claude": "Claude Code"
        case "codex": "Codex"
        case "agy": "Antigravity"
        default: agent
        }
    }
}

/// The agent's state as a colored dot, the same states the Mac's tab bar shows.
struct StatusDot: View {
    let status: Status?

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: 8, height: 8)
            .accessibilityLabel(label)
    }

    private var color: Color {
        switch status {
        // 和 Mac 侧边栏一致：只有等你是彩色，其余是主题的中性色。
        case .blocked: Palette.attention
        case .working: .primary
        case .error: Palette.removedText
        default: Color(.tertiaryLabel)
        }
    }

    private var label: String {
        switch status {
        case .working: "Working"
        case .blocked: "Waiting for you"
        case .done: "Done"
        case .error: "Error"
        default: "Idle"
        }
    }
}
