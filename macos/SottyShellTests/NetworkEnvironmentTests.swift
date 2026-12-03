// 网络环境（NetworkEnvironment.swift）：交给 sotty_app_set_network 的 JSON（取不到的项是 null）、
// SCDynamicStore 订阅的键、Runtime 什么时候报。读本机的主机名只在冒烟测试里读一次，不打印。

import AppKit
import XCTest

@testable import SottyShell

@MainActor
final class NetworkEnvironmentTests: XCTestCase {
    func object(_ json: String) throws -> [String: Any] {
        try XCTUnwrap(JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any])
    }

    func testTheJSONHasBothKeysEvenWhenMissing() throws {
        let missing = try object(NetworkEnvironment().json)
        XCTAssertEqual(Set(missing.keys), ["local_host_name", "primary_interface"])
        XCTAssertTrue(missing["local_host_name"] is NSNull)
        XCTAssertTrue(missing["primary_interface"] is NSNull)

        let noName = try object(NetworkEnvironment(localHostName: nil, primaryInterface: "en0").json)
        XCTAssertTrue(noName["local_host_name"] is NSNull)
        XCTAssertEqual(noName["primary_interface"] as? String, "en0")

        let both = try object(
            NetworkEnvironment(localHostName: "Henry\"s-Mac", primaryInterface: "en7").json)
        XCTAssertEqual(both["local_host_name"] as? String, "Henry\"s-Mac")
        XCTAssertEqual(both["primary_interface"] as? String, "en7")
    }

    func testTheWatchedKeys() {
        let (keys, patterns) = NetworkWatcher.notificationKeys
        XCTAssertEqual(
            Set(keys.map { $0 as String }), ["State:/Network/Global/IPv4", "Setup:/Network/HostNames"])
        XCTAssertEqual(
            Set(patterns.map { $0 as String }),
            ["State:/Network/Interface/[^/]+/IPv4", "State:/Network/Interface/[^/]+/IPv6"])
    }

    /// 读系统的值：取不到时是 nil，取到的不是空字符串，LocalHostName 不带 ".local"。
    func testReadingTheSystemValues() {
        let environment = NetworkEnvironment.read(nil)
        XCTAssertNotEqual(environment.localHostName, "")
        XCTAssertNotEqual(environment.primaryInterface, "")
        XCTAssertFalse(environment.localHostName?.hasSuffix(".local") ?? false)
    }

    /// watchNetwork 当场报一次（sotty_app_start 之前），再调不重复开；shutdown 以后不再报。
    func testTheRuntimeReportsWhenItStartsWatching() throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("sotty-network-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        let argv = HostPaths.argvJSON(
            bundle: Bundle(for: Self.self), configDir: dir.appendingPathComponent("config"),
            stateDir: dir.appendingPathComponent("state"))
        let runtime = try XCTUnwrap(Runtime(argvJSON: argv))
        runtime.silenceForTests()
        var pushed: [String] = []
        runtime.readNetwork = { NetworkEnvironment(localHostName: "Test-Mac", primaryInterface: nil) }
        runtime.setNetwork = { _, json in pushed.append(json) }
        runtime.watchNetwork()
        XCTAssertGreaterThanOrEqual(pushed.count, 1)
        XCTAssertEqual(pushed.first, NetworkEnvironment(localHostName: "Test-Mac", primaryInterface: nil).json)
        let count = pushed.count
        runtime.watchNetwork()
        XCTAssertEqual(pushed.count, count, "already watching")
        runtime.shutdown()
        runtime.pushNetwork()
        XCTAssertEqual(pushed.count, count, "no app after shutdown")
    }

    /// 监听器的回调在主线程上：开始时 NWPathMonitor 先报一次现在的路径。停了以后不再回调。
    func testTheWatcherReportsTheCurrentPathOnTheMainThread() {
        var changes = 0
        let watcher = NetworkWatcher {
            XCTAssertTrue(Thread.isMainThread)
            changes += 1
        }
        XCTAssertTrue(watcher.start())
        XCTAssertNotNil(watcher.store)
        XCTAssertFalse(watcher.start(), "already started")
        waitUntil("the first path update", changes, timeout: 5) { $0 >= 1 }
        watcher.stop()
        XCTAssertNil(watcher.store)
        let stopped = changes
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
        XCTAssertEqual(changes, stopped)
    }

    /// 忘了 stop 就放掉：对象照常释放（回调不持有它），之后主队列上不会有回调碰到它。
    func testAWatcherReleasedWithoutStopGoesAway() {
        var changes = 0
        weak var gone: NetworkWatcher?
        do {
            let watcher = NetworkWatcher { changes += 1 }
            XCTAssertTrue(watcher.start())
            waitUntil("the first path update", changes, timeout: 5) { $0 >= 1 }
            gone = watcher
        }
        XCTAssertNil(gone)
        let released = changes
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
        XCTAssertEqual(changes, released)
    }
}
