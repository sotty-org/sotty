import SwiftUI
import SottyClientCore

struct SettingsView: View {
    let model: AppModel
    var body: some View {
        NavigationStack {
            Form {
                FontsSettings(model: model)
                KeyboardSettings(model: model)
                Section("About") {
                    LabeledContent("Version", value: DiagnosticReport.version)
                }
                Section {
                    ShareLink(item: DiagnosticReport(hosts: model.hosts), preview: SharePreview("Sotty Diagnostics")) {
                        Label("Send Diagnostics", systemImage: "square.and.arrow.up")
                    }
                } footer: {
                    Text("Shares the connection log of this session as text. It lists your Macs' addresses, not their pairing codes.")
                }
            }
            .navigationTitle("Settings")
        }
    }
}

extension FontStore.Status {
    var isFailure: Bool { if case .failed = self { return true } else { return false } }
}

extension FontMode {
    var title: String {
        switch self {
        case .off: return "Off"
        case .iconsOnly: return "Icons Only"
        case .matchMac: return "Match Mac Font"
        }
    }
    var explanation: String {
        switch self {
        case .off: return "Terminals use Menlo. Icons that Menlo lacks are drawn as small outlines."
        case .iconsOnly: return "Terminals use Menlo, and icons come from the icon font on your Mac."
        case .matchMac: return "Terminals use your Mac's terminal font at the phone's terminal text size. Bold and italic are drawn from the main style."
        }
    }
}

/// Choose how fonts from the Mac are used, and manage the downloaded files.
struct FontsSettings: View {
    @Bindable var model: AppModel
    private var store: FontStore { model.fonts }
    /// Fonts the Mac offers, followed by cached fonts from earlier connections.
    private var rows: [HostFont] {
        let offered = model.backend.catalog.fonts
        return offered + store.cached.filter { cached in !offered.contains { $0.font == cached.font } }
    }
    var body: some View {
        Section {
            Picker("Fonts from Your Mac", selection: $model.fontMode) {
                ForEach(FontMode.allCases) { Text($0.title).tag($0) }
            }
            .pickerStyle(.inline).labelsHidden()
        } header: { Text("Fonts from Your Mac") } footer: { Text(model.fontMode.explanation) }
        Section {
            if rows.isEmpty {
                Text("Connect to a Mac to see the fonts its terminals use.").foregroundStyle(Theme.text2)
            }
            ForEach(rows) { font in row(font) }
        } header: { Text("Font Files") } footer: {
            Text("Fonts are downloaded only when you choose to and are stored on this device. Each file is checked against your Mac before it is used.")
        }
    }

    static func size(_ bytes: UInt64) -> String {
        bytes >= 1_000_000 ? "\(Int((Double(bytes) / 1_000_000).rounded())) MB" : "\(max(1, Int((Double(bytes) / 1_000).rounded()))) KB"
    }

    private func roles(_ font: HostFont) -> String {
        var parts: [String] = []
        if font.roles.contains(.primary) { parts.append("Main Font") }
        if font.roles.contains(.symbols) { parts.append("Icons") }
        parts.append(Self.size(font.bytes))
        return parts.joined(separator: " · ")
    }

    private func row(_ font: HostFont) -> some View {
        let offered = model.backend.catalog.fonts.contains(font)
        let status = store.status(of: font.font)
        return VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("\(font.family) \(font.style)").lineLimit(1)
                    Text(roles(font)).font(.caption).foregroundStyle(Theme.text2)
                }
                Spacer()
                switch status {
                case .cached:
                    Button("Delete", role: .destructive) { store.delete(font.font) }.buttonStyle(.borderless)
                case .downloading, .queued, .verifying:
                    Button("Cancel") { store.cancel(font.font) }.buttonStyle(.borderless)
                case .notDownloaded, .paused, .failed:
                    if offered {
                        Button(status == .notDownloaded ? "Download" : (status.isFailure ? "Try Again" : "Resume")) { store.download(font, from: model.backend) }
                            .buttonStyle(.borderless)
                    }
                }
            }
            switch status {
            case .downloading(let received, let total), .paused(let received, let total):
                ProgressView(value: Double(received), total: Double(max(1, total))).tint(Theme.accent)
                if case .paused = status { Text("Paused. Reconnect to continue.").font(.caption).foregroundStyle(Theme.text2) }
            case .queued: Text("Waiting").font(.caption).foregroundStyle(Theme.text2)
            case .verifying: Text("Verifying").font(.caption).foregroundStyle(Theme.text2)
            case .failed(let message): Text(message).font(.caption).foregroundStyle(Theme.red)
            case .cached: Text("Downloaded").font(.caption).foregroundStyle(Theme.text2)
            case .notDownloaded: EmptyView()
            }
        }
        .padding(.vertical, 2)
    }
}

struct KeyboardSettings: View {
    @Bindable var model: AppModel
    var body: some View {
        Section {
            Toggle("Use Option as Alt", isOn: $model.optionAsAlt)
        } header: { Text("Hardware Keyboard") } footer: {
            Text("When this is off, Option types characters as it does in other apps, such as accented letters or @ on some layouts. Control-Option and Option with arrow keys still reach the terminal as Alt.")
        }
    }
}

/// The text "Send Diagnostics" shares: app and system versions, each paired Mac's addresses
/// (never the token or fingerprint), and the connection log. Built when the share happens, so
/// it holds the log as it is then.
struct DiagnosticReport: Transferable {
    let hosts: [HostRecord]

    static var version: String {
        let info = Bundle.main.infoDictionary ?? [:]
        return "\(info["CFBundleShortVersionString"] as? String ?? "?") (\(info["CFBundleVersion"] as? String ?? "?"))"
    }

    static var transferRepresentation: some TransferRepresentation {
        ProxyRepresentation(exporting: \.text)
    }

    var text: String {
        let macs = hosts.map { host in
            "- \(host.name): \(host.pairing.host):\(host.pairing.port), addresses \((host.pairing.addresses ?? []).joined(separator: ", "))"
        }
        return (["Sotty \(Self.version), iOS \(UIDevice.current.systemVersion), \(Date())", "Macs:"] + macs
            + ["Log:", DiagnosticLog.shared.text]).joined(separator: "\n")
    }
}
