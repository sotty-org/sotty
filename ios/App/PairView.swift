import SwiftUI
import VisionKit

/// Pair with a Mac: scan the code Sotty shows under Share to iPhone, or paste its text.
struct PairView: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var scanning = false
    @State private var error: String?

    var body: some View {
        VStack(spacing: 20) {
            Spacer()
            Image(systemName: "qrcode.viewfinder")
                .font(.system(size: 56, weight: .light))
                .foregroundStyle(.secondary)
            VStack(spacing: 8) {
                Text("Pair with Your Mac").font(.title2.bold())
                Text("In Sotty on your Mac, choose Share to iPhone and scan the code it shows.")
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.secondary)
            }
            if let error { Text(error).font(.footnote).foregroundStyle(.red) }
            Spacer()
            VStack(spacing: 12) {
                if DataScannerViewController.isSupported {
                    Button { scanning = true } label: {
                        Text("Scan Pairing Code").frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.large)
                }
                Button("Paste Pairing Text") { pair(UIPasteboard.general.string ?? "") }
            }
        }
        .padding(24)
        .fullScreenCover(isPresented: $scanning) {
            Scanner { code in
                scanning = false
                pair(code)
            }
            .ignoresSafeArea()
            .overlay(alignment: .topTrailing) {
                Button("Cancel") { scanning = false }.padding().buttonStyle(.borderedProminent)
            }
        }
    }

    private func pair(_ text: String) {
        do {
            try model.pair(text)
            error = nil
            dismiss()
        } catch {
            self.error = "That isn't a Sotty pairing code."
        }
    }
}

private struct Scanner: UIViewControllerRepresentable {
    let found: (String) -> Void

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])], isHighlightingEnabled: true)
        scanner.delegate = context.coordinator
        try? scanner.startScanning()
        return scanner
    }

    func updateUIViewController(_ controller: DataScannerViewController, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(found: found) }

    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let found: (String) -> Void
        private var done = false
        init(found: @escaping (String) -> Void) { self.found = found }

        func dataScanner(_ scanner: DataScannerViewController, didAdd items: [RecognizedItem], allItems: [RecognizedItem]) {
            for case let .barcode(code) in items {
                guard !done, let text = code.payloadStringValue, (try? Pairing(text: text)) != nil else { continue }
                done = true
                scanner.stopScanning()
                found(text)
            }
        }
    }
}
