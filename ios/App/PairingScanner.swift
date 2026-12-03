import SwiftUI
import UIKit
import AVFoundation
import VisionKit
import SottyClientCore

/// Scans the pairing QR code Sotty shows on the Mac. The code carries the same JSON as pasted
/// pairing information and is saved and connected the same way.
struct PairingScanner: View {
    let model: AppModel
    /// The name typed on the pairing page, if any. Blank keeps the name of a Mac paired before.
    var name = ""
    /// Runs after the Mac is saved, before the scanner closes.
    var onPaired: () -> Void = {}
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var scenePhase
    @State private var access = CameraAccess.current
    @State private var message: String?
    @State private var gate = ScanGate()
    /// A pairing that would replace a stored Mac, while the user decides.
    @State private var pending: PendingPairing?
    @State private var paired = false

    var body: some View {
        NavigationStack {
            content
                .navigationTitle("Scan QR Code")
                .navigationBarTitleDisplayMode(.inline)
                .toolbarBackground(.visible, for: .navigationBar)
                .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } } }
        }
        .task {
            // The system asks once; after a refusal only Settings can change it.
            if access == .undetermined { access = await CameraAccess.request() }
        }
        .onChange(of: scenePhase) { _, phase in
            // Coming back from Settings: pick up a permission changed there.
            if phase == .active, access != .undetermined { access = CameraAccess.current }
        }
        .replaceConfirmation($pending, answer: answer)
    }

    @ViewBuilder private var content: some View {
        switch access {
        case .undetermined:
            Color.black.ignoresSafeArea()
        case .granted:
            ZStack(alignment: .bottom) {
                CodeScanner(onCode: handle).ignoresSafeArea()
                Text(message ?? "Point the camera at the QR code Sotty shows on your Mac.")
                    .font(.callout).multilineTextAlignment(.center)
                    .foregroundStyle(message == nil ? Theme.text : Theme.amber)
                    .padding(.horizontal, 16).padding(.vertical, 12)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
                    .padding(.horizontal, 24).padding(.bottom, 32)
                    .accessibilityAddTraits(.updatesFrequently)
            }
        case .denied:
            ContentUnavailableView {
                Label("Camera Access Is Off", systemImage: "camera")
            } description: {
                Text("Allow camera access for Sotty in Settings to scan the pairing code. You can also paste the pairing information instead.")
            } actions: {
                Button("Open Settings") {
                    if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                }.buttonStyle(.borderedProminent)
            }
        case .restricted:
            ContentUnavailableView("Camera Not Allowed", systemImage: "camera",
                                   description: Text("Camera use is restricted on this device. Paste the pairing information instead."))
        case .noCamera:
            ContentUnavailableView("No Camera Available", systemImage: "camera",
                                   description: Text("This device has no camera to scan with. Paste the pairing information instead."))
        }
    }

    /// The payload is never logged or shown: it holds the control token.
    private func handle(_ code: String) {
        guard !paired, pending == nil, gate.admits(code) else { return }
        let pairing: Pairing
        do { pairing = try Pairing(text: code) }
        catch ClientError.incompatibleVersion {
            gate.decline(code); message = ClientError.incompatibleVersion.localizedDescription; return
        } catch {
            gate.decline(code); message = "This QR code isn't a Sotty pairing code."; return
        }
        do {
            switch try model.pair(pairing, name: name) {
            case .connected: finish()
            case .confirmReplace(let existing): pending = PendingPairing(pairing: pairing, name: name, existing: existing, code: code)
            }
        } catch { saveFailed(code) }
    }

    private func answer(_ choice: PendingPairing, _ replace: Bool?) {
        pending = nil
        guard let replace else { gate.decline(choice.code); message = nil; return }
        do { try model.finishPairing(choice.pairing, name: choice.name, replacing: replace ? choice.existing : nil); finish() }
        catch { saveFailed(choice.code) }
    }

    private func saveFailed(_ code: String) {
        gate.retryLater(code)
        message = "The pairing information could not be saved. Try again."
    }

    private func finish() {
        paired = true
        UINotificationFeedbackGenerator().notificationOccurred(.success)
        onPaired()
        dismiss()
    }
}

/// A scanned or pasted pairing for a stored Mac's address that has another certificate.
struct PendingPairing: Identifiable {
    let id = UUID()
    let pairing: Pairing
    let name: String
    let existing: HostRecord
    /// The scanned payload, so the scanner can skip it after Cancel. Empty for pasted text.
    var code = ""

    /// What Replace does to the name: a name typed on the pairing page is used, a blank one keeps
    /// the stored Mac's name, the same rule the store applies.
    var replaceOutcome: String {
        let given = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return given.isEmpty ? "Replacing removes the old pairing and keeps its name."
            : "Replacing removes the old pairing and names the Mac \u{201C}\(given)\u{201D}."
    }
}

extension View {
    /// Asks whether a new pairing replaces the stored Mac at its address. `answer` gets true for
    /// Replace, false for Add as New and nil for Cancel.
    func replaceConfirmation(_ pending: Binding<PendingPairing?>, answer: @escaping (PendingPairing, Bool?) -> Void) -> some View {
        alert("Replace \u{201C}\(pending.wrappedValue?.existing.name ?? "")\u{201D}?",
              isPresented: Binding(get: { pending.wrappedValue != nil }, set: { if !$0 { pending.wrappedValue = nil } }),
              presenting: pending.wrappedValue) { choice in
            Button("Replace", role: .destructive) { answer(choice, true) }
            Button("Add as New") { answer(choice, false) }
            Button("Cancel", role: .cancel) { answer(choice, nil) }
        } message: { choice in
            Text("The pairing code for the Mac at \(choice.existing.pairing.host) has changed. \(choice.replaceOutcome)")
        }
    }
}

