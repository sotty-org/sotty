// Share to iPhone 面板的界面和窗口（docs/design/remote-qr-pairing.md §3）。显示什么由
// RemotePanelContent 算，这里只排版。和 Rust 通信的是 RemotePanelController.swift。
//
// 分段控件用 AppKit 的 NSSegmentedControl：点已经选中的那段也要发出去（出错以后"再选一次网络"就是
// 重试），SwiftUI 的 Picker 选中的值没变时不报。

import AppKit
import SwiftUI

struct RemotePanelView: View {
    @ObservedObject var model: RemotePanelModel
    /// 右边 Address、Port、Status 那一栏的宽度。
    static let detailsWidth: CGFloat = 190
    static let gap: CGFloat = 20
    /// 整个面板内容的宽度。宽度都写死：根上 fixedSize 以后，Spacer 和 maxWidth 撑不开。
    static let width = QRCode.side + gap + detailsWidth

    var body: some View {
        let content = model.content
        VStack(alignment: .leading, spacing: 16) {
            NetworkSegments(selected: content.selected, current: { model.content.selected }) {
                model.select($0)
            }
            .fixedSize()
            .frame(width: Self.width)
            HStack(alignment: .top, spacing: Self.gap) {
                center(content)
                    .frame(width: QRCode.side, height: QRCode.side)
                details(content)
                    .frame(width: Self.detailsWidth, alignment: .leading)
            }
            below(content)
                .frame(width: QRCode.side, alignment: .leading)
                .frame(minHeight: 44, alignment: .top)
            HStack {
                Button("Reset Pairing") { model.reset() }
                    .disabled(!content.canReset)
                Button("Stop") { model.stop() }
                    .disabled(!content.canStop)
            }
            .frame(width: Self.width, alignment: .trailing)
        }
        .padding(20)
        .fixedSize()
    }

    @ViewBuilder
    private func center(_ content: RemotePanelContent) -> some View {
        switch content.center {
        case .code:
            if let code = model.code {
                // 位图正好是 240 pt 的像素数；最近邻，万一没落在整像素上也不糊。
                Image(code.image, scale: code.scale, label: Text("Pairing code"))
                    .interpolation(.none)
            } else {
                // 生成失败（理论上不会：最长的配对也在容量以内）。
                Color.clear
            }
        case .notice(let notice):
            VStack(spacing: 6) {
                Text(notice.message)
                    .font(.headline)
                if let detail = notice.detail {
                    Text(detail)
                        .foregroundStyle(.secondary)
                }
            }
            .multilineTextAlignment(.center)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(16)
            .background(RoundedRectangle(cornerRadius: 8).fill(.quaternary.opacity(0.5)))
            .accessibilityElement(children: .combine)
        }
    }

    private func details(_ content: RemotePanelContent) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            row("Address", content.host, small: content.address)
            row("Port", content.port)
            row("Status", content.status)
        }
    }

    private func row(_ label: String, _ value: String?, small: String? = nil) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(.caption)
                .foregroundStyle(.secondary)
            if let value {
                Text(value)
                    .textSelection(.enabled)
            } else {
                Text("—")
                    .accessibilityLabel("None")
            }
            if let small {
                Text(small)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }
        }
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private func below(_ content: RemotePanelContent) -> some View {
        if case .code = content.center {
            VStack(alignment: .leading, spacing: 6) {
                Text("Scan with Sotty on your iPhone.")
                if let warning = content.warning {
                    Label {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(warning.message)
                            if let detail = warning.detail {
                                Text(detail).foregroundStyle(.secondary)
                            }
                        }
                    } icon: {
                        Image(systemName: "info.circle")
                    }
                    .font(.callout)
                    .accessibilityElement(children: .combine)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Local Network | Tailscale。没选时两段都不亮；点任何一段（包括已经选中的）都报出去，报完按
/// 模型的状态改回来（Rust 不接受时不留在点的那段上）。
struct NetworkSegments: NSViewRepresentable {
    var selected: RemoteNetwork?
    /// 模型里现在选的段：点完以后 Rust 已经同步给了新状态，这时 selected 还是点之前的。
    var current: () -> RemoteNetwork?
    var onSelect: (RemoteNetwork) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeNSView(context: Context) -> NSSegmentedControl {
        let control = NSSegmentedControl(
            labels: RemoteNetwork.allCases.map(\.title), trackingMode: .selectOne,
            target: context.coordinator, action: #selector(Coordinator.clicked(_:)))
        control.segmentStyle = .automatic
        control.setAccessibilityLabel("Network")
        control.selectedSegment = selected?.rawValue ?? -1
        return control
    }

    func updateNSView(_ control: NSSegmentedControl, context: Context) {
        context.coordinator.parent = self
        control.selectedSegment = selected?.rawValue ?? -1
    }

    @MainActor
    final class Coordinator: NSObject {
        var parent: NetworkSegments

        init(_ parent: NetworkSegments) {
            self.parent = parent
        }

        @objc func clicked(_ sender: NSSegmentedControl) {
            guard let network = RemoteNetwork(rawValue: sender.selectedSegment) else { return }
            parent.onSelect(network)
            // onSelect 里 Rust 同步给了新状态，SwiftUI 下一轮才调 updateNSView：先按模型改好。
            sender.selectedSegment = parent.current()?.rawValue ?? -1
        }
    }
}

/// 建面板窗口（不显示）。关掉只是隐藏（isReleasedWhenClosed 为 false），入口留着它，下次再用。
/// 截屏和屏幕共享里看不到它（sharingType = .none）：二维码里有配对 token。
@MainActor
func makeRemotePanelWindow(model: RemotePanelModel) -> NSWindow {
    let controller = NSHostingController(rootView: RemotePanelView(model: model))
    controller.sizingOptions = [.preferredContentSize]
    let window = NSWindow(contentViewController: controller)
    window.title = "Share to iPhone"
    window.styleMask = [.titled, .closable]
    window.sharingType = .none
    window.isReleasedWhenClosed = false
    window.center()
    return window
}
