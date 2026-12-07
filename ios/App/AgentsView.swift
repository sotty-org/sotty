import SwiftUI

/// Every pane on the Mac, agents first.
struct AgentsView: View {
    @Environment(Model.self) private var model
    @State private var pairing = false

    var body: some View {
        List {
            ConnectionRow()
            let agents = model.terminals.filter { $0.agent != nil && !$0.exited }
            let others = model.terminals.filter { $0.agent == nil && !$0.exited }
            if !agents.isEmpty {
                Section("Agents") { ForEach(agents) { row($0) } }
            }
            if !others.isEmpty {
                Section("Terminals") { ForEach(others) { row($0) } }
            }
        }
        .navigationTitle(model.current?.name ?? "Sotty")
        .navigationDestination(for: UInt64.self) { ChatView(terminalID: $0) }
        .refreshable { model.reconnect() }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    ForEach(model.macs) { mac in
                        Button { model.choose(mac) } label: {
                            if mac.id == model.current?.id { Label(mac.name, systemImage: "checkmark") } else { Text(mac.name) }
                        }
                    }
                    Divider()
                    Button("Pair a Mac", systemImage: "qrcode.viewfinder") { pairing = true }
                    if let mac = model.current {
                        Button("Forget \(mac.name)", systemImage: "trash", role: .destructive) { model.remove(mac) }
                    }
                } label: {
                    Image(systemName: "desktopcomputer")
                }
            }
        }
        .sheet(isPresented: $pairing) { NavigationStack { PairView() } }
    }

    private func row(_ terminal: Terminal) -> some View {
        NavigationLink(value: terminal.id) {
            HStack(spacing: 12) {
                StatusDot(status: terminal.status)
                VStack(alignment: .leading, spacing: 2) {
                    Text(terminal.title.isEmpty ? (terminal.folder ?? "Terminal") : terminal.title)
                        .lineLimit(1)
                    Text([terminal.agentName, terminal.folder].compactMap { $0 }.joined(separator: " · "))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
        }
    }
}

/// Shown only while the Mac is not connected.
struct ConnectionRow: View {
    @Environment(Model.self) private var model

    var body: some View {
        switch model.phase {
        case .online:
            EmptyView()
        case .connecting:
            Label { Text("Connecting") } icon: { ProgressView() }
                .foregroundStyle(.secondary)
        case .offline, .failed:
            VStack(alignment: .leading, spacing: 8) {
                Text(message).foregroundStyle(.secondary)
                Button("Try Again") { model.reconnect() }
            }
        }
    }

    private var message: String {
        switch model.phase {
        case .failed(.rejected): "This Mac now has a different pairing. Pair it again."
        case .failed(.outdated): "The Mac did not accept the connection. Update Sotty on the Mac, or pair again."
        case .failed: "The Mac can't be reached right now."
        default: "Not connected."
        }
    }
}
