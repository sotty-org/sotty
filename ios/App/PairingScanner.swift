import SwiftUI
import UIKit
import AVFoundation
import VisionKit
import KelpClientCore

/// Scans the pairing QR code Kelp shows on the Mac. The code carries the same JSON as pasted
/// pairing information and is saved and connected the same way.
struct PairingScanner: View {
    let model: AppModel
    /// The name typed on the pairing page, if any. Blank keeps the name of a Mac paired before.
    var name = ""
    /// Runs after the Mac is saved, before the scanner closes.
    var onPaired: () -> Void = {}
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    @State private var access = CameraAccess.current
    @State private var message: String?
    /// The last code that was turned down, so a code held in view is not handled on every frame.
    @State private var rejected: String?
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
    }

    @ViewBuilder private var content: some View {
        switch access {
        case .undetermined:
            Color.black.ignoresSafeArea()
        case .granted:
            ZStack(alignment: .bottom) {
                CodeScanner(onCode: handle).ignoresSafeArea()
                Text(message ?? "Point the camera at the QR code Kelp shows on your Mac.")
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
                Text("Allow camera access for Kelp in Settings to scan the pairing code. You can also paste the pairing information instead.")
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
        guard !paired, code != rejected else { return }
        let pairing: Pairing
        do { pairing = try Pairing(text: code) }
        catch ClientError.incompatibleVersion {
            rejected = code; message = ClientError.incompatibleVersion.localizedDescription; return
        } catch {
            rejected = code; message = "This QR code isn't a Kelp pairing code."; return
        }
        do { try model.pair(pairing, name: name) }
        catch { rejected = code; message = "The pairing information could not be saved. Try again."; return }
        paired = true
        UINotificationFeedbackGenerator().notificationOccurred(.success)
        onPaired()
        dismiss()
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
    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])], qualityLevel: .balanced,
                                                recognizesMultipleItems: false, isHighFrameRateTrackingEnabled: false,
                                                isHighlightingEnabled: true)
        scanner.delegate = context.coordinator
        return scanner
    }
    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {
        context.coordinator.onCode = onCode
        if !scanner.isScanning { try? scanner.startScanning() }
    }
    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
        scanner.stopScanning()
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
    private let sessionQueue = DispatchQueue(label: "app.kelp.ios.qr-scanner")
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
