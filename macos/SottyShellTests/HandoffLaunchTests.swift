// 起新版本之前的验签和起新实例（HandoffLaunch.swift）。假包放在 /private/tmp 下，用 codesign 做 ad-hoc
// 签名（不用钥匙串）；证书签的情况只能验"不满足"的一边。openApplication 换成记录调用的闭包，测试
// 不起任何 app。

import AppKit
import XCTest

@testable import SottyShell

@MainActor
final class HandoffLaunchTests: XCTestCase {
    private var root: URL!
    private let id = "com.hjdmlabs.sotty.test"

    override func setUpWithError() throws {
        let dir = URL(fileURLWithPath: "/private/tmp").appendingPathComponent("sotty-hl-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false)
        // realpath(3)，不用 resolvingSymlinksInPath：后者会把 /private/tmp 写回 /tmp。
        let real = try XCTUnwrap(realpath(dir.path, nil))
        defer { free(real) }
        root = URL(fileURLWithPath: String(cString: real))
        guard root.path.hasPrefix("/private/tmp/") else {
            throw NSError(
                domain: "HandoffLaunchTests", code: 1,
                userInfo: [NSLocalizedDescriptionKey: "scratch directory is \(root.path), not under /private/tmp"])
        }
    }

    override func tearDownWithError() throws {
        if let root { try? FileManager.default.removeItem(at: root) }
    }

    /// 建 Sotty.app（可执行文件拷 /usr/bin/true），signed 时用 codesign 做 ad-hoc 签名，签名标识符是
    /// identifier（nil 时 codesign 用 Info.plist 里的 bundle id）。beforeSigning 在签名之前往包里放东西。
    private func makeBundle(
        bundleID: String? = nil, signed: Bool = true, identifier: String? = nil,
        beforeSigning: (URL) throws -> Void = { _ in }
    ) throws -> URL {
        let app = root.appendingPathComponent("Sotty.app")
        let macos = app.appendingPathComponent("Contents/MacOS")
        try FileManager.default.createDirectory(at: macos, withIntermediateDirectories: true)
        let plist: [String: Any] = [
            "CFBundleExecutable": "Sotty", "CFBundleIdentifier": bundleID ?? id, "CFBundlePackageType": "APPL",
        ]
        let data = try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
        try data.write(to: app.appendingPathComponent("Contents/Info.plist"))
        try FileManager.default.copyItem(
            at: URL(fileURLWithPath: "/usr/bin/true"), to: macos.appendingPathComponent("Sotty"))
        try beforeSigning(app)
        if signed {
            let codesign = Process()
            codesign.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
            codesign.arguments = ["--sign", "-", "--force"] + (identifier.map { ["--identifier", $0] } ?? []) + [app.path]
            codesign.standardOutput = FileHandle.nullDevice
            codesign.standardError = FileHandle.nullDevice
            try codesign.run()
            codesign.waitUntilExit()
            XCTAssertEqual(codesign.terminationStatus, 0, "codesign failed")
        }
        return app
    }

    // MARK: - 自己的签名

    func testTheSignerIsReadFromTheSigningInformation() {
        let adhoc = NSNumber(value: SecCodeSignatureFlags.adhoc.rawValue)
        XCTAssertEqual(Signer.signer([kSecCodeInfoTeamIdentifier as String: "ABCDE12345"]), .team("ABCDE12345"))
        XCTAssertEqual(Signer.signer([kSecCodeInfoFlags as String: adhoc]), .adHoc)
        XCTAssertNil(Signer.signer([:]), "no team and not ad-hoc")
        XCTAssertNil(Signer.signer([kSecCodeInfoTeamIdentifier as String: ""]))
        XCTAssertNil(Signer.signer([kSecCodeInfoFlags as String: NSNumber(value: 0)]))
    }

    /// 测试跑在 xctest 进程里（不挂在 Sotty.app 上），读得出它的签名。
    func testTheRunningSignerIsReadable() {
        XCTAssertNotNil(Signer.running())
    }

    /// 真的、签名完整的 app 包（系统自带的计算器）按它自己的 bundle id 验得过，走的是和新包一样的
    /// 深度验签。顺便量一次要多久。
    func testARealAppBundlePasses() throws {
        let app = URL(fileURLWithPath: "/System/Applications/Calculator.app")
        let bundleID = try XCTUnwrap(BuildIdentity.infoPlist(of: app)?["CFBundleIdentifier"] as? String)
        let start = Date()
        XCTAssertNil(BundleSignature.verify(bundle: app, bundleID: bundleID, signer: .adHoc))
        print(String(format: "HandoffLaunchTests: verifying %@ took %.1f ms", app.lastPathComponent, -start.timeIntervalSinceNow * 1000))
        XCTAssertEqual(BundleSignature.verify(bundle: app, bundleID: id, signer: .adHoc), .signature)
    }

    // MARK: - 验新包

    func testAValidAdHocBundleWithTheSameIDPasses() throws {
        let app = try makeBundle()
        XCTAssertNil(BundleSignature.verify(bundle: app, bundleID: id, signer: .adHoc))
    }

    func testAMissingBundleIsNotFound() {
        let app = root.appendingPathComponent("Sotty.app")
        XCTAssertEqual(BundleSignature.verify(bundle: app, bundleID: id, signer: .adHoc), .notFound)
    }

    func testAnotherBundleIDFails() throws {
        let app = try makeBundle(bundleID: "com.example.other")
        XCTAssertEqual(BundleSignature.verify(bundle: app, bundleID: id, signer: .adHoc), .signature)
    }

    /// Info.plist 写的是别的 bundle id，签名标识符却是自己的：按 Info.plist 拒掉。
    func testAnotherBundleIDSignedWithOurIdentifierFails() throws {
        let app = try makeBundle(bundleID: "com.example.other", identifier: id)
        XCTAssertEqual(BundleSignature.verify(bundle: app, bundleID: id, signer: .adHoc), .signature)
    }

    /// Info.plist 写的是自己的 bundle id，签名标识符是别的：按 requirement 拒掉。
    func testOurBundleIDSignedWithAnotherIdentifierFails() throws {
        let app = try makeBundle(identifier: "com.example.other")
        XCTAssertEqual(BundleSignature.verify(bundle: app, bundleID: id, signer: .adHoc), .signature)
    }

    /// 签名时包里就有指向包外的符号链接：签名本身对得上，只有严格验签才拒（codesign --strict 的
    /// "invalid destination for symbolic link in bundle"）。
    func testASymlinkOutOfTheBundleFails() throws {
        let app = try makeBundle { app in
            let resources = app.appendingPathComponent("Contents/Resources")
            try FileManager.default.createDirectory(at: resources, withIntermediateDirectories: true)
            try FileManager.default.createSymbolicLink(
                at: resources.appendingPathComponent("link"), withDestinationURL: URL(fileURLWithPath: "/etc/hosts"))
        }
        XCTAssertEqual(BundleSignature.verify(bundle: app, bundleID: id, signer: .adHoc), .signature)
    }

    func testAnUnsignedBundleFails() throws {
        let app = try makeBundle(signed: false)
        XCTAssertEqual(BundleSignature.verify(bundle: app, bundleID: id, signer: .adHoc), .signature)
    }

    /// 签完以后改了里面的文件：签名封住的内容对不上。
    func testATamperedBundleFails() throws {
        let app = try makeBundle()
        let extra = app.appendingPathComponent("Contents/Resources")
        try FileManager.default.createDirectory(at: extra, withIntermediateDirectories: true)
        try Data("x".utf8).write(to: extra.appendingPathComponent("planted"))
        XCTAssertEqual(BundleSignature.verify(bundle: app, bundleID: id, signer: .adHoc), .signature)
    }

    /// 自己是证书签的，新包只是 ad-hoc 签的：不是同一个 team。
    func testAnAdHocBundleFailsWhenWeAreSignedByATeam() throws {
        let app = try makeBundle()
        XCTAssertEqual(BundleSignature.verify(bundle: app, bundleID: id, signer: .team("ABCDE12345")), .signature)
    }

    /// 自己的签名读不出来：不起。
    func testAnUnknownSignerFails() throws {
        let app = try makeBundle()
        XCTAssertEqual(BundleSignature.verify(bundle: app, bundleID: id, signer: nil), .signature)
    }

    func testTheRequirement() {
        XCTAssertEqual(BundleSignature.requirement(bundleID: id, signer: .adHoc), "identifier \"\(id)\"")
        XCTAssertEqual(
            BundleSignature.requirement(bundleID: id, signer: .team("ABCDE12345")),
            "anchor apple generic and identifier \"\(id)\" and certificate leaf[subject.OU] = \"ABCDE12345\"")
        XCTAssertNil(BundleSignature.requirement(bundleID: "a\" or true", signer: .adHoc))
        XCTAssertNil(BundleSignature.requirement(bundleID: "", signer: .adHoc))
        XCTAssertNil(BundleSignature.requirement(bundleID: id, signer: .team("X\" or \"")))
    }

    // MARK: - 起新实例

    private struct Opened {
        var url: URL
        var configuration: NSWorkspace.OpenConfiguration
        var done: @Sendable (NSRunningApplication?, (any Error)?) -> Void
    }

    private func launcher(verify: HandoffLaunchError? = nil) -> (HandoffLauncher, () -> [Opened]) {
        let bundle = root.appendingPathComponent("Sotty.app")
        let launcher = HandoffLauncher(bundle: bundle, bundleID: id, signer: .adHoc)
        launcher.verify = { _, _, _ in verify }
        var opened: [Opened] = []
        launcher.open = { opened.append(Opened(url: $0, configuration: $1, done: $2)) }
        return (launcher, { opened })
    }

    /// 等主线程上的报告。
    private func reports(
        _ launch: (@escaping @MainActor (Result<pid_t, HandoffLaunchError>) -> Void) -> Void, count: Int = 1
    ) -> [Result<pid_t, HandoffLaunchError>] {
        var got: [Result<pid_t, HandoffLaunchError>] = []
        launch { got.append($0) }
        let deadline = Date().addingTimeInterval(5)
        while got.count < count {
            guard Date() < deadline else {
                XCTFail("waited 5 s for \(count) report(s), got \(got)")
                break
            }
            RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        }
        return got
    }

    func testTheNewInstanceIsOpenedWithTheHandoffArguments() throws {
        let (launcher, opened) = launcher()
        var got: [Result<pid_t, HandoffLaunchError>] = []
        launcher.launch(socket: "/private/tmp/s.sock", nonce: "00ff", pid: 4321) { got.append($0) }
        let open = try XCTUnwrap(opened().first)
        XCTAssertEqual(opened().count, 1)
        XCTAssertEqual(open.url, launcher.bundle)
        XCTAssertTrue(open.configuration.createsNewApplicationInstance)
        XCTAssertFalse(open.configuration.activates)
        XCTAssertEqual(open.configuration.arguments, ["--sotty-handoff", "/private/tmp/s.sock", "00ff", "4321"])
        XCTAssertTrue(got.isEmpty, "nothing is reported before openApplication calls back")
    }

    /// 随便一个正在跑、有 pid 的 app，当成"起来了的 app"：NSRunningApplication 没法自己建，xctest 进程
    /// 自己的 current 不是 app，没有 pid。一个都没有（没有图形界面的环境）时跳过。
    private func someRunningApp() throws -> NSRunningApplication {
        guard let app = NSWorkspace.shared.runningApplications.first(where: { $0.processIdentifier > 0 }) else {
            throw XCTSkip("no running application to stand in for the new instance")
        }
        return app
    }

    /// 起来了报新进程的 pid。回调从别的线程来，报告在主线程上。
    func testALaunchedInstanceReportsItsPid() throws {
        let app = try someRunningApp()
        let (launcher, opened) = launcher()
        let got = reports { report in
            launcher.launch(socket: "s", nonce: "n", pid: 1) { result in
                XCTAssertTrue(Thread.isMainThread)
                report(result)
            }
            let done = opened()[0].done
            DispatchQueue.global().async { done(app, nil) }
        }
        XCTAssertEqual(got, [.success(app.processIdentifier)])
    }

    /// 报了错就算没起来，带着 app 也一样（不该有）。
    func testAnOpenErrorReportsFailed() throws {
        for app in [nil, try someRunningApp()] {
            let (launcher, opened) = launcher()
            let got = reports { report in
                launcher.launch(socket: "s", nonce: "n", pid: 1, report: report)
                let done = opened()[0].done
                DispatchQueue.global().async { done(app, NSError(domain: "test", code: 1)) }
            }
            XCTAssertEqual(got, [.failure(.failed)], "app: \(String(describing: app))")
        }
    }

    /// 没有 app 也没有错误（不该有）：当作没起来。
    func testNoAppAndNoErrorReportsFailed() {
        let (launcher, opened) = launcher()
        let got = reports { report in
            launcher.launch(socket: "s", nonce: "n", pid: 1, report: report)
            let done = opened()[0].done
            DispatchQueue.global().async { done(nil, nil) }
        }
        XCTAssertEqual(got, [.failure(.failed)])
    }

    /// 验签不过：不起，原样报验签的原因。
    func testAFailedCheckDoesNotOpen() {
        for error in [HandoffLaunchError.notFound, .signature] {
            let (launcher, opened) = launcher(verify: error)
            var got: [Result<pid_t, HandoffLaunchError>] = []
            launcher.launch(socket: "s", nonce: "n", pid: 1) { got.append($0) }
            XCTAssertEqual(got, [.failure(error)])
            XCTAssertTrue(opened().isEmpty)
        }
    }

    /// 默认的 open 在测试进程里什么也不做：不起 app，也不回调。
    func testTheDefaultOpenDoesNothingInTests() {
        let launcher = HandoffLauncher(bundle: root.appendingPathComponent("Sotty.app"), bundleID: id, signer: .adHoc)
        let called = Flag()
        launcher.open(launcher.bundle, NSWorkspace.OpenConfiguration()) { _, _ in called.set() }
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        XCTAssertFalse(called.value)
    }
}

/// 回调可能从别的线程来，记一下有没有调过。
private final class Flag: @unchecked Sendable {
    private let lock = NSLock()
    private var on = false
    var value: Bool { lock.withLock { on } }
    func set() { lock.withLock { on = true } }
}
