import SwiftUI
import SottyClientCore

/// The Mac's tabs, grouped by window and sidebar group. Opening a tab shows one pane at a time.
struct TabsView: View {
    @Bindable var model: AppModel
    private var backend: any TerminalBackend { model.backend }
    private var actions: TabActions { model.tabActions }
    var body: some View {
        NavigationStack(path: $model.tabsPath) {
            // A list rather than a stack so rows can be swiped to close; it keeps the card look.
            List {
                if !model.hosts.isEmpty { HostBar(model: model).padding(.bottom, 4).tabListRow() }
                content
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .environment(\.defaultMinListRowHeight, 0)
            .background(Theme.chrome)
            .refreshable { backend.refresh() }
            .navigationTitle("Tabs")
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    if actions.showsNewTab {
                        Button { model.showNewTab = true } label: { Image(systemName: "plus") }
                            .accessibilityLabel("New Tab")
                            .disabled(actions.isBusy)
                    }
                }
            }
            .navigationDestination(for: UInt64.self) { tab in TabTerminalView(model: model, tabID: tab) }
            .safeAreaInset(edge: .bottom) { ErrorBanner(backend: backend) }
            .sheet(isPresented: $model.showNewTab) { NewTabSheet(model: model) }
        }
        // On the stack, so the tab screen's Close Tab uses the same confirmation.
        .alert(actions.closePrompt?.heading ?? "", isPresented: Binding(get: { actions.closePrompt != nil }, set: { if !$0 { actions.cancelClose() } }),
               presenting: actions.closePrompt) { prompt in
            Button(actions.closeTitle, role: .destructive) { actions.confirmClose(prompt) }
            Button("Cancel", role: .cancel) { actions.cancelClose() }
        } message: { _ in
            Text(CloseTabPrompt.message)
        }
    }
    @ViewBuilder private var content: some View {
        if model.hosts.isEmpty {
            ContentUnavailableView {
                Label("No Mac Paired", systemImage: "desktopcomputer")
            } description: {
                Text("Pair with a Mac running Sotty to see its tabs here.")
            } actions: {
                Button("Pair a Mac") { model.showPairing = true }.buttonStyle(.borderedProminent)
            }
            .padding(.top, 40).tabListRow()
        } else if model.reconnectStalled {
            ContentUnavailableView("Not Connected", systemImage: "bolt.horizontal", description: Text(ReconnectCopy.stalled))
                .padding(.top, 40).tabListRow()
        } else if model.isReconnecting {
            ProgressView("Reconnecting").frame(maxWidth: .infinity).padding(.top, 40).tabListRow()
        } else if backend.isConnecting {
            ProgressView("Connecting Securely").frame(maxWidth: .infinity).padding(.top, 40).tabListRow()
        } else if !backend.isConnected {
            ContentUnavailableView("Not Connected", systemImage: "bolt.horizontal",
                                   description: Text("Connect to see the tabs on your Mac."))
                .padding(.top, 40).tabListRow()
        } else if backend.sections.isEmpty {
            ContentUnavailableView {
                Label("No Terminals", systemImage: "terminal")
            } description: {
                Text("Open a terminal in Sotty on your Mac.")
            } actions: {
                Button("Refresh") { backend.refresh() }
            }
            .padding(.top, 40).tabListRow()
        } else {
            ForEach(backend.sections) { section in
                if let title = section.title { header(title, section: section).tabListRow() }
                ForEach(section.tabs) { tab in
                    Button { model.tabsPath.append(tab.tab) } label: {
                        TabRow(tab: tab, focused: model.focusedPane(in: tab), home: backend.homeDirectory, isNew: backend.newTabs.contains(tab.tab))
                    }
                    .buttonStyle(.plain)
                    .disabled(tab.livePanes.isEmpty)
                    .tabListRow()
                    .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                        if actions.showsClose {
                            // Not the destructive role: that animates the row away before the user confirms.
                            Button { actions.askToClose(tab) } label: { Label("Close", systemImage: "xmark") }
                                .tint(Theme.red)
                                .disabled(actions.isBusy)
                        }
                    }
                }
            }
        }
    }
    private func header(_ title: String, section: SottyClientCore.TabSection) -> some View {
        HStack(spacing: 8) {
            Text(title.uppercased()).font(.system(size: 11, weight: .medium)).kerning(0.4)
                .foregroundStyle(Theme.text3)
                .accessibilityAddTraits(.isHeader)
            Spacer(minLength: 0)
            if let folder = actions.folder(for: section) {
                Button { actions.open(folder, window: section.window) } label: {
                    Image(systemName: "plus").font(.system(size: 13, weight: .semibold)).frame(width: 30, height: 24)
                }
                .buttonStyle(.borderless)
                .foregroundStyle(Theme.text2)
                .disabled(actions.isBusy)
                .accessibilityLabel("New Tab in \(folder.title)")
            }
        }
        .padding(.horizontal, 4).padding(.top, 10).padding(.bottom, 2)
    }
}

