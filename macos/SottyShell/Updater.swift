// 检查更新（docs/design/upgrade-handoff.md §2.5.6）：隔一段时间读一次公开仓库的最新 release，比自己新就把
// DMG 下载下来，取出里面的 Sotty.app，核对它满足自己的签名要求（同一个 bundle id、同一个团队的
// Developer ID）并且公证过，放进缓存目录，再报给 Rust，角落里出现重启按钮。Applications 里的包这时不动：
// 退出时（点了按钮的重启，或者平时的 ⌘Q）才换上去，正在跑的进程不会读到换了的包。

import Foundation
import Security

final class Updater {
    /// 公开的 release，只放发布出去的 DMG。这个地址跳到最新那个的 .../releases/tag/v<版本号>。不用 REST API：
    /// 不登录时每个出口 IP 每小时只有 60 次，走代理时常被同一出口的别人用完（2026-12-04 实测 403）。
    static let feed = URL(string: "https://github.com/sotty-org/sotty/releases/latest")!
    static let interval: TimeInterval = 6 * 3600

    let bundle: URL
    let version: String
    /// 自己的 CDHash：磁盘上的包还是自己时才换（中间手动装了别的构建就不动它）。
    let own: Data
    let dir: URL
    let feed: URL
    private let requirement: SecRequirement
    private let ready: @MainActor (String?) -> Void
    private var timer: DispatchSourceTimer?
    /// 下载好、核对过的新版本：版本号和包。
    private(set) var staged: (version: String, app: URL)?

    /// requirement 是新包必须满足的签名要求，dir 放下载和换下来的包。ready 在主线程上调，参数是下载好的
    /// 版本号，nil 是之前报的那个不能用了。
    init(
        bundle: URL, version: String, own: Data, requirement: SecRequirement, dir: URL, feed: URL = Updater.feed,
        ready: @escaping @MainActor (String?) -> Void
    ) {
        self.bundle = bundle
        self.version = version
        self.own = own
        self.requirement = requirement
        self.dir = dir
        self.feed = feed
        self.ready = ready
    }

    /// 正在跑的自己的：新包要满足自己的签名要求（同一个 bundle id、同一个团队）。只有 Developer ID 签名的
    /// 发布版才检查：开发时的构建（ad-hoc、Apple Development）满足不了发布版的签名要求，下载了也装不上。
    /// 换不了包（包或者它所在的目录不能写，比如不是管理员、包归 root）也不查，免得按钮出来了却装不上。
    static func forRunningApp(
        bundle: URL, version: String, own: Data?, ready: @escaping @MainActor (String?) -> Void
    ) -> Updater? {
        let files = FileManager.default
        guard let own, files.isWritableFile(atPath: bundle.path),
            files.isWritableFile(atPath: bundle.deletingLastPathComponent().path)
        else { return nil }
        var me: SecCode?
        var requirement: SecRequirement?
        var developerID: SecRequirement?
        guard SecCodeCopySelf([], &me) == errSecSuccess, let me,
            SecCodeCopyDesignatedRequirement(unsafeBitCast(me, to: SecStaticCode.self), [], &requirement)
                == errSecSuccess,
            let requirement,
            SecRequirementCreateWithString(
                "anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13]" as CFString, [],
                &developerID) == errSecSuccess,
            SecCodeCheckValidity(me, [], developerID) == errSecSuccess,
            let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first
        else { return nil }
        return Updater(
            bundle: bundle, version: version, own: own, requirement: requirement,
            dir: caches.appendingPathComponent("com.hjdmlabs.sotty/Updates"), ready: ready)
    }

    /// 启动后一分钟查第一次，之后每 6 小时一次。
    func start() {
        let timer = DispatchSource.makeTimerSource(queue: .global(qos: .utility))
        timer.schedule(deadline: .now() + 60, repeating: Self.interval, leeway: .seconds(600))
        timer.setEventHandler { [weak self] in
            guard let self else { return }
            Task {
                do { try await self.check() } catch { NSLog("Sotty: update check failed: \(error)") }
            }
        }
        timer.resume()
        self.timer = timer
    }

    private struct Failure: Error, CustomStringConvertible {
        var description: String
    }

    func check() async throws {
        // 上次退出时换下来的旧包：那个进程早就退完了。在主线程上删，不和退出时的 install 交错。
        await MainActor.run { try? FileManager.default.removeItem(at: previous) }
        var request = URLRequest(url: feed)
        request.httpMethod = "HEAD"
        let (_, response) = try await URLSession.shared.data(for: request)
        try Self.succeeded(response)
        // 落在 .../releases/tag/v<版本号>；还没有 release 时落在 .../releases，不查。
        guard let landed = response.url, landed.deletingLastPathComponent().lastPathComponent == "tag" else {
            return
        }
        let tag = landed.lastPathComponent
        let latest = tag.hasPrefix("v") ? String(tag.dropFirst()) : tag
        let current = await MainActor.run { staged?.version }
        guard Self.newer(latest, than: version), current != latest else { return }
        let dmg = landed.deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("download").appendingPathComponent(tag)
            .appendingPathComponent("Sotty-\(latest).dmg")
        // 下面会清空目录，下载好的旧版本不能再拿去换，按钮也先撤掉。
        await MainActor.run {
            if staged != nil { ready(nil) }
            staged = nil
        }
        let (download, got) = try await URLSession.shared.download(from: dmg)
        defer { try? FileManager.default.removeItem(at: download) }
        try Self.succeeded(got)
        let app = try stage(dmg: download, version: latest)
        await MainActor.run {
            staged = (latest, app)
            ready(latest)
        }
    }

