// Share to iPhone 面板（docs/design/remote-qr-pairing.md §3）的状态和模型。Rust 给整窗状态的 JSON
// （sotty.h 的 sotty_remote_open），这里解码、换算成界面上每一处显示什么；面板上的操作编成 JSON 交给
// 入口给的 send。和 Rust 通信的是 RemotePanelController.swift，这个文件不 import CSotty，单元测试不用
// 链接 Rust。
//
// 状态里有配对 token 和手机给的设备名：哪里都不打印、不写日志，类型也不带 CustomStringConvertible。

import AppKit
import SwiftUI

/// sotty_remote_open、sotty_remote_event 的返回和 REMOTE_STATE 的数据。键都在，值可能是 null。
struct RemoteState: Decodable, Equatable {
    enum Phase: Equatable {
        case off, loading, waiting, listening, error
        /// 以后加的阶段：当成 error 显示 Rust 给的话。
        case unknown
    }

    struct Available: Decodable, Equatable {
        var lan = false
        var tailscale = false
    }

    struct Device: Decodable, Equatable {
        var name: String
        var control: Bool
    }

    /// "lan"、"tailscale"、"custom"（`sotty remote start` 开的），没在共享时 nil。
    var network: String?
    var phase: Phase = .off
    var message: String?
    var detail: String?
    var host: String?
    var address: String?
    var port: Int?
    var available = Available()
    var devices: [Device] = []
    var canReset = false
    var canStop = false
    /// 二维码的内容，原样编码，不重新序列化。
    var pairing: String?

    init() {}

    private enum Keys: String, CodingKey {
        case network, phase, message, detail, host, address, port, available, devices, canReset,
            canStop, pairing
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        network = try c.decodeIfPresent(String.self, forKey: .network)
        phase =
            switch try c.decode(String.self, forKey: .phase) {
            case "off": .off
            case "loading": .loading
            case "waiting": .waiting
            case "listening": .listening
            case "error": .error
            default: .unknown
            }
        message = try c.decodeIfPresent(String.self, forKey: .message)
        detail = try c.decodeIfPresent(String.self, forKey: .detail)
        host = try c.decodeIfPresent(String.self, forKey: .host)
        address = try c.decodeIfPresent(String.self, forKey: .address)
        port = try c.decodeIfPresent(Int.self, forKey: .port)
        available = try c.decodeIfPresent(Available.self, forKey: .available) ?? Available()
        devices = try c.decodeIfPresent([Device].self, forKey: .devices) ?? []
        canReset = try c.decodeIfPresent(Bool.self, forKey: .canReset) ?? false
        canStop = try c.decodeIfPresent(Bool.self, forKey: .canStop) ?? false
        pairing = try c.decodeIfPresent(String.self, forKey: .pairing)
    }

    /// 解不开时是空的状态：什么都不显示，按钮都不能点。
    static func decode(_ json: String) -> RemoteState {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return (try? decoder.decode(Self.self, from: Data(json.utf8))) ?? RemoteState(empty: ())
    }

    private init(empty: Void) {
        phase = .unknown
    }
}

/// 分段控件的两段，顺序就是段的下标。
enum RemoteNetwork: Int, CaseIterable {
    case lan, tailscale

    var id: String {
        switch self {
        case .lan: "lan"
        case .tailscale: "tailscale"
        }
    }

    var title: String {
        switch self {
        case .lan: "Local Network"
        case .tailscale: "Tailscale"
        }
    }

    init?(id: String?) {
        guard let match = Self.allCases.first(where: { $0.id == id }) else { return nil }
        self = match
    }
}

/// 界面上每一处显示什么，由状态算出来。
struct RemotePanelContent: Equatable {
    /// Rust 给的一句话和下面的说明（sentence-style，原样显示）。
    struct Notice: Equatable {
        var message: String
        var detail: String?
    }

    /// 中间那一块：二维码，或者一句话加说明。
    enum Center: Equatable {
        case code(String)
        case notice(Notice)
    }

    /// 选中的段；没在共享、CLI 开的（custom）时都不选。
    var selected: RemoteNetwork?
    var center: Center
    /// 在监听时 Rust 给的 message 是提醒（例如身份没存进钥匙串），显示在二维码下面。
    var warning: Notice?
    var host: String?
    /// Address 下面那行小字；和 host 一样时不显示。
    var address: String?
    var port: String?
    var status: String
    var canReset: Bool
    var canStop: Bool

