// 磁盘上的包换没换（InstalledBuild.swift）。假包放在 /private/tmp 下，可执行文件拷系统自带的、已经签好
// 名的程序（两个不同的程序就是两个不同的构建），不碰 /Applications，也不起任何 app。

import XCTest

@testable import SottyShell

final class InstalledBuildTests: XCTestCase {
    private var root: URL!
    private let buildA = URL(fileURLWithPath: "/usr/bin/true")
    private let buildB = URL(fileURLWithPath: "/bin/ls")

    override func setUpWithError() throws {
        // 不用 $TMPDIR：测试里所有路径都放 /private/tmp（upgrade-handoff.md §10）。
        let dir = URL(fileURLWithPath: "/private/tmp").appendingPathComponent("sotty-ib-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false)
        // realpath(3)，不用 resolvingSymlinksInPath：后者会把 /private/tmp 写回 /tmp。
        let real = try XCTUnwrap(realpath(dir.path, nil))
        defer { free(real) }
        root = URL(fileURLWithPath: String(cString: real))
        guard root.path.hasPrefix("/private/tmp/") else {
            throw NSError(
                domain: "InstalledBuildTests", code: 1,
                userInfo: [NSLocalizedDescriptionKey: "scratch directory is \(root.path), not under /private/tmp"])
        }
    }

    override func tearDownWithError() throws {
        if let root { try? FileManager.default.removeItem(at: root) }
    }

    /// 在 dir 下建 Sotty.app：Info.plist 写 executable 和 version，Contents/MacOS/<executable> 拷 binary
    /// （nil 时不放）。
    @discardableResult
    private func makeBundle(
        _ dir: URL, binary: URL?, version: String? = "0.1.0", executable: String = "Sotty"
    ) throws -> URL {
        let app = dir.appendingPathComponent("Sotty.app")
        let macos = app.appendingPathComponent("Contents/MacOS")
        try FileManager.default.createDirectory(at: macos, withIntermediateDirectories: true)
        var plist: [String: Any] = ["CFBundleExecutable": executable, "CFBundleIdentifier": "com.hjdmlabs.sotty.test"]
        if let version { plist["CFBundleShortVersionString"] = version }
        let data = try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
        try data.write(to: app.appendingPathComponent("Contents/Info.plist"))
        if let binary {
            try FileManager.default.copyItem(at: binary, to: macos.appendingPathComponent(executable))
        }
        return app
    }

    private func hash(_ binary: URL) throws -> Data {
        try XCTUnwrap(BuildIdentity.onDisk(binary), "no CDHash for \(binary.path)")
    }

    // MARK: - 比较

    func testTheRunningCodeHasTheSameHashAsItsFileOnDisk() throws {
        let running = try XCTUnwrap(BuildIdentity.running())
        let executable = try XCTUnwrap(Bundle.main.executableURL)
        XCTAssertEqual(running, BuildIdentity.onDisk(executable), executable.path)
    }

    func testDifferentProgramsHaveDifferentHashes() throws {
        XCTAssertNotEqual(try hash(buildA), try hash(buildB))
        XCTAssertEqual(try hash(buildA), try hash(buildA))
    }

    func testTheSameBuildIsSame() throws {
        let app = try makeBundle(root, binary: buildA)
        XCTAssertEqual(BuildIdentity.compare(bundle: app, own: try hash(buildA), ownVersion: "0.1.0"), .same)
        // 版本号不同也不算：只按构建比。
        XCTAssertEqual(BuildIdentity.compare(bundle: app, own: try hash(buildA), ownVersion: "9.9"), .same)
    }

    func testANewBuildWithTheSameVersion() throws {
        let app = try makeBundle(root, binary: buildB, version: "0.1.0")
        XCTAssertEqual(
            BuildIdentity.compare(bundle: app, own: try hash(buildA), ownVersion: "0.1.0"),
            InstalledBuild(change: .newBuild, version: "0.1.0"))
    }

    func testANewVersion() throws {
        let app = try makeBundle(root, binary: buildB, version: "0.2.0")
        XCTAssertEqual(
            BuildIdentity.compare(bundle: app, own: try hash(buildA), ownVersion: "0.1.0"),
            InstalledBuild(change: .newVersion, version: "0.2.0"))
    }

    /// 新包没写版本号：说不出是哪个版本，按只是构建不同报（自己有没有版本号都一样）。
    func testANewBuildWithoutAVersionIsANewBuild() throws {
        let bare = try makeBundle(root, binary: buildB, version: nil)
        for ownVersion in ["0.1.0", nil] {
            XCTAssertEqual(
                BuildIdentity.compare(bundle: bare, own: try hash(buildA), ownVersion: ownVersion),
                InstalledBuild(change: .newBuild, version: nil), "own version \(ownVersion ?? "nil")")
        }
    }

    /// 读不了的一律当作 same：不在、没有可执行文件、可执行文件没签名、名字里有斜杠、Info.plist 坏了。
    func testWhatCannotBeReadIsSame() throws {
        let own = try hash(buildA)
        func same(_ app: URL, _ what: String) {
            XCTAssertEqual(BuildIdentity.compare(bundle: app, own: own, ownVersion: "0.1.0"), .same, what)
        }
        same(root.appendingPathComponent("missing/Sotty.app"), "no bundle")
        same(try makeBundle(root.appendingPathComponent("noexe"), binary: nil), "no executable")

        let unsigned = try makeBundle(root.appendingPathComponent("unsigned"), binary: nil)
        try Data(repeating: 7, count: 64).write(to: unsigned.appendingPathComponent("Contents/MacOS/Sotty"))
        same(unsigned, "unsigned executable")

        let slash = try makeBundle(root.appendingPathComponent("slash"), binary: nil, executable: "../x")
        same(slash, "executable name with a slash")

        let broken = try makeBundle(root.appendingPathComponent("broken"), binary: buildB)
        try Data("not a plist".utf8).write(to: broken.appendingPathComponent("Contents/Info.plist"))
        same(broken, "broken Info.plist")
    }

    // MARK: - 监视

    private final class Reports {
        var seen: [InstalledBuild] = []
    }

    private func watcher(_ app: URL, own: Data, into reports: Reports) -> InstalledBuildWatcher {
        InstalledBuildWatcher(bundle: app, own: own, ownVersion: "0.1.0", settle: 0.05) { reports.seen.append($0) }
    }

    /// 照 --install 的做法换包：新包先放在旁边的临时目录里，旧包挪走，新包挪进来。
    private func install(_ binary: URL, version: String = "0.1.0", at app: URL) throws {
        let stage = root.appendingPathComponent("stage-\(UUID().uuidString)")
        let staged = try makeBundle(stage, binary: binary, version: version)
        try FileManager.default.moveItem(at: app, to: stage.appendingPathComponent("old.app"))
        try FileManager.default.moveItem(at: staged, to: app)
    }

    func testReplacingTheBundleIsReportedOnce() throws {
        let installed = root.appendingPathComponent("Applications")
        let app = try makeBundle(installed, binary: buildA)
        let reports = Reports()
        let watch = watcher(app, own: try hash(buildA), into: reports)
        XCTAssertTrue(watch.start())
        defer { watch.stop() }
        // 开头比一次，和自己一样：不报。
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.3))
        XCTAssertEqual(reports.seen, [])

