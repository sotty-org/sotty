// 共享给 iPhone 要的网络环境（docs/design/remote-qr-pairing.md §4.1，sotty.h 的
// sotty_app_set_network）：LocalHostName 和主网卡名。Rust 拿不到这两样，地址由它自己用 getifaddrs 列。
//
// 变化从两处来：SCDynamicStore 的各网卡 IPv4、IPv6，Global/IPv4（主网卡）和主机名；再加上
// NWPathMonitor 的路径变化，兜住 SCDynamicStore 不报的情况（例如 VPN 的 utun 地址出现、消失时
// 改不改 Interface/utunN/IPv4 还没核实）。哪一处报了都调一次 sotty_app_set_network，Rust 去抖 300 ms。
// 两者都只在有变化时回调，不轮询。

import Foundation
import Network
import SystemConfiguration

/// 交给 sotty_app_set_network 的两项。
struct NetworkEnvironment: Equatable {
    /// SCDynamicStoreCopyLocalHostName，不带 ".local"。
    var localHostName: String?
    /// State:/Network/Global/IPv4 的 PrimaryInterface，例如 "en0"。
    var primaryInterface: String?

    /// {"local_host_name": … | null, "primary_interface": … | null}
    var json: String {
        let object: [String: Any] = [
            "local_host_name": localHostName ?? NSNull(),
            "primary_interface": primaryInterface ?? NSNull(),
        ]
        // 只有字符串和 null，不会失败。
        let data = try! JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        return String(decoding: data, as: UTF8.self)
    }

    static let globalIPv4Key = SCDynamicStoreKeyCreateNetworkGlobalEntity(
        nil, kSCDynamicStoreDomainState, kSCEntNetIPv4)

    /// 现在的值。store 是 nil 时系统临时开一个会话。
    static func read(_ store: SCDynamicStore?) -> NetworkEnvironment {
        let name = SCDynamicStoreCopyLocalHostName(store) as String?
        let global = SCDynamicStoreCopyValue(store, globalIPv4Key) as? [String: Any]
        let primary = global?[kSCDynamicStorePropNetPrimaryInterface as String] as? String
        return NetworkEnvironment(
            localHostName: name?.isEmpty == false ? name : nil,
            primaryInterface: primary?.isEmpty == false ? primary : nil)
    }
}

/// 监听网络环境的变化，在主线程上调 changed。SCDynamicStore 的回调拿的是不带引用计数的指针：用完调
/// stop，忘了调的话 deinit 也停，回调不会碰到已经释放的对象。
@MainActor
final class NetworkWatcher {
    private(set) var store: SCDynamicStore?
    private var monitor: NWPathMonitor?
    private let changed: @MainActor () -> Void

    init(changed: @escaping @MainActor () -> Void) {
        self.changed = changed
    }

    /// SCDynamicStore 订阅的键：主网卡、主机名是固定的键，各网卡的地址是正则。
    static var notificationKeys: (keys: [CFString], patterns: [CFString]) {
        let keys = [NetworkEnvironment.globalIPv4Key, SCDynamicStoreKeyCreateHostNames(nil)]
        let patterns = [kSCEntNetIPv4, kSCEntNetIPv6].map {
            SCDynamicStoreKeyCreateNetworkInterfaceEntity(
                nil, kSCDynamicStoreDomainState, kSCCompAnyRegex, $0)
        }
        return (keys, patterns)
    }

    /// 开始监听。SCDynamicStore 开不起来时返回 false（NWPathMonitor 照样开）。
    @discardableResult
    func start() -> Bool {
        guard store == nil, monitor == nil else { return false }
        let monitor = NWPathMonitor()
        // 开始时会先报一次现在的路径：多调一次，Rust 去抖，代价可以忽略。
        monitor.pathUpdateHandler = { [weak self] _ in
            MainActor.assumeIsolated { self?.changed() }
        }
        monitor.start(queue: .main)
        self.monitor = monitor

        var context = SCDynamicStoreContext(
            version: 0, info: Unmanaged.passUnretained(self).toOpaque(), retain: nil, release: nil,
            copyDescription: nil)
        let callback: SCDynamicStoreCallBack = { _, _, info in
            guard let info else { return }
            MainActor.assumeIsolated {
                Unmanaged<NetworkWatcher>.fromOpaque(info).takeUnretainedValue().changed()
            }
        }
        guard let store = SCDynamicStoreCreate(nil, "Sotty" as CFString, callback, &context) else {
            return false
        }
        let (keys, patterns) = Self.notificationKeys
        guard SCDynamicStoreSetNotificationKeys(store, keys as CFArray, patterns as CFArray),
            SCDynamicStoreSetDispatchQueue(store, .main)
        else { return false }
        self.store = store
        return true
    }

    func stop() {
        Self.release(store: store, monitor: monitor)
        monitor = nil
        store = nil
    }

    // 持有者都是主线程上的对象，最后一个引用在主线程上放掉，deinit 也在主线程：SCDynamicStore 的回调
    // 排在主队列上，这时不会正在跑。
    deinit {
        Self.release(store: store, monitor: monitor)
    }

    /// 停掉回调：store 不再往主队列上派，monitor 取消。
    private nonisolated static func release(store: SCDynamicStore?, monitor: NWPathMonitor?) {
        monitor?.cancel()
        if let store {
            SCDynamicStoreSetDispatchQueue(store, nil)
        }
    }
}
