import SwiftUI
import SottyClientCore

/// Control is instance-wide: one pill on the host bar and the terminal header, never per tab.
struct ControlPill: View {
    let backend: any TerminalBackend
    var onRelease: () -> Void = {}
    var body: some View {
        switch backend.control {
        case .viewOnly:
            Button("Take Control") { backend.acquire() }
                .buttonStyle(PillStyle(fill: Theme.accent, ink: Theme.accentInk))
                .disabled(!backend.isConnected)
        case .acquiring:
            Button("Requesting Control") {}
                .buttonStyle(PillStyle(fill: Theme.surface2, ink: Theme.text2))
                .disabled(true)
        case .controlling:
            Menu {
                Button("Release Control") { onRelease(); backend.release() }
            } label: {
                HStack(spacing: 5) { Circle().frame(width: 6, height: 6); Text("Controlling") }
                    .pill(fill: Theme.accentDim, ink: Theme.accent)
            }
            .accessibilityLabel("Controlling")
            .accessibilityHint("Shows the option to release control of your Mac.")
        }
    }
}

struct PillStyle: ButtonStyle {
    let fill: Color, ink: Color
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.pill(fill: fill, ink: ink).opacity(configuration.isPressed ? 0.7 : 1)
    }
}

extension View {
    func pill(fill: Color, ink: Color) -> some View {
        font(.system(size: 12, weight: .semibold)).lineLimit(1)
            .padding(.horizontal, 11).padding(.vertical, 6)
            .foregroundStyle(ink).background(fill, in: Capsule())
    }
}

/// Name, connection details and control state of the current Mac.
struct HostBar: View {
    let model: AppModel
    private var backend: any TerminalBackend { model.backend }
    var body: some View {
        let host = model.currentHost ?? model.preferredHost
        HStack(spacing: 10) {
            Circle().fill(dotColor).frame(width: 8, height: 8)
            VStack(alignment: .leading, spacing: 1) {
                Text(host?.name ?? "No Mac").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text).lineLimit(1)
                Text(detail).font(.system(size: 11)).foregroundStyle(Theme.text2).lineLimit(1)
            }
            Spacer(minLength: 8)
            switch backend.phase {
            case .connected: ControlPill(backend: backend)
            case .connecting:
                Button("Cancel") { model.disconnect() }.buttonStyle(PillStyle(fill: Theme.surface2, ink: Theme.text2))
            case .disconnected where model.isReconnecting:
                Button("Stop") { model.disconnect() }.buttonStyle(PillStyle(fill: Theme.surface2, ink: Theme.text2))
            case .disconnected:
                if let host { Button("Connect") { model.connect(host) }.buttonStyle(PillStyle(fill: Theme.accent, ink: Theme.accentInk)) }
            }
        }
        .padding(.horizontal, 12).padding(.vertical, 10)
        .background(Theme.surface, in: RoundedRectangle(cornerRadius: 12))
        .accessibilityElement(children: .contain)
    }
    private var dotColor: Color {
        switch backend.phase {
        case .connected: return Theme.accent
        case .connecting: return Theme.amber
        case .disconnected: return model.isReconnecting ? Theme.amber : Theme.text3
        }
    }
    private var detail: String {
        switch backend.phase {
        case .disconnected: return model.isReconnecting ? "Reconnecting" : "Not Connected"
        case .connecting: return model.isReconnecting ? "Reconnecting" : "Connecting Securely"
        case .connected:
            var parts: [String] = []
            if let latency = backend.latency { parts.append("\(max(1, Int((latency * 1000).rounded()))) ms") }
            switch backend.control {
            case .controlling: parts.append("Controlling")
            case .acquiring: parts.append("Requesting Control")
            case .viewOnly:
                parts.append("View Only")
                let owner = backend.hostControl
                if owner.owner == "remote", !owner.mine { parts.append("Controlled by \(owner.device ?? "Another Device")") }
            }
            return parts.joined(separator: " · ")
        }
    }
}
