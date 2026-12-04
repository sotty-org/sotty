// 磁盘上的 Sotty 换没换（docs/design/upgrade-handoff.md §2.5.1、§2.5.5）：装了新的构建，角落里才出现
// 重启按钮。"是不是同一个构建"按主可执行文件的 CDHash 比，不按版本号：开发期间每次 --install 的
// CFBundleShortVersionString 和 CFBundleVersion 都一样（都是 0.1.0），按版本号比按钮永远不出现。
// 版本号只用来写 tooltip。结果经 sotty_app_set_installed_version 交给 Rust，显示不显示由 Rust 定。

import Foundation
import Security

/// 磁盘上的包和正在跑的自己比的结果，和 sotty.h 的 sotty_installed_e 同值。
enum InstalledChange: UInt8, Equatable {
    /// 同一个构建，或者包不在、读不了、没签名（不报"有新版本"）。
    case same = 0
    /// 构建不同，版本号一样。
    case newBuild = 1
    /// 构建不同，版本号也不同。
    case newVersion = 2
    /// 磁盘上的没换，新版本下载好了，退出时换上（Updater.swift）。
    case downloaded = 3
}

/// 一次比较的结果：change 和新包的版本号（same 时没有）。
struct InstalledBuild: Equatable {
    var change: InstalledChange
    var version: String?

    static let same = InstalledBuild(change: .same, version: nil)
}

enum BuildIdentity {
    /// 自己的 CDHash。启动时尽早取一次存起来：SecCodeCopySelf 读的是可执行文件现在那个路径上的签名，
    /// 不是内存里正在跑的代码，旧包被挪走还能取到，被删掉以后就取不到了（实测返回 100002）。
    static func running() -> Data? {
        var code: SecCode?
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code else { return nil }
        // SecCodeCopySigningInformation 也收 SecCode（头文件："a SecCodeRef or SecStaticCodeRef"），Swift 里
        // 两个是不同的类型，按 CF 对象原样转过去。
        var info: CFDictionary?
        guard SecCodeCopySigningInformation(
            unsafeBitCast(code, to: SecStaticCode.self), SecCSFlags(rawValue: kSecCSSigningInformation), &info)
            == errSecSuccess
        else { return nil }
        return unique(info)
    }

    /// 磁盘上某个可执行文件的 CDHash；文件不在、没签名时 nil。
    static func onDisk(_ executable: URL) -> Data? {
        var code: SecStaticCode?
        guard SecStaticCodeCreateWithPath(executable as CFURL, [], &code) == errSecSuccess, let code else {
            return nil
        }
        var info: CFDictionary?
        guard SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info)
            == errSecSuccess
        else { return nil }
        return unique(info)
    }

    private static func unique(_ info: CFDictionary?) -> Data? {
        guard let dict = info as? [String: Any], let hash = dict[kSecCodeInfoUnique as String] as? Data,
            !hash.isEmpty
        else { return nil }
        return hash
    }

    /// 包里的 Info.plist。直接读文件，不用 Bundle(url:)：Foundation 按路径缓存 Bundle，包换了以后读到的
    /// 还是旧的。
    static func infoPlist(of bundle: URL) -> [String: Any]? {
        let url = bundle.appendingPathComponent("Contents/Info.plist")
        guard let data = try? Data(contentsOf: url),
            let plist = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any]
        else { return nil }
        return plist
    }

    /// 包的主可执行文件的 CDHash；包不完整、没签名时 nil。
    static func cdHash(of bundle: URL) -> Data? {
        guard let name = infoPlist(of: bundle)?["CFBundleExecutable"] as? String, !name.isEmpty,
            !name.contains("/")
        else { return nil }
        return onDisk(bundle.appendingPathComponent("Contents/MacOS").appendingPathComponent(name))
    }

    /// bundle 上的包和自己（CDHash 是 own、版本号是 ownVersion）比。读不了的一律当作 same。
    static func compare(bundle: URL, own: Data, ownVersion: String?) -> InstalledBuild {
        guard let hash = cdHash(of: bundle) else { return .same }
        if hash == own { return .same }
        // 新包没写版本号时说不出"装的是哪个版本"，按只是构建不同报。
        let version = infoPlist(of: bundle)?["CFBundleShortVersionString"] as? String
        let change: InstalledChange = version == nil || version == ownVersion ? .newBuild : .newVersion
        return InstalledBuild(change: change, version: version)
    }

    /// 包在 /Applications 或 ~/Applications 下面（按 realpath 解析以后看）才监视：别处（比如
    /// ~/Documents 下的构建目录）打开父目录可能弹出访问权限的询问，开发时直接跑的构建也不需要按钮。
    static func watchable(_ bundle: URL, home: URL) -> Bool {
        func real(_ url: URL) -> String? {
            guard let resolved = realpath(url.path, nil) else { return nil }
            defer { free(resolved) }
            return String(cString: resolved)
        }
        guard let path = real(bundle) else { return false }
        let roots = ["/Applications"] + (real(home).map { [$0 + "/Applications"] } ?? [])
        return roots.contains { path.hasPrefix($0 + "/") }
    }
}

/// 监视包所在的目录：目录里有东西挪进挪出（--install 是先把旧包挪走、再把新包挪进来）就等它稳定
/// 一会儿，再和自己比一次，结果和上次报的不同才报。用 DispatchSource 的文件系统对象源（底下是 kqueue），
/// 空闲时不唤醒。start 时先比一次：包可能在启动途中就换了。
final class InstalledBuildWatcher {
    let bundle: URL
    let own: Data
    let ownVersion: String?
    /// 最后一次变化以后等这么久再比。
    let settle: TimeInterval
    private let queue: DispatchQueue
    private let report: (InstalledBuild) -> Void
    private var source: DispatchSourceFileSystemObject?
    private var pending: DispatchWorkItem?
    private var last = InstalledBuild.same

    /// report 在 queue 上调，只在结果变了时调。
    init(
        bundle: URL, own: Data, ownVersion: String?, settle: TimeInterval = 1, queue: DispatchQueue = .main,
        report: @escaping (InstalledBuild) -> Void
    ) {
        self.bundle = bundle
        self.own = own
        self.ownVersion = ownVersion
        self.settle = settle
        self.queue = queue
        self.report = report
    }

    deinit { stop() }

    /// 开始监视。目录打不开时返回 false（什么也不报）。
    @discardableResult
    func start() -> Bool {
        guard source == nil else { return true }
        let fd = open(bundle.deletingLastPathComponent().path, O_EVTONLY)
        guard fd >= 0 else { return false }
        let source = DispatchSource.makeFileSystemObjectSource(
            fileDescriptor: fd, eventMask: [.write, .rename, .delete, .link], queue: queue)
        source.setEventHandler { [weak self] in self?.changed() }
        source.setCancelHandler { close(fd) }
        self.source = source
        source.resume()
        queue.async { [weak self] in self?.check() }
        return true
    }

    func stop() {
        pending?.cancel()
        pending = nil
        source?.cancel()
        source = nil
    }

    private func changed() {
        pending?.cancel()
        let item = DispatchWorkItem { [weak self] in self?.check() }
        pending = item
        queue.asyncAfter(deadline: .now() + settle, execute: item)
    }

    private func check() {
        guard source != nil else { return }
        let now = BuildIdentity.compare(bundle: bundle, own: own, ownVersion: ownVersion)
        guard now != last else { return }
        last = now
        report(now)
    }
}
