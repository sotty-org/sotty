import SwiftUI
import KelpClientCore

@main struct KelpApp: App {
    @State private var backend = DirectBackend()
    @Environment(\.scenePhase) private var scenePhase
    var body: some Scene {
        WindowGroup { ContentView(backend: backend).onChange(of: scenePhase) { _, phase in
            if phase == .background { backend.disconnect() }
        } }
    }
}

struct ContentView: View {
    var backend: DirectBackend
    @State private var pairingText = ""
    @State private var savedPairing: Pairing?
    @State private var pairingError: String?
    @State private var controlModifier = false
    @State private var keyboardVisible = false
    @State private var composition = ""
    @StateObject private var inputSession = TerminalInputSession()
    var body: some View {
        NavigationStack {
            Group {
                if backend.isConnected { connected }
                else { connectionForm }
            }
            .navigationTitle("Kelp")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if backend.isConnected {
                    ToolbarItem(placement: .topBarLeading) {
                        if backend.isControlling {
                            Label("Controlling Mac", systemImage: "iphone").font(.caption).foregroundStyle(.secondary)
                        } else {
                            Button(backend.control == .acquiring ? "Requesting Control" : "Take Control") { backend.acquire() }
                                .disabled(backend.control == .acquiring)
                        }
                    }
                    ToolbarItem(placement: .topBarTrailing) {
                        Menu {
                            if backend.isControlling { Button("Release Control") { inputSession.cancelComposition(); backend.release() } }
                            Button("Disconnect") { inputSession.cancelComposition(); backend.disconnect() }
                        } label: { Image(systemName: "ellipsis.circle") }
                        .accessibilityLabel("Connection Actions")
                    }
                } else if backend.isConnecting {
                    ToolbarItem(placement: .topBarTrailing) { Button("Cancel") { backend.disconnect() } }
                }
            }
            .safeAreaInset(edge: .bottom) {
                if let error = backend.error ?? pairingError {
                    Text(error).font(.footnote).foregroundStyle(.secondary).padding(10).frame(maxWidth: .infinity).background(.regularMaterial)
                }
            }
        }
        .onChange(of: backend.isControlling) { _, controlling in
            controlModifier = false; keyboardVisible = controlling; if !controlling { composition = "" }
        }
        .task { do { savedPairing = try PairingStore().load().last?.pairing } catch let error as ClientError { pairingError = error.localizedDescription } catch { pairingError = "Saved pairing information could not be loaded." } }
    }
    private var connectionForm: some View {
        Form {
            if let pairing = savedPairing {
                Section("Saved Host") {
                    Text(pairing.host)
                    Button("Connect") { backend.connect(pairing, device: UIDevice.current.name) }.disabled(backend.isConnecting)
                    Button("Forget Host", role: .destructive) { if let pairing = savedPairing { PairingStore().remove(pairing.fingerprint) }; savedPairing = nil; backend.disconnect() }
                }
            }
            Section("Pair with a Mac") {
                Text("Paste the pairing information exported by Kelp on your Mac.").font(.footnote).foregroundStyle(.secondary)
                TextEditor(text: $pairingText).font(.system(.footnote, design: .monospaced)).frame(minHeight: 120)
                    .textInputAutocapitalization(.never).autocorrectionDisabled().privacySensitive()
                    .accessibilityLabel("Pairing Information")
                Button("Save and Connect") {
                    do {
                        let pairing = try Pairing(data: Data(pairingText.utf8))
                        try PairingStore().save(pairing); savedPairing = pairing; pairingText = ""; pairingError = nil
                        backend.connect(pairing, device: UIDevice.current.name)
                    } catch let error as ClientError { pairingError = error.localizedDescription } catch { pairingError = "The pairing information could not be saved. Check it and try again." }
                }.disabled(pairingText.isEmpty || backend.isConnecting)
            }
            if backend.isConnecting { ProgressView("Connecting Securely") }
        }
    }
    private var connected: some View {
        VStack(spacing: 0) {
            if backend.terminals.isEmpty {
                ContentUnavailableView("No Terminals", systemImage: "terminal", description: Text("Open a terminal in Kelp on your Mac, then refresh."))
                Button("Refresh") { backend.refresh() }.padding()
            } else {
                ScrollView(.horizontal) {
                    HStack(spacing: 6) {
                        ForEach(backend.terminals) { terminal in
                            Button {
                                inputSession.cancelComposition(); composition = ""; controlModifier = false; backend.select(terminal.terminal)
                            } label: {
                                Text(terminal.title.isEmpty ? "Terminal" : terminal.title)
                                    .font(.subheadline).lineLimit(1).padding(.horizontal, 12).padding(.vertical, 7)
                                    .foregroundStyle(backend.selectedTerminal == terminal.terminal ? Color.primary : Color.secondary)
                                    .background(backend.selectedTerminal == terminal.terminal ? Color.primary.opacity(0.09) : Color.clear, in: RoundedRectangle(cornerRadius: 7))
                            }.buttonStyle(.plain).disabled(terminal.exited)
                        }
                    }.padding(.horizontal, 8).padding(.vertical, 5)
                }.scrollIndicators(.hidden)
                Divider()
                if let selectedTerminal = backend.selectedTerminal {
                    TerminalCanvas(state: backend.state, geometryChanged: backend.resize) {
                        if backend.isControlling { keyboardVisible = true }
                    }
                    .contextMenu {
                        if backend.isControlling {
                            PasteButton(payloadType: String.self) { values in backend.input(.paste(values.joined(separator: "\n"))) }
                        }
                    }
                    .overlay(alignment: .bottomLeading) {
                        if backend.isControlling {
                            TerminalKeyboard(session: inputSession, terminal: selectedTerminal, focused: keyboardVisible,
                                             focusChanged: { keyboardVisible = $0 },
                                             compositionChanged: { composition = $0 },
                                             text: { if backend.selectedTerminal == selectedTerminal { sendText($0) } },
                                             key: { if backend.selectedTerminal == selectedTerminal { backend.input(.key($0, mods: 0)) } },
                                             paste: { if backend.selectedTerminal == selectedTerminal { backend.input(.paste($0)) } })
                                .frame(width: 1, height: 1).allowsHitTesting(false).accessibilityHidden(true)
                        }
                    }
                    if backend.isControlling {
                        if !composition.isEmpty {
                            Text(composition).font(.body).lineLimit(2).padding(.horizontal, 12).padding(.vertical, 6)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(.regularMaterial).accessibilityLabel("Composing: \(composition)")
                        }
                        keyboardBar
                    }
                } else {
                    ContentUnavailableView("Choose a Terminal", systemImage: "terminal", description: Text("Take control once to use any terminal on this Mac."))
                }
            }
        }
    }
    private var keyboardBar: some View {
        HStack(spacing: 0) {
            ScrollView(.horizontal) {
                HStack(spacing: 2) {
                    Button("Ctrl") { controlModifier.toggle() }
                        .foregroundStyle(controlModifier ? Color.orange : Color.primary)
                        .frame(minWidth: 42, minHeight: 42)
                        .background(controlModifier ? Color.orange.opacity(0.12) : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                    ForEach([("Esc", "Escape"), ("Tab", "Tab"), ("↑", "ArrowUp"), ("↓", "ArrowDown"), ("←", "ArrowLeft"), ("→", "ArrowRight")], id: \.1) { title, key in
                        Button(title) { backend.input(.key(key, mods: controlModifier ? 4 : 0)); controlModifier = false }
                            .frame(minWidth: 38, minHeight: 42).accessibilityLabel(key)
                    }
                    Button("Ctrl-C") { backend.input(.key("c", mods: 4)) }.frame(minHeight: 42)
                    PasteButton(payloadType: String.self) { values in backend.input(.paste(values.joined(separator: "\n"))) }
                        .labelStyle(.iconOnly).buttonBorderShape(.roundedRectangle)
                }.font(.system(size: 14, weight: .medium, design: .monospaced)).padding(.horizontal, 6)
            }.scrollIndicators(.hidden)
            Divider().frame(height: 22)
            Button { inputSession.cancelComposition(); keyboardVisible.toggle() } label: {
                Image(systemName: keyboardVisible ? "keyboard.chevron.compact.down" : "keyboard")
                    .frame(width: 48, height: 44)
            }.accessibilityLabel(keyboardVisible ? "Hide Keyboard" : "Show Keyboard")
        }
        .buttonStyle(.plain).foregroundStyle(.primary)
        .background(Color(.secondarySystemBackground))
    }
    private func sendText(_ text: String) {
        if controlModifier, text.unicodeScalars.count == 1, let scalar = text.uppercased().unicodeScalars.first,
           (64...95).contains(scalar.value) {
            backend.input(.key(text.lowercased(), mods: 4))
        } else { backend.input(.text(text)) }
        controlModifier = false
    }
}