    /// 取出 DMG 里的包，核对签名、公证和版本号，放到 <dir>/<version>/Sotty.app。上次留下的都清掉。
    private func stage(dmg: URL, version: String) throws -> URL {
        let files = FileManager.default
        let mount = dir.appendingPathComponent("mount")
        // 上次挂上没卸掉（中途退出）的话目录删不掉，先卸。
        try? run("/usr/bin/hdiutil", "detach", "-force", mount.path)
        try? files.removeItem(at: dir)
        try files.createDirectory(at: mount, withIntermediateDirectories: true)
        try run("/usr/bin/hdiutil", "attach", "-nobrowse", "-noautoopen", "-readonly", "-mountpoint", mount.path,
                dmg.path)
        let app = dir.appendingPathComponent(version).appendingPathComponent(bundle.lastPathComponent)
        defer { try? run("/usr/bin/hdiutil", "detach", mount.path) }
        try files.createDirectory(at: app.deletingLastPathComponent(), withIntermediateDirectories: true)
        try run("/usr/bin/ditto", mount.appendingPathComponent("Sotty.app").path, app.path)
        try verify(app, version: version)
        return app
    }

    private func verify(_ app: URL, version: String) throws {
        var code: SecStaticCode?
        var notarized: SecRequirement?
        guard SecStaticCodeCreateWithPath(app as CFURL, [], &code) == errSecSuccess, let code,
            SecRequirementCreateWithString("notarized" as CFString, [], &notarized) == errSecSuccess
        else { throw Failure(description: "cannot read the signature of \(app.path)") }
        let flags = SecCSFlags(rawValue: kSecCSCheckAllArchitectures | kSecCSStrictValidate | kSecCSCheckNestedCode)
        for (name, requirement) in [("signed by this app's team", requirement), ("notarized", notarized)] {
            let status = SecStaticCodeCheckValidity(code, flags, requirement)
            guard status == errSecSuccess else { throw Failure(description: "update is not \(name) (\(status))") }
        }
        guard BuildIdentity.infoPlist(of: app)?["CFBundleShortVersionString"] as? String == version else {
            throw Failure(description: "update is not version \(version)")
        }
    }

    private func run(_ tool: String, _ arguments: String...) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: tool)
        process.arguments = arguments
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        try process.run()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else {
            throw Failure(description: "\(tool) \(arguments.first ?? "") exited \(process.terminationStatus)")
        }
    }

    /// 退出时调：把下载好的包换上去，旧包挪进缓存目录（下次检查时清掉）。Applications 里的已经不是自己
    /// （中间手动装过别的）时不换；下载好的包再核对一次（放在缓存里这段时间可能被删坏、被换掉）。
    /// 换不上时把旧包挪回去，返回 false。
    @discardableResult
    func install() -> Bool {
        // 读不出 CDHash（没签名的手动构建、包不完整）也不换：说不清那是不是自己。
        guard let staged, BuildIdentity.cdHash(of: bundle) == own else { return false }
        do { try verify(staged.app, version: staged.version) } catch {
            NSLog("Sotty: the downloaded update no longer checks out: \(error)")
            return false
        }
        let files = FileManager.default
        do {
            try? files.removeItem(at: previous)
            try files.moveItem(at: bundle, to: previous)
        } catch {
            NSLog("Sotty: couldn't move the old Sotty aside: \(error)")
            return false
        }
        do {
            try files.moveItem(at: staged.app, to: bundle)
        } catch {
            NSLog("Sotty: couldn't install Sotty \(staged.version): \(error)")
            try? files.moveItem(at: previous, to: bundle)
            return false
        }
        self.staged = nil
        return true
    }

    private var previous: URL { dir.appendingPathComponent("previous.app") }

    /// HTTP 不是 200 时（限流、没有这个文件）抛出：URLSession 照样把错误页当成功的回应给回来。
    private static func succeeded(_ response: URLResponse) throws {
        if let http = response as? HTTPURLResponse, http.statusCode != 200 {
            throw Failure(description: "\(http.url?.absoluteString ?? "") answered \(http.statusCode)")
        }
    }

    /// 版本号按数字逐段比：1.10 比 1.9 新。
    static func newer(_ a: String, than b: String) -> Bool {
        a.compare(b, options: .numeric) == .orderedDescending
    }
}
