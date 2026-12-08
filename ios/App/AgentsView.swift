import SwiftUI

/// Every pane on the Mac: agents waiting on you first, then agents by their last activity, then
/// plain terminals in the Mac's order.
struct AgentsView: View {
    @Environment(Model.self) private var model
    @State private var pairing = false

    var body: some View {
        List {
            ConnectionRow()
            let open = model.terminals.filter { !$0.exited }
            let waiting = open.filter { $0.agent != nil && $0.status == .blocked }
            let agents = open.filter { $0.agent != nil && $0.status != .blocked }
                .sorted { ($0.preview?.at ?? .distantPast) > ($1.preview?.at ?? .distantPast) }
            let others = open.filter { $0.agent == nil }
            if !waiting.isEmpty {
                Section { ForEach(waiting) { row($0) } } header: {
                    Text("Needs You · \(waiting.count)")
                }
            }
            if !agents.isEmpty {
                Section("Agents") { ForEach(agents) { row($0) } }
            }
            if !others.isEmpty {
                Section("Terminals") { ForEach(others) { row($0) } }
            }
        }
        .listStyle(.plain)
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
            AgentRow(terminal: terminal, unread: model.isUnread(terminal))
        }
    }
}

private struct AgentRow: View {
    let terminal: Terminal
    let unread: Bool

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            StatusDot(status: terminal.status)
            VStack(alignment: .leading, spacing: 3) {
                // 辅助功能字号下时间单独一行，不把标题挤成省略号。
                if size.isAccessibilitySize {
                    name.lineLimit(2)
                    time
                } else {
                    HStack(alignment: .firstTextBaseline) {
                        name.lineLimit(1)
                        Spacer(minLength: 8)
                        time
                    }
                }
                Text(subtitle)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
                if !place.isEmpty {
                    Text(place)
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                }
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
        .accessibilityValue(unread ? "Unread" : "")
    }

    @Environment(\.dynamicTypeSize) private var size

    private var name: some View {
        Text(title).fontWeight(unread ? .semibold : .regular)
    }

    @ViewBuilder private var time: some View {
        if let at = terminal.preview?.at {
            Text(RelativeTime.short(at))
                .font(.footnote)
                .foregroundStyle(unread ? Color.primary : .secondary)
                .monospacedDigit()
        }
    }

    private var title: String {
        terminal.title.isEmpty ? (terminal.folder ?? "Terminal") : terminal.title
    }

    /// Which agent, in which folder; the agent's name is left out when the title already is it.
    private var place: String {
        [terminal.agentName.flatMap { $0 == title ? nil : $0 }, terminal.folder]
            .compactMap { $0 }.joined(separator: " · ")
    }

    /// What the agent is doing or last said.
    private var subtitle: String {
        switch terminal.status {
        case .blocked: return "Waiting for your answer"
        case .working where terminal.preview == nil: return "Working…"
        default: break
        }
        guard let preview = terminal.preview else { return terminal.agent == nil ? "" : "No messages yet" }
        return preview.fromAgent ? preview.text : "You: \(preview.text)"
    }
}

/// Times in lists the way Messages shows them: the time today, the weekday this week, else the date.
enum RelativeTime {
    static func short(_ date: Date, now: Date = .now) -> String {
        let calendar = Calendar.current
        if calendar.isDateInToday(date) { return date.formatted(date: .omitted, time: .shortened) }
        if calendar.isDateInYesterday(date) { return String(localized: "Yesterday") }
        if let days = calendar.dateComponents([.day], from: date, to: now).day, days < 7 {
            return date.formatted(.dateTime.weekday(.wide))
        }
        return date.formatted(date: .numeric, time: .omitted)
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
