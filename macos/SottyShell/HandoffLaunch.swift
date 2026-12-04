// 起新版本的 Sotty 来接手（docs/design/upgrade-handoff.md §3.2，sotty.h 的 HANDOFF_LAUNCH）：先验新包的
// 签名（D6），再用 NSWorkspace.openApplication 另起一个实例，结果报给 Rust。交过去的是所有 shell、屏幕
// 内容和 IPC 的 token，所以路径上换进来的包要是自己人签的才起。
// socket、nonce，以及带着它们的 arguments，都不写进日志。

import AppKit
import Security

/// 没能起新进程的原因，和 sotty.h 的 sotty_handoff_launch_error_e 同值。
enum HandoffLaunchError: UInt8, Error, Equatable {
    /// 包的路径上没有东西，或者读不了 Info.plist。
    case notFound = 0
    /// 验签不过：bundle id 不同、签名无效、team 不同，或者自己的签名读不出来。
    case signature = 1
    /// openApplication 报错。
    case failed = 2
}

/// 自己是怎么签的，决定新包要满足什么。启动时尽早取一次存起来：取的是可执行文件现在那个路径上的
/// 签名，旧包被删掉以后就取不到了。
enum Signer: Equatable {
    /// 证书签的：新包要是同一个 team 的证书签的。
    case team(String)
    /// ad-hoc 签的（开发构建）：新包只要签名有效。
    case adHoc

    /// 正在跑的代码的签名。没签名、读不了时 nil：这时不起新进程（报 signature）。
    static func running() -> Signer? {
        var code: SecCode?
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code else { return nil }
        var info: CFDictionary?
        guard SecCodeCopySigningInformation(
            unsafeBitCast(code, to: SecStaticCode.self), SecCSFlags(rawValue: kSecCSSigningInformation), &info)
            == errSecSuccess,
            let dict = info as? [String: Any]
        else { return nil }
        return signer(dict)
    }

    /// 从签名信息里认：有 team id 是证书签的；没有 team id、带 ad-hoc 标志的是 ad-hoc；别的认不了。
    static func signer(_ info: [String: Any]) -> Signer? {
        if let team = info[kSecCodeInfoTeamIdentifier as String] as? String, !team.isEmpty {
            return .team(team)
        }
        let flags = (info[kSecCodeInfoFlags as String] as? NSNumber)?.uint32Value ?? 0
        return flags & SecCodeSignatureFlags.adhoc.rawValue != 0 ? .adHoc : nil
    }
}

enum BundleSignature {
    /// 新包要满足的 requirement：签名标识符是自己的 bundle id；证书签的再要求 Apple 发的证书、
    /// 叶子证书的 OU 是同一个 team。bundle id 或 team id 里有引号这类字符时 nil（不拼）。
    static func requirement(bundleID: String, signer: Signer) -> String? {
        let allowed = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-")
        func plain(_ s: String) -> Bool { !s.isEmpty && s.unicodeScalars.allSatisfy(allowed.contains) }
        guard plain(bundleID) else { return nil }
        switch signer {
        case .adHoc:
            return "identifier \"\(bundleID)\""
        case .team(let team):
            guard plain(team) else { return nil }
            return "anchor apple generic and identifier \"\(bundleID)\" and certificate leaf[subject.OU] = \"\(team)\""
        }
    }

    /// 验 bundle 上的包：Info.plist 读得出来，bundle id 是 bundleID，签名有效（连带里面嵌的代码，按严格的
    /// 规则验，并且不许有指向包外的符号链接），满足 requirement。通过时 nil。
    static func verify(bundle: URL, bundleID: String, signer: Signer?) -> HandoffLaunchError? {
        guard let plist = BuildIdentity.infoPlist(of: bundle) else { return .notFound }
        guard let signer, plist["CFBundleIdentifier"] as? String == bundleID,
            let text = requirement(bundleID: bundleID, signer: signer)
        else { return .signature }
        var requirement: SecRequirement?
        var code: SecStaticCode?
        guard SecRequirementCreateWithString(text as CFString, [], &requirement) == errSecSuccess,
            let requirement,
            SecStaticCodeCreateWithPath(bundle as CFURL, [], &code) == errSecSuccess, let code
        else { return .signature }
        // 只有 kSecCSStrictValidate 时，签名时就在包里、指向包外的符号链接照样能过；codesign --strict
        // 会拒，这里要 kSecCSRestrictSymlinks。
        let flags = SecCSFlags(
            rawValue: kSecCSCheckAllArchitectures | kSecCSCheckNestedCode | kSecCSStrictValidate
                | kSecCSRestrictSymlinks)
        return SecStaticCodeCheckValidity(code, flags, requirement) == errSecSuccess ? nil : .signature
    }
}

/// 处理一次 HANDOFF_LAUNCH：验签、起新实例，在主线程上报一次结果。
@MainActor
final class HandoffLauncher {
    typealias Open = (URL, NSWorkspace.OpenConfiguration, @escaping @Sendable (NSRunningApplication?, (any Error)?) -> Void)
        -> Void

    nonisolated static let argument = "--sotty-handoff"

    let bundle: URL
    let bundleID: String
    /// 启动时取的（Signer.running()）。
    let signer: Signer?
    /// 验签。测试换掉。
    var verify: (URL, String, Signer?) -> HandoffLaunchError? = BundleSignature.verify
    /// 起新实例。测试换成记录调用的闭包。加载了 XCTest 的进程里默认实现什么也不做（也不回调）：
    /// 测试不能真的起一个 Sotty。
    var open: Open = { url, configuration, done in
        guard NSClassFromString("XCTestCase") == nil else { return }
        NSWorkspace.shared.openApplication(at: url, configuration: configuration, completionHandler: done)
    }

    init(bundle: URL, bundleID: String, signer: Signer?) {
        self.bundle = bundle
        self.bundleID = bundleID
        self.signer = signer
    }

    /// 起来了报 pid，起不来报原因。report 在主线程上调，每次 launch 只调一次。
    func launch(
        socket: String, nonce: String, pid: pid_t,
        report: @escaping @MainActor (Result<pid_t, HandoffLaunchError>) -> Void
    ) {
        if let error = verify(bundle, bundleID, signer) {
            report(.failure(error))
            return
        }
        open(bundle, Self.configuration(socket: socket, nonce: nonce, pid: pid)) { app, error in
            // 不在主线程上。出错时没有 app；两个都没有（不该有）也算没起来。
            let pid = error == nil ? app?.processIdentifier : nil
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    if let pid, pid > 0 {
                        report(.success(pid))
                    } else {
                        report(.failure(.failed))
                    }
                }
            }
        }
    }

    /// 另起一个实例，不激活（新进程窗口建好以后自己激活），参数 --sotty-handoff <socket> <nonce> <pid>。
    static func configuration(socket: String, nonce: String, pid: pid_t) -> NSWorkspace.OpenConfiguration {
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.createsNewApplicationInstance = true
        configuration.activates = false
        configuration.arguments = [Self.argument, socket, nonce, String(pid)]
        return configuration
    }
}
