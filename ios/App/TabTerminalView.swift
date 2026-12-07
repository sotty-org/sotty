import SwiftUI
import SottyClientCore

/// One tab: the phone watches and shows only its focused pane, full screen.
struct TabTerminalView: View {
    let model: AppModel
    let tabID: UInt64
    @Environment(\.dismiss) private var dismiss
    @State private var keyboardVisible = false
    @State private var composition = ""
    @State private var modifiers = OneShotModifiers()
    @State private var showPanes = false
    @State private var session = TerminalInputSession()
    private var backend: any TerminalBackend { model.backend }
    private var tab: TabSummary? { backend.tab(tabID) }
    private var screen: TabLayout.Screen {
        TabLayout.screen(phase: backend.phase, catalogLoaded: backend.catalogLoaded, tab: tab, opening: backend.openingTabs.contains(tabID))
    }
    private var focused: UInt64? { tab.flatMap { model.focusedPane(in: $0) } }
    /// The state on screen belongs to the focused pane only; another pane's state is never shown under its title.
    private var state: TerminalState? { backend.selectedTerminal == focused ? backend.state : nil }
    private var background: Color { Color(rgb: state?.background ?? Theme.terminalBackground) }

    var body: some View {
        VStack(spacing: 0) {
            if let tab, tab.panes.count > 1 { header(tab) }
            terminal
            if backend.isConnected {
                // The text being composed covers the key bar instead of taking a row of its own: a row
                // that comes and goes with every word resized the terminal twice per word, and the Mac
                // redrew the program at each size.
                KeyBar(modifiers: $modifiers, send: send, paste: { backend.input(.paste($0)) },
                       keyboardVisible: keyboardVisible,
                       toggleKeyboard: { session.cancelComposition(); keyboardVisible.toggle() })
                .overlay {
                    if !composition.isEmpty {
                        Text(composition).font(.body).lineLimit(1).truncationMode(.head).padding(.horizontal, 12)
                            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
                            .background(Theme.surface).accessibilityLabel("Composing: \(composition)")
                    }
                }
            }
        }
        .background(background.ignoresSafeArea())
        .safeAreaInset(edge: .bottom) {
            VStack(spacing: 0) {
                if model.showIconPrompt, let font = model.symbolsFont { IconPrompt(font: font, answer: model.answerIconPrompt) }
                ErrorBanner(backend: backend)
            }
        }
        .onChange(of: state?.revision) { checkIconPrompt() }
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) { title }
            ToolbarItem(placement: .topBarTrailing) { ControlPill(backend: backend) { session.cancelComposition() } }
            ToolbarItem(placement: .topBarTrailing) {
                if model.tabActions.showsClose, let tab {
                    Menu {
                        Button(role: .destructive) {
                            session.cancelComposition(); keyboardVisible = false
                            model.tabActions.askToClose(tab)
                        } label: { Label("Close Tab", systemImage: "xmark") }
                        .disabled(model.tabActions.isBusy)
                    } label: { Image(systemName: "ellipsis.circle") }
                    .accessibilityLabel("More")
                }
            }
        }
        .toolbarBackground(background, for: .navigationBar)
        .toolbarBackground(.visible, for: .navigationBar)
        .toolbarColorScheme(.dark, for: .navigationBar)
        .toolbar(.hidden, for: .tabBar)
        .sheet(isPresented: $showPanes) {
            if let tab { PaneSheet(tab: tab, focused: focused, home: backend.homeDirectory) { pane in focus(pane); showPanes = false } }
        }
        .onAppear {
            model.lastViewedTab = tabID
            if model.keyboardTab == tabID { model.keyboardTab = nil; keyboardVisible = true }
            if let tab { model.pinFocus(in: tab) }
            if let focused { backend.select(focused) }
        }
        .onChange(of: focused) { _, pane in
            session.cancelComposition(); composition = ""; modifiers.clear()
            if let pane { backend.select(pane) }
        }
        // Typing takes control by itself, so losing it keeps the keyboard; losing the connection does not.
        .onChange(of: backend.isControlling) { _, _ in modifiers.clear() }
        .onChange(of: backend.isConnected) { _, connected in
            if !connected { keyboardVisible = false; composition = "" }
        }
        // Closed means the Mac closed the tab; a lost connection keeps the screen with a reconnect button.
        .onChange(of: screen) { _, screen in
            switch screen {
            case .closed: dismiss()
            case .open: if let tab { model.pinFocus(in: tab) }
            default: break
            }
        }
        .onDisappear { session.cancelComposition(); backend.select(nil) }
    }

    private var title: some View {
        VStack(spacing: 0) {
            Text(tab?.title.isEmpty == false ? tab!.title : "Terminal").font(.system(size: 15, weight: .semibold)).lineLimit(1)
            if let tab, let focused, let index = tab.livePanes.firstIndex(where: { $0.terminal == focused }) {
                let place = tab.livePanes.count > 1 ? "Pane \(index + 1) of \(tab.livePanes.count)" : nil
                let cwd = TabLayout.displayPath(tab.pane(focused)?.cwd, home: backend.homeDirectory)
                Text([cwd, place].compactMap { $0 }.joined(separator: " · "))
                    .font(.system(size: 11)).foregroundStyle(Theme.text2).lineLimit(1).truncationMode(.middle)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private func header(_ tab: TabSummary) -> some View {
        HStack(spacing: 8) {
            Button { showPanes = true } label: {
                PaneMap(tab: tab, focused: focused, style: .header, home: backend.homeDirectory).frame(width: 64, height: 40)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Show Panes")
            ScrollViewReader { proxy in
                ScrollView(.horizontal) {
                    HStack(spacing: 6) {
                        ForEach(tab.livePanes) { pane in
                            let on = pane.terminal == focused
                            Button { focus(pane.terminal) } label: {
                                HStack(spacing: 5) {
                                    if let status = pane.status { Circle().fill(status.color).frame(width: 5, height: 5) }
                                    Text(pane.title.isEmpty ? "Terminal" : pane.title).lineLimit(1)
                                }
                                .font(.system(size: 12)).padding(.horizontal, 10).padding(.vertical, 5)
                                .foregroundStyle(on ? Theme.text : Theme.text2)
                                .background(Color.white.opacity(on ? 0.14 : 0.06), in: Capsule())
                            }
                            .buttonStyle(.plain).id(pane.terminal)
                            .accessibilityAddTraits(on ? .isSelected : [])
                            .accessibilityValue(pane.status?.label ?? "")
                        }
                    }
                }
                .scrollIndicators(.hidden)
                .onChange(of: focused) { _, pane in withAnimation { proxy.scrollTo(pane) } }
            }
        }
        .padding(.horizontal, 12).padding(.bottom, 8)
        // Pulling the header down opens the larger pane picker.
        .gesture(DragGesture(minimumDistance: 20).onEnded { value in
            if value.translation.height > 30, abs(value.translation.width) < value.translation.height { showPanes = true }
        })
    }

    @ViewBuilder private var terminal: some View {
        switch screen {
        case .disconnected where backend.failure == .tlsRejected:
            // Reconnecting with the old pairing fails again and makes the Mac hold off this device
            // for longer, so the new code comes first.
            ContentUnavailableView {
                Label("Not Connected", systemImage: "bolt.horizontal")
            } description: {
                Text(ClientError.tlsRejected.localizedDescription)
            } actions: {
                Button("Scan QR Code") { model.showScanner = true }.buttonStyle(.borderedProminent)
                Button("Reconnect") { model.reconnect() }
            }
            .frame(maxHeight: .infinity)
        case _ where model.reconnectStalled:
            ContentUnavailableView {
                Label("Not Connected", systemImage: "bolt.horizontal")
            } description: {
                Text(ReconnectCopy.stalled)
            } actions: {
                Button("Try Now") { model.reconnectNow() }.buttonStyle(.borderedProminent)
            }
            .frame(maxHeight: .infinity)
        case _ where model.isReconnecting:
            ProgressView("Reconnecting").frame(maxHeight: .infinity).frame(maxWidth: .infinity)
        case .disconnected:
            ContentUnavailableView {
                Label("Not Connected", systemImage: "bolt.horizontal")
            } description: {
                Text("The connection to your Mac ended. Reconnect to continue in this tab.")
            } actions: {
                Button("Reconnect") { model.reconnectNow() }.buttonStyle(.borderedProminent)
            }
            .frame(maxHeight: .infinity)
        case .connecting, .loading:
            ProgressView("Connecting Securely").frame(maxHeight: .infinity).frame(maxWidth: .infinity)
        case .opening:
            ProgressView("Opening Tab").frame(maxHeight: .infinity).frame(maxWidth: .infinity)
        case .closed, .noLivePanes:
            ContentUnavailableView("No Open Panes", systemImage: "rectangle.split.2x1",
                                   description: Text("The panes in this tab have exited."))
                .frame(maxHeight: .infinity)
        case .open:
            if let focused { canvas(focused) }
        }
    }

    /// The Mac's own terminal, replicated, when the host streams it; otherwise the states it renders.
    @ViewBuilder private func surface(_ focused: UInt64) -> some View {
        let tapped = { if backend.isConnected { keyboardVisible = true } }
        let swiped = { (step: Int) in
            if let tab, let next = TabLayout.adjacentPane(in: tab, from: focused, step: step) { focus(next) }
        }
        if backend.selectedTerminal == focused, let replica = backend.replica as? RustReplica {
            ReplicaCanvas(replica: replica, geometryChanged: backend.resize, tapped: tapped, swiped: swiped,
                          wheel: backend.isConnected ? { backend.input(.wheel(lines: $0, col: $1, row: $2)) } : nil)
        } else {
            TerminalCanvas(state: state, painter: model.painter, cursor: backend.isControlling ? .block : .outline, geometryChanged: backend.resize,
                           tapped: tapped, swiped: swiped)
        }
    }

    private func canvas(_ focused: UInt64) -> some View {
        Group {
            surface(focused)
            .contextMenu {
                if backend.isConnected {
                    PasteButton(payloadType: String.self) { values in
                        let text = values.joined(separator: "\n")
                        Task { @MainActor in backend.input(.paste(text)) }
                    }
                }
            }
            .overlay(alignment: .bottomLeading) {
                if backend.isConnected {
                    TerminalKeyboard(session: session, terminal: focused, focused: keyboardVisible,
                                     focusChanged: { keyboardVisible = $0 },
                                     compositionChanged: { composition = $0 },
                                     text: { text in if backend.selectedTerminal == focused { send(modifiers.consume(text: text)) } },
                                     key: { name, held in if backend.selectedTerminal == focused { send(modifiers.consume(key: name, held: held)) } },
                                     paste: { text in if backend.selectedTerminal == focused { modifiers.clear(); backend.input(.paste(text)) } },
                                     optionAsAlt: model.optionAsAlt)
                        .frame(width: 1, height: 1).allowsHitTesting(false).accessibilityHidden(true)
                }
            }
        }
    }

    private func send(_ input: TerminalInput) { backend.input(input) }
    private func checkIconPrompt() {
        guard !model.showIconPrompt, let state, model.canOfferIcons, model.painter.hasUnrenderableSymbols(in: state) else { return }
        model.showIconPrompt = true
    }
    private func focus(_ pane: UInt64) { if let tab { model.focus(pane, in: tab) } }
}

/// The larger pane picker: the Mac's layout with each pane's title and directory.
struct PaneSheet: View {
    let tab: TabSummary
    let focused: UInt64?
    var home: String? = nil
    let select: (UInt64) -> Void
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .firstTextBaseline) {
                Text("Panes").font(.headline).foregroundStyle(Theme.text)
                Spacer()
                Text(tab.layoutFromHost ? "Layout from Your Mac" : "Panes Side by Side").font(.caption).foregroundStyle(Theme.text2)
            }
            PaneMap(tab: tab, focused: focused, style: .sheet, home: home, select: select).frame(height: 170)
            Text("The highlighted pane is the one you see and type into. Other panes keep their size on your Mac.")
                .font(.footnote).foregroundStyle(Theme.text2)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 16).padding(.top, 20)
        .presentationDetents([.height(320), .large])
        .presentationDragIndicator(.visible)
        .presentationBackground(Theme.sheet)
    }
}

/// Offered once, the first time a pane shows an icon that no font on the phone draws.
struct IconPrompt: View {
    let font: HostFont
    let answer: (Bool) -> Void
    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 1) {
                Text("Download Icons from Your Mac").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                Text("About \(FontsSettings.size(font.bytes))").font(.system(size: 11)).foregroundStyle(Theme.text2)
            }
            Spacer(minLength: 4)
            Button("Not Now") { answer(false) }.buttonStyle(PillStyle(fill: Theme.surface2, ink: Theme.text2))
            Button("Download") { answer(true) }.buttonStyle(PillStyle(fill: Theme.accent, ink: Theme.accentInk))
        }
        .padding(12)
        .background(Color(rgb: 0x1e2126).opacity(0.97), in: RoundedRectangle(cornerRadius: 12))
        .shadow(color: .black.opacity(0.4), radius: 10, y: 6)
        .padding(.horizontal, 10).padding(.bottom, 6)
    }
}