    init(_ state: RemoteState) {
        selected = RemoteNetwork(id: state.network)
        if state.phase == .listening, let pairing = state.pairing, !pairing.isEmpty {
            center = .code(pairing)
            warning = state.message.map { Notice(message: $0, detail: state.detail) }
        } else {
            center = .notice(Notice(message: state.message ?? "", detail: state.detail))
        }
        host = state.host
        address = state.address == state.host ? nil : state.address
        port = state.port.map(String.init)
        status = Self.status(state)
        canReset = state.canReset
        canStop = state.canStop
    }

    /// Status 那一行。Rust 不给这一句，按阶段和连着的手机拼。拿着控制权的那台手机名字后面标
    /// "(In Control)"：手机在打字时 Mac 上的人看得出是谁。控制权同时只在一台手机上。
    static func status(_ state: RemoteState) -> String {
        switch state.phase {
        case .off:
            return "Stopped"
        case .loading:
            return "Starting"
        case .waiting:
            return "Waiting for Network"
        case .error, .unknown:
            return "Not Sharing"
        case .listening:
            let names = state.devices.map { device in
                // 没给名字的：在 "Connected to …" 这句里，按 HIG 冠词小写，和共享图标的 tooltip 一样。
                let name = device.name.isEmpty ? "an iPhone" : device.name
                return device.control ? "\(name) (In Control)" : name
            }
            guard !names.isEmpty else { return "Waiting for iPhone" }
            return "Connected to \(list(names))"
        }
    }

    /// "A"、"A and B"、"A, B, and C"。界面文案是英文，不随系统语言换。
    static func list(_ names: [String]) -> String {
        switch names.count {
        case 0: return ""
        case 1: return names[0]
        case 2: return "\(names[0]) and \(names[1])"
        default: return names.dropLast().joined(separator: ", ") + ", and \(names[names.count - 1])"
        }
    }
}

/// 面板的模型。二维码的图像按 pairing 和屏幕的缩放缓存，两者变了才重新生成。
@MainActor
final class RemotePanelModel: ObservableObject {
    @Published private(set) var content = RemotePanelContent(RemoteState())
    /// 当前的二维码，nil 是没有（不在监听、面板关了、生成失败）。
    @Published private(set) var code: QRCode.Rendered?
    /// 窗口的 backingScaleFactor。
    private(set) var scale: CGFloat = 2
    private var sendEvent: (String) -> Void
    /// 点了 Reset Pairing：入口弹确认的 sheet，确认了才调传进去的闭包。
    var confirmReset: (@escaping () -> Void) -> Void = { _ in }

    init(send: @escaping (String) -> Void = { _ in }) {
        sendEvent = send
    }

    func update(json: String) {
        update(RemoteState.decode(json))
    }

    func update(_ state: RemoteState) {
        let next = RemotePanelContent(state)
        if next != content { content = next }
        renderCode()
    }

    func setScale(_ scale: CGFloat) {
        guard scale > 0, scale != self.scale else { return }
        self.scale = scale
        code = nil
        renderCode()
    }

    /// 面板关了：丢掉二维码和 pairing。
    func clear() {
        content = RemotePanelContent(RemoteState())
        code = nil
    }

    private func renderCode() {
        guard case .code(let pairing) = content.center else {
            code = nil
            return
        }
        let pixels = Int((QRCode.side * scale).rounded(.up))
        if let code, code.payload == pairing, code.pixels == pixels { return }
        code = QRCode.render(pairing, pixels: pixels, scale: scale)
    }

    /// 点了一段。点的就是现在的网络时 Rust 重试一次。
    func select(_ network: RemoteNetwork) {
        send(["action": "select", "network": network.id])
    }

    func stop() {
        send(["action": "stop"])
    }

    /// Reset Pairing：先确认，确认了才发。
    func reset() {
        confirmReset { [weak self] in self?.send(["action": "reset"]) }
    }

    /// 面板回到前面。
    func refresh() {
        send(["action": "refresh"])
    }

    /// 换掉事件交给谁。测试用：记下发了什么，不交给 Rust。
    func setSend(_ send: @escaping (String) -> Void) {
        sendEvent = send
    }

    private func send(_ event: [String: String]) {
        guard
            let data = try? JSONSerialization.data(withJSONObject: event, options: [.sortedKeys]),
            let text = String(data: data, encoding: .utf8)
        else { return }
        sendEvent(text)
    }
}