enum CameraAccess {
    case undetermined, granted, denied, restricted, noCamera

    static var current: CameraAccess {
        guard AVCaptureDevice.default(for: .video) != nil else { return .noCamera }
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized: return .granted
        case .denied: return .denied
        case .restricted: return .restricted
        case .notDetermined: return .undetermined
        @unknown default: return .denied
        }
    }

    static func request() async -> CameraAccess {
        await AVCaptureDevice.requestAccess(for: .video) ? .granted : current
    }
}

/// The Live Text scanner where the device supports it, otherwise AVFoundation metadata output.
private struct CodeScanner: View {
    let onCode: (String) -> Void
    var body: some View {
        if DataScannerViewController.isSupported && DataScannerViewController.isAvailable {
            DataScannerView(onCode: onCode)
        } else {
            MetadataScannerView(onCode: onCode)
        }
    }
}

private struct DataScannerView: UIViewControllerRepresentable {
    let onCode: (String) -> Void
    func makeUIViewController(context: Context) -> DataScannerHost {
        let host = DataScannerHost()
        host.scanner.delegate = context.coordinator
        return host
    }
    func updateUIViewController(_ host: DataScannerHost, context: Context) {
        context.coordinator.onCode = onCode
        host.startIfNeeded()
    }
    static func dismantleUIViewController(_ host: DataScannerHost, coordinator: Coordinator) {
        host.scanner.stopScanning()
    }
    func makeCoordinator() -> Coordinator { Coordinator(onCode: onCode) }

    @MainActor final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        var onCode: (String) -> Void
        init(onCode: @escaping (String) -> Void) { self.onCode = onCode }
        func dataScanner(_ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) {
            for case .barcode(let code) in addedItems { if let text = code.payloadStringValue { onCode(text) } }
        }
    }
}

/// Holds the data scanner as a child. Starting can fail before the scanner is in a window, as on
/// the first SwiftUI update, so it starts only once the view has a window and again on appearing.
final class DataScannerHost: UIViewController {
    let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])], qualityLevel: .balanced,
                                            recognizesMultipleItems: false, isHighFrameRateTrackingEnabled: false,
                                            isHighlightingEnabled: true)
    override func viewDidLoad() {
        super.viewDidLoad()
        addChild(scanner)
        scanner.view.frame = view.bounds
        scanner.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(scanner.view)
        scanner.didMove(toParent: self)
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        startIfNeeded()
    }
    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        scanner.stopScanning()
    }
    func startIfNeeded() {
        guard viewIfLoaded?.window != nil, !scanner.isScanning else { return }
        try? scanner.startScanning()
    }
}

private struct MetadataScannerView: UIViewControllerRepresentable {
    let onCode: (String) -> Void
    func makeUIViewController(context: Context) -> MetadataScannerController {
        let controller = MetadataScannerController()
        controller.onCode = onCode
        return controller
    }
    func updateUIViewController(_ controller: MetadataScannerController, context: Context) { controller.onCode = onCode }
}

final class MetadataScannerController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var onCode: (String) -> Void = { _ in }
    private let session = AVCaptureSession()
    /// startRunning and stopRunning block, so they run off the main thread.
    private let sessionQueue = DispatchQueue(label: "app.sotty.ios.qr-scanner")
    private var preview: AVCaptureVideoPreviewLayer?
    private var rotation: AVCaptureDevice.RotationCoordinator?
    private var rotationObservation: NSKeyValueObservation?

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        guard let camera = AVCaptureDevice.default(for: .video), let input = try? AVCaptureDeviceInput(device: camera),
              session.canAddInput(input) else { return }
        session.addInput(input)
        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else { return }
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        // The available types are known only after the output joins the session.
        output.metadataObjectTypes = output.availableMetadataObjectTypes.contains(.qr) ? [.qr] : []
        let layer = AVCaptureVideoPreviewLayer(session: session)
        layer.videoGravity = .resizeAspectFill
        view.layer.addSublayer(layer)
        preview = layer
        let rotation = AVCaptureDevice.RotationCoordinator(device: camera, previewLayer: layer)
        self.rotation = rotation
        rotationObservation = rotation.observe(\.videoRotationAngleForHorizonLevelPreview, options: [.initial, .new]) { [weak layer] coordinator, _ in
            let angle = coordinator.videoRotationAngleForHorizonLevelPreview
            DispatchQueue.main.async {
                if let connection = layer?.connection, connection.isVideoRotationAngleSupported(angle) { connection.videoRotationAngle = angle }
            }
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        preview?.frame = view.bounds
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        let session = session
        sessionQueue.async { if !session.isRunning { session.startRunning() } }
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        let session = session
        sessionQueue.async { session.stopRunning() }
    }

    nonisolated func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput metadataObjects: [AVMetadataObject], from connection: AVCaptureConnection) {
        let codes = metadataObjects.compactMap { ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }
        // The delegate queue is the main queue.
        MainActor.assumeIsolated { for code in codes { onCode(code) } }
    }
}
