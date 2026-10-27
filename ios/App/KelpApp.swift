import SwiftUI
import KelpClientCore

@main struct KelpApp: App {
    @StateObject private var backend = DirectBackend()
    @Environment(\.scenePhase) private var scenePhase
    var body: some Scene {
        WindowGroup { ContentView(backend: backend).onChange(of: scenePhase) { _, phase in
            if phase == .background { backend.disconnect() }
        } }
    }
}

struct ContentView: View {
    @ObservedObject var backend: DirectBackend
    @State private var pairingText = ""
    @State private var savedPairing: Pairing?
    @State private var pairingError: String?
    @State private var controlModifier = false
    var body: some View {
        NavigationStack {
            Group {
                if backend.isConnected { connected }
                else { connectionForm }
            }
            .navigationTitle("Kelp")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if backend.isConnected || backend.isConnecting {
                    ToolbarItem(placement: .topBarTrailing) { Button("Disconnect") { backend.disconnect() } }
                }
            }
            .safeAreaInset(edge: .bottom) {
                if let error = backend.error ?? pairingError {
                    Text(error).font(.footnote).foregroundStyle(.secondary).padding(10).frame(maxWidth: .infinity).background(.regularMaterial)
                }
            }
        }
        .onChange(of: backend.isControlling) { _, _ in controlModifier = false }
        .task { do { savedPairing = try PairingStore.load() } catch { pairingError = "Saved pairing information could not be loaded." } }
    }
    private var connectionForm: some View {
        Form {
            if let pairing = savedPairing {
                Section("Saved Host") {
                    Text(pairing.host)
                    Button("Connect") { backend.connect(pairing, device: UIDevice.current.name) }.disabled(backend.isConnecting)
                    Button("Forget Host", role: .destructive) { PairingStore.remove(); savedPairing = nil; backend.disconnect() }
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
                        try PairingStore.save(pairing); savedPairing = pairing; pairingText = ""; pairingError = nil
                        backend.connect(pairing, device: UIDevice.current.name)
                    } catch { pairingError = "The pairing information could not be saved. Check it and try again." }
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
                    HStack {
                        ForEach(backend.terminals) { terminal in
                            Button {
                                controlModifier = false; backend.select(terminal.terminal)
                            } label: {
                                Label(terminal.title.isEmpty ? "Terminal" : terminal.title, systemImage: "terminal")
                                    .lineLimit(1).padding(.horizontal, 12).padding(.vertical, 8)
                                    .background(backend.selectedTerminal == terminal.terminal ? Color.accentColor.opacity(0.16) : Color.clear, in: Capsule())
                            }.disabled(terminal.exited)
                        }
                    }.padding(8)
                }
                if backend.selectedTerminal != nil {
                    HStack {
                        Text(backend.isControlling ? "You are controlling this terminal" : "Viewing terminal").font(.footnote).foregroundStyle(.secondary)
                        Spacer()
                        if backend.isControlling { Button("Release Control") { backend.release() } }
                        else { Button(backend.acquiring ? "Requesting Control" : "Take Control") { backend.acquire() }.disabled(backend.acquiring) }
                    }.padding(.horizontal, 12).padding(.vertical, 6)
                    TerminalCanvas(state: backend.state, geometryChanged: backend.resize)
                    if backend.isControlling {
                        ScrollView(.horizontal) {
                            HStack(spacing: 12) {
                                Button("Ctrl") { controlModifier.toggle() }.tint(controlModifier ? .orange : .accentColor)
                                ForEach([("Esc", "Escape"), ("Tab", "Tab"), ("↑", "ArrowUp"), ("↓", "ArrowDown"), ("←", "ArrowLeft"), ("→", "ArrowRight")], id: \.1) { title, key in
                                    Button(title) { backend.input(.key(key, mods: controlModifier ? 4 : 0)); controlModifier = false }
                                }
                                Button("Ctrl-C") { backend.input(.key("c", mods: 4)) }
                                PasteButton(payloadType: String.self) { values in backend.input(.paste(values.joined(separator: "\n"))) }
                            }.buttonStyle(.bordered).padding(8)
                        }
                        TerminalKeyboard { text in
                            if controlModifier, text.unicodeScalars.count == 1, let scalar = text.uppercased().unicodeScalars.first, (64...95).contains(scalar.value), UnicodeScalar(scalar.value & 31) != nil {
                                backend.input(.key(text.lowercased(), mods: 4))
                            } else { backend.input(.text(text)) }
                            controlModifier = false
                        } key: { backend.input(.key($0, mods: 0)) } paste: { backend.input(.paste($0)) }
                        .frame(height: 42).background(Color(.secondarySystemBackground))
                    }
                } else {
                    ContentUnavailableView("Choose a Terminal", systemImage: "terminal", description: Text("Your phone uses its own layout. Taking control adjusts the selected terminal to fit."))
                }
            }
        }
    }
}