        try install(buildB, at: app)
        waitUntil("a new build", reports.seen, timeout: 5) { $0.count == 1 }
        XCTAssertEqual(reports.seen, [InstalledBuild(change: .newBuild, version: "0.1.0")])

        try install(buildB, version: "0.2.0", at: app)
        waitUntil("a new version", reports.seen, timeout: 5) { $0.count == 2 }
        XCTAssertEqual(reports.seen.last, InstalledBuild(change: .newVersion, version: "0.2.0"))

        // 装回自己这个构建：报 same，按钮收起来。
        try install(buildA, at: app)
        waitUntil("back to the same build", reports.seen, timeout: 5) { $0.count == 3 }
        XCTAssertEqual(reports.seen.last, .same)

        // 目录里别的东西变了、结果没变：不重复报。
        try Data("x".utf8).write(to: installed.appendingPathComponent("Other.txt"))
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.3))
        XCTAssertEqual(reports.seen.count, 3, "\(reports.seen)")
    }

    /// 启动途中包已经换了：start 时比的那一次就报。
    func testABundleReplacedBeforeStartIsReportedAtStart() throws {
        let app = try makeBundle(root.appendingPathComponent("Applications"), binary: buildB)
        let reports = Reports()
        let watch = watcher(app, own: try hash(buildA), into: reports)
        XCTAssertTrue(watch.start())
        defer { watch.stop() }
        waitUntil("the report at start", reports.seen, timeout: 5) { !$0.isEmpty }
        XCTAssertEqual(reports.seen, [InstalledBuild(change: .newBuild, version: "0.1.0")])
    }

    /// 换包的中间（旧的挪走了、新的还没进来）不报：等稳定了才比。settle 比中间的间隔长 1 s 以上，
    /// 机器忙的时候也不会提前比。
    func testAChangeIsCheckedOnlyAfterItSettles() throws {
        let app = try makeBundle(root.appendingPathComponent("Applications"), binary: buildA)
        let reports = Reports()
        let watch = InstalledBuildWatcher(
            bundle: app, own: try hash(buildA), ownVersion: "0.1.0", settle: 1.5
        ) { reports.seen.append($0) }
        XCTAssertTrue(watch.start())
        defer { watch.stop() }
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
        let stage = root.appendingPathComponent("stage")
        let staged = try makeBundle(stage, binary: buildB)
        try FileManager.default.moveItem(at: app, to: stage.appendingPathComponent("old.app"))
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
        try FileManager.default.moveItem(at: staged, to: app)
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
        XCTAssertEqual(reports.seen, [], "checked before the change settled")
        waitUntil("the settled check", reports.seen, timeout: 5) { !$0.isEmpty }
        XCTAssertEqual(reports.seen, [InstalledBuild(change: .newBuild, version: "0.1.0")])
    }

    /// 按钮正显示着（磁盘上是新构建），又装一次：中间旧的挪走了、目录里还有别的动静，都不报 same，
    /// 按钮不会先收起再出来。每次有动静都重新等一段，安静下来才比。
    func testAnInstallInProgressDoesNotFlickerTheButton() throws {
        let installed = root.appendingPathComponent("Applications")
        let app = try makeBundle(installed, binary: buildB)
        let reports = Reports()
        let watch = InstalledBuildWatcher(
            bundle: app, own: try hash(buildA), ownVersion: "0.1.0", settle: 1.5
        ) { reports.seen.append($0) }
        XCTAssertTrue(watch.start())
        defer { watch.stop() }
        waitUntil("the report at start", reports.seen, timeout: 5) { !$0.isEmpty }

        let stage = root.appendingPathComponent("stage")
        let staged = try makeBundle(stage, binary: buildB, version: "0.2.0")
        try FileManager.default.moveItem(at: app, to: stage.appendingPathComponent("old.app"))
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.25))
        try Data("x".utf8).write(to: installed.appendingPathComponent(".partial"))
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.25))
        try FileManager.default.moveItem(at: staged, to: app)
        waitUntil("the new version", reports.seen, timeout: 5) { $0.count >= 2 }
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.3))
        XCTAssertEqual(
            reports.seen,
            [InstalledBuild(change: .newBuild, version: "0.1.0"), InstalledBuild(change: .newVersion, version: "0.2.0")])
    }

    func testStoppingEndsReports() throws {
        let app = try makeBundle(root.appendingPathComponent("Applications"), binary: buildA)
        let reports = Reports()
        let watch = watcher(app, own: try hash(buildA), into: reports)
        XCTAssertTrue(watch.start())
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
        watch.stop()
        try install(buildB, at: app)
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.3))
        XCTAssertEqual(reports.seen, [])
    }

    /// start 排的那次比较在 stop 以后才轮到：不报。
    func testStoppingRightAfterStartReportsNothing() throws {
        let app = try makeBundle(root.appendingPathComponent("Applications"), binary: buildB)
        let reports = Reports()
        let watch = watcher(app, own: try hash(buildA), into: reports)
        XCTAssertTrue(watch.start())
        watch.stop()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.3))
        XCTAssertEqual(reports.seen, [])
    }

    // MARK: - 监视哪里的包

    /// 只看 /Applications 和 home 下的 Applications，按 realpath 解析以后比：经符号链接指进去的也算，
    /// 名字只是前缀相同的（Applications2）不算。
    func testOnlyBundlesInApplicationsAreWatched() throws {
        let home = root.appendingPathComponent("home")
        let inHome = try makeBundle(home.appendingPathComponent("Applications"), binary: buildA)
        XCTAssertTrue(BuildIdentity.watchable(inHome, home: home))

        let link = root.appendingPathComponent("link")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: home.appendingPathComponent("Applications"))
        XCTAssertTrue(BuildIdentity.watchable(link.appendingPathComponent("Sotty.app"), home: home), "through a symlink")

        let lookalike = try makeBundle(home.appendingPathComponent("Applications2"), binary: buildA)
        XCTAssertFalse(BuildIdentity.watchable(lookalike, home: home), "Applications2")
        let elsewhere = try makeBundle(root.appendingPathComponent("build"), binary: buildA)
        XCTAssertFalse(BuildIdentity.watchable(elsewhere, home: home), "a build directory")
        XCTAssertFalse(
            BuildIdentity.watchable(home.appendingPathComponent("Applications/Missing.app"), home: home), "missing")
        XCTAssertFalse(BuildIdentity.watchable(inHome, home: root.appendingPathComponent("nobody")), "other home")
        XCTAssertFalse(BuildIdentity.watchable(URL(fileURLWithPath: "/Applications"), home: home), "the folder itself")
    }

    /// /Applications 里不建假包：只列目录，挑一个解析以后还在 /Applications 下的（Safari 之类是指向
    /// 系统卷的符号链接，不算）。只读路径，不打开包里的东西。
    func testABundleInTheSystemApplicationsFolderIsWatched() throws {
        let entries = try FileManager.default.contentsOfDirectory(atPath: "/Applications")
        let local = entries.first { name in
            guard name.hasSuffix(".app"), let real = realpath("/Applications/" + name, nil) else { return false }
            defer { free(real) }
            return String(cString: real) == "/Applications/" + name
        }
        let name = try XCTUnwrap(local, "no bundle that lives in /Applications itself")
        XCTAssertTrue(
            BuildIdentity.watchable(
                URL(fileURLWithPath: "/Applications/" + name), home: root.appendingPathComponent("nobody")))
    }

    func testAMissingDirectoryCannotBeWatched() {
        let watch = InstalledBuildWatcher(
            bundle: root.appendingPathComponent("nowhere/Sotty.app"), own: Data([1]), ownVersion: nil
        ) { _ in XCTFail("reported") }
        XCTAssertFalse(watch.start())
    }
}