private extension View {
    /// Rows of the tab list draw their own cards: no list background, separators or default insets.
    func tabListRow() -> some View {
        listRowBackground(Color.clear).listRowSeparator(.hidden)
            .listRowInsets(EdgeInsets(top: 3.5, leading: 12, bottom: 3.5, trailing: 12))
    }
}

struct TabRow: View {
    let tab: TabSummary
    let focused: UInt64?
    let home: String?
    /// Opened from the phone and not yet seen in this list.
    var isNew = false
    var body: some View {
        HStack(spacing: 11) {
            PaneMap(tab: tab, focused: focused, home: home).frame(width: 42, height: 30)
            VStack(alignment: .leading, spacing: 2) {
                Text(tab.title.isEmpty ? "Terminal" : tab.title)
                    .font(.system(size: 14, weight: .semibold)).foregroundStyle(Theme.text).lineLimit(1)
                Text(subtitle).font(.system(size: 11).monospaced()).foregroundStyle(Theme.text2)
                    .lineLimit(1).truncationMode(.middle)
                if tab.status != nil || tab.bypass {
                    HStack(spacing: 10) {
                        if let status = tab.status { StatusBadge(status: status) }
                        if tab.bypass {
                            Label("Permissions Bypassed", systemImage: "exclamationmark.shield")
                                .font(.system(size: 11, weight: .semibold)).foregroundStyle(Theme.red).labelStyle(.titleAndIcon)
                        }
                    }.padding(.top, 2)
                }
            }
            Spacer(minLength: 0)
            Image(systemName: "chevron.right").font(.system(size: 12, weight: .semibold)).foregroundStyle(Theme.text3)
        }
        .padding(.horizontal, 12).padding(.vertical, 10)
        .background(Theme.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay {
            if isNew { RoundedRectangle(cornerRadius: 12).strokeBorder(Theme.accent, lineWidth: 1.5) }
            else if tab.active { RoundedRectangle(cornerRadius: 12).strokeBorder(Theme.surface2, lineWidth: 1) }
        }
        .contentShape(RoundedRectangle(cornerRadius: 12))
        .accessibilityElement(children: .combine)
        .accessibilityValue(isNew ? "New" : "")
    }
    private var subtitle: String {
        let cwd = TabLayout.displayPath(tab.pane(focused)?.cwd ?? tab.panes.first?.cwd, home: home)
        let count = tab.panes.count > 1 ? "\(tab.panes.count) panes" : nil
        let parts = [cwd, count].compactMap { $0 }
        return parts.isEmpty ? "Terminal" : parts.joined(separator: " · ")
    }
}

enum ReconnectCopy {
    static let stalled = "Your Mac can't be reached right now. Sotty keeps trying."
}

/// Connection and control errors, shown above the tab bar or the key bar.
struct ErrorBanner: View {
    let backend: any TerminalBackend
    var body: some View {
        if let error = backend.error {
            HStack(spacing: 10) {
                Text(error).font(.footnote).foregroundStyle(Theme.text).frame(maxWidth: .infinity, alignment: .leading)
                Button { backend.clearError() } label: { Image(systemName: "xmark").font(.footnote.weight(.semibold)) }
                    .foregroundStyle(Theme.text2).accessibilityLabel("Dismiss")
            }
            .padding(12)
            .background(Color(rgb: 0x1e2126).opacity(0.97), in: RoundedRectangle(cornerRadius: 12))
            .padding(.horizontal, 10).padding(.bottom, 6)
        }
    }
}
