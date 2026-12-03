import SwiftUI
import SottyClientCore

struct PairingView: View {
    let model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var name = ""
    @State private var error: String?
    @State private var scanning = false
    @State private var pairedByScan = false
    @State private var pending: PendingPairing?
    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Button { scanning = true } label: { Label("Scan QR Code", systemImage: "qrcode.viewfinder") }
                } footer: {
                    Text("Scan the QR code Sotty shows on your Mac, or paste the pairing information below.")
                }
                Section {
                    TextEditor(text: $text).font(.system(.footnote, design: .monospaced)).frame(minHeight: 140)
                        .textInputAutocapitalization(.never).autocorrectionDisabled().privacySensitive()
                        .accessibilityLabel("Pairing Information")
                } header: { Text("Pairing Information") } footer: {
                    Text("Paste the pairing information exported by Sotty on your Mac. It is stored only in this device's Keychain.")
                }
                Section {
                    TextField("Name", text: $name, prompt: Text("Optional"))
                } header: { Text("Name") }
                if let error { Section { Text(error).foregroundStyle(Theme.red) } }
            }
            .fullScreenCover(isPresented: $scanning, onDismiss: { if pairedByScan { dismiss() } }) {
                PairingScanner(model: model, name: name) { pairedByScan = true }
            }
            .replaceConfirmation($pending) { choice, replace in
                guard let replace else { return }
                save { try model.finishPairing(choice.pairing, name: choice.name, replacing: replace ? choice.existing : nil); text = ""; dismiss() }
            }
            .navigationTitle("Pair a Mac")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save and Connect") {
                        save {
                            let pairing = try Pairing(text: text)
                            switch try model.pair(pairing, name: name) {
                            case .connected: text = ""; dismiss()
                            case .confirmReplace(let existing): pending = PendingPairing(pairing: pairing, name: name, existing: existing)
                            }
                        }
                    }.disabled(text.isEmpty)
                }
            }
        }
    }
    private func save(_ work: () throws -> Void) {
        do { try work() }
        catch let failure as ClientError { error = failure.localizedDescription }
        catch { self.error = "The pairing information could not be saved. Check it and try again." }
    }
}
