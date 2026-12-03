import SwiftUI
import SottyClientCore

struct MacsView: View {
    let model: AppModel
    @State private var renaming: HostRecord?
    @State private var newName = ""
    @State private var deleting: HostRecord?
    private var backend: any TerminalBackend { model.backend }
    var body: some View {
        NavigationStack {
            List {
                if model.hosts.isEmpty {
                    ContentUnavailableView {
                        Label("No Macs", systemImage: "desktopcomputer")
                    } description: {
                        Text("Start sharing in Sotty on your Mac, then scan the QR code it shows or paste its pairing information.")
                    } actions: {
                        Button { model.showScanner = true } label: { Label("Scan QR Code", systemImage: "qrcode.viewfinder") }
                            .buttonStyle(.borderedProminent)
                        Button("Paste Pairing Information") { model.showPairing = true }
                    }
                    .listRowBackground(Color.clear)
                } else {
                    Section {
                        ForEach(model.hosts) { host in row(host) }
                    } footer: {
                        Text("Sotty connects to one Mac at a time. Connecting to another Mac ends the current connection.")
                    }
                }
                if let error = model.storeError { Section { Text(error).foregroundStyle(Theme.red) } }
            }
            .navigationTitle("Macs")
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Menu {
                        Button { model.showScanner = true } label: { Label("Scan QR Code", systemImage: "qrcode.viewfinder") }
                        Button { model.showPairing = true } label: { Label("Paste Pairing Information", systemImage: "doc.on.clipboard") }
                    } label: { Image(systemName: "plus") }
                        .accessibilityLabel("Pair a Mac")
                }
            }
            .alert("Rename Mac", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
                TextField("Name", text: $newName)
                Button("Cancel", role: .cancel) { renaming = nil }
                Button("Save") { if let host = renaming { model.rename(host, to: newName) }; renaming = nil }
            }
            .confirmationDialog("Remove this Mac?", isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }), titleVisibility: .visible) {
                Button("Remove Mac", role: .destructive) { if let host = deleting { model.remove(host) }; deleting = nil }
            } message: {
                Text("The pairing information is deleted from this device. Pair again to reconnect.")
            }
        }
    }
    private func status(_ host: HostRecord) -> (String, Color)? {
        guard host.id == model.currentHostID else { return nil }
        switch backend.phase {
        case .connected: return ("Connected", Theme.accent)
        case .connecting: return ("Connecting", Theme.amber)
        case .disconnected: return nil
        }
    }
    private func row(_ host: HostRecord) -> some View {
        let state = status(host)
        return Button {
            if state != nil { model.disconnect() } else { model.connect(host) }
        } label: {
            HStack(spacing: 12) {
                Image(systemName: "desktopcomputer").foregroundStyle(state?.1 ?? Theme.text2).frame(width: 28)
                VStack(alignment: .leading, spacing: 2) {
                    Text(host.name).foregroundStyle(Theme.text)
                    Text(verbatim: "\(host.pairing.host):\(host.pairing.port)").font(.caption.monospaced()).foregroundStyle(Theme.text2)
                }
                Spacer()
                if let (label, color) = state { Text(label).font(.caption.weight(.semibold)).foregroundStyle(color) }
                else { Text("Connect").font(.caption.weight(.semibold)).foregroundStyle(Theme.accent) }
            }
        }
        .accessibilityHint(state == nil ? "Connects to this Mac." : "Disconnects from this Mac.")
        .swipeActions {
            Button("Remove", role: .destructive) { deleting = host }
            Button("Rename") { newName = host.name; renaming = host }.tint(Theme.blue)
        }
        .contextMenu {
            Button("Rename") { newName = host.name; renaming = host }
            Button("Remove Mac", role: .destructive) { deleting = host }
        }
    }
}
