import SwiftUI
import KelpClientCore

struct PairingView: View {
    let model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var name = ""
    @State private var error: String?
    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextEditor(text: $text).font(.system(.footnote, design: .monospaced)).frame(minHeight: 140)
                        .textInputAutocapitalization(.never).autocorrectionDisabled().privacySensitive()
                        .accessibilityLabel("Pairing Information")
                } header: { Text("Pairing Information") } footer: {
                    Text("Paste the pairing information exported by Kelp on your Mac. It is stored only in this device's Keychain.")
                }
                Section {
                    TextField("Name", text: $name, prompt: Text("Optional"))
                } header: { Text("Name") }
                if let error { Section { Text(error).foregroundStyle(Theme.red) } }
            }
            .navigationTitle("Pair a Mac")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save and Connect") {
                        do { try model.pair(text: text, name: name); text = ""; dismiss() }
                        catch let failure as ClientError { error = failure.localizedDescription }
                        catch { self.error = "The pairing information could not be saved. Check it and try again." }
                    }.disabled(text.isEmpty)
                }
            }
        }
    }
}
