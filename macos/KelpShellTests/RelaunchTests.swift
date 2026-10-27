// 普通重启（Relaunch.swift）：写文件、读完删、只认自己临时目录下的私有文件、清旧文件、起新包。目录放在
// /private/tmp 下，不碰用户的临时目录；起新包换成替身，不起真的进程。Runtime 那几个用例在下面的
// extension RuntimeTests 里（要真库）。

import AppKit
import CKelp
import XCTest

@testable import KelpShell

final class RelaunchTests: XCTestCase {
    private var dir: URL!

    override func setUpWithError() throws {
        dir = try Self.scratchDirectory()
    }

    override func tearDownWithError() throws {
        if let dir { try? FileManager.default.removeItem(at: dir) }
    }

    /// /private/tmp 下的新目录，realpath 解析过（resolvingSymlinksInPath 会把 /private/tmp 写回 /tmp）。
    static func scratchDirectory() throws -> URL {
        let made = URL(fileURLWithPath: "/private/tmp").appendingPathComponent("kelp-rl-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: made, withIntermediateDirectories: false)
        let real = try XCTUnwrap(realpath(made.path, nil))
        defer { free(real) }
        let dir = URL(fileURLWithPath: String(cString: real), isDirectory: true)
        guard dir.path.hasPrefix("/private/tmp/") else {
            try? FileManager.default.removeItem(at: made)
            throw NSError(domain: "RelaunchTests", code: 1)
        }
        return dir
    }

    private let sample = RelaunchState(windows: [
        .init(state: Data(#"{"v":1,"tabs":["a"]}"#.utf8), geometry: HandoffGeometry(frame: CGRect(x: 10, y: 20, width: 800, height: 500), key: true).encoded()),
        .init(state: Data(#"{"v":1,"tabs":["b"]}"#.utf8), geometry: Data("x".utf8)),
    ])

    private func mode(_ url: URL) -> mode_t? {
        var info = stat()
        guard lstat(url.path, &info) == 0 else { return nil }
        return info.st_mode & 0o777
    }

    private func exists(_ url: URL) -> Bool {
        var info = stat()
        return lstat(url.path, &info) == 0
    }

    /// 放一个名字对的文件，内容和权限自己给。
    @discardableResult
    private func plant(_ data: Data, mode: mode_t = 0o600, name: String? = nil, in where: URL? = nil) throws -> URL {
        let url = (`where` ?? dir).appendingPathComponent(name ?? Relaunch.prefix + UUID().uuidString + ".json")
        try data.write(to: url)
        XCTAssertEqual(chmod(url.path, mode), 0)
        return url
    }

    // MARK: - 写和读

    func testAFileIsWrittenPrivatelyAndTakenOnce() throws {
        let url = try XCTUnwrap(Relaunch.write(sample, in: dir))
        XCTAssertEqual(url.deletingLastPathComponent().path, dir.path)
        XCTAssertTrue(url.lastPathComponent.hasPrefix(Relaunch.prefix))
        XCTAssertEqual(mode(url), 0o600)

        XCTAssertEqual(Relaunch.take(url.path, in: dir), sample)
        XCTAssertFalse(exists(url), "deleted once read")
        XCTAssertNil(Relaunch.take(url.path, in: dir))
    }

    /// umask 去掉了 owner 的写权限时，写出来的也还是 0600（fchmod）。
    func testTheFileIsPrivateWhateverTheUmask() throws {
        let old = umask(0o277)
        defer { umask(old) }
        let url = try XCTUnwrap(Relaunch.write(sample, in: dir))
        XCTAssertEqual(mode(url), 0o600)
        XCTAssertEqual(Relaunch.take(url.path, in: dir), sample)
    }

    /// 别的目录里的（包括经 .. 绕回来的路径）不读也不删。
    func testAFileElsewhereIsNeitherReadNorDeleted() throws {
        let other = try Self.scratchDirectory()
        defer { try? FileManager.default.removeItem(at: other) }
        let url = try XCTUnwrap(Relaunch.write(sample, in: other))
        XCTAssertNil(Relaunch.take(url.path, in: dir))
        XCTAssertTrue(exists(url))

        let mine = try XCTUnwrap(Relaunch.write(sample, in: dir))
        let around = dir.path + "/../" + dir.lastPathComponent + "/" + mine.lastPathComponent
        XCTAssertNil(Relaunch.take(around, in: dir), "a path through ..")
        XCTAssertTrue(exists(mine))

        let named = try plant(try JSONEncoder().encode(sample), name: "other.json")
        XCTAssertNil(Relaunch.take(named.path, in: dir), "a name without the prefix")
        XCTAssertTrue(exists(named))
    }

    /// 在自己目录里、名字对，但信不过或读不成的：不用，也删掉。
    func testAFileThatCannotBeTrustedIsIgnoredAndDeleted() throws {
        let good = try JSONEncoder().encode(sample)
        func rejected(_ url: URL, uid: uid_t = getuid(), _ what: String) {
            XCTAssertNil(Relaunch.take(url.path, in: dir, uid: uid), what)
            XCTAssertFalse(exists(url), "\(what): deleted")
        }
        rejected(try plant(good, mode: 0o644), "readable by others")
        rejected(try plant(good, mode: 0o400), "not 0600")
        rejected(try plant(good), uid: getuid() + 1, "another user's")
        rejected(try plant(Data("not json".utf8)), "not JSON")
        var future = sample
        future.v = RelaunchState.version + 1
        rejected(try plant(try JSONEncoder().encode(future)), "a newer format")

        let big = try plant(Data())
        XCTAssertEqual(truncate(big.path, off_t(Relaunch.maxBytes + 1)), 0)
        rejected(big, "too big")

        let target = try plant(good, name: "target.json")
        let link = dir.appendingPathComponent(Relaunch.prefix + "link.json")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: target)
        rejected(link, "a symlink")
        XCTAssertTrue(exists(target), "the link's target stays")
    }

    func testTheArgumentNamesTheFile() {
        XCTAssertEqual(Relaunch.path(in: ["/Kelp", "--kelp-relaunch", "/p"]), "/p")
        XCTAssertNil(Relaunch.path(in: ["/Kelp", "--kelp-relaunch"]))
        XCTAssertNil(Relaunch.path(in: ["/Kelp", "/p"]))
    }

    /// 超过 10 分钟的、名字对的、自己的普通文件才清。
    func testOldFilesAreSwept() throws {
        let now = Date()
        func aged(_ url: URL, _ seconds: TimeInterval) {
            let when = now.addingTimeInterval(-seconds).timeIntervalSince1970
            var times = [timeval(tv_sec: Int(when), tv_usec: 0), timeval(tv_sec: Int(when), tv_usec: 0)]
            XCTAssertEqual(utimes(url.path, &times), 0)
        }
        let old = try plant(Data("{}".utf8))
        aged(old, Relaunch.maxAge + 60)
        let fresh = try plant(Data("{}".utf8))
        aged(fresh, Relaunch.maxAge - 60)
        let unrelated = try plant(Data("{}".utf8), name: "unrelated.json")
        aged(unrelated, Relaunch.maxAge + 60)

        Relaunch.sweep(dir, now: now)
        XCTAssertFalse(exists(old))
        XCTAssertTrue(exists(fresh))
        XCTAssertTrue(exists(unrelated))
        let another = try plant(Data("{}".utf8))
        aged(another, Relaunch.maxAge + 60)
        Relaunch.sweep(dir, now: now, uid: getuid() + 1)
        XCTAssertTrue(exists(another), "another user's is left alone")
    }

    // MARK: - 起新包

    private final class Opened: @unchecked Sendable {
        var url: URL?
        var arguments: [String] = []
        var newInstance = false
        var activates = false
        var fileExisted = false
    }

    private func opener(
        _ seen: Opened, answer: (any Error)?? = .some(nil)
    ) -> HandoffLauncher.Open {
        { url, configuration, done in
            seen.url = url
            seen.arguments = configuration.arguments
            seen.newInstance = configuration.createsNewApplicationInstance
            seen.activates = configuration.activates
            if let path = Relaunch.path(in: configuration.arguments) {
                var info = stat()
                seen.fileExisted = lstat(path, &info) == 0
            }
            // 照 NSWorkspace：completion 在别的线程上回来。
            guard case .some(let error) = answer else { return }
            DispatchQueue.global().async { done(nil, error) }
        }
    }

    private let bundle = URL(fileURLWithPath: "/private/tmp/Kelp.app")

    /// 先写完文件再起：起的时候文件已经在，参数指向它；起来了就留给新进程去删。
    func testTheFileIsWrittenBeforeTheBundleOpens() throws {
        let seen = Opened()
        XCTAssertEqual(Relaunch.relaunch(sample, bundle: bundle, dir: dir, open: opener(seen)), .launched)
        XCTAssertEqual(seen.url, bundle)
        XCTAssertTrue(seen.newInstance)
        XCTAssertTrue(seen.activates)
        XCTAssertEqual(seen.arguments.first, Relaunch.argument)
        XCTAssertEqual(seen.arguments.count, 2)
        XCTAssertTrue(seen.fileExisted)
        let path = try XCTUnwrap(Relaunch.path(in: seen.arguments))
        XCTAssertEqual(Relaunch.take(path, in: dir), sample)
    }

    func testAFailedLaunchDeletesTheFile() throws {
        let seen = Opened()
        let error = NSError(domain: "test", code: 1)
        XCTAssertEqual(Relaunch.relaunch(sample, bundle: bundle, dir: dir, open: opener(seen, answer: error)), .failed)
        let path = try XCTUnwrap(Relaunch.path(in: seen.arguments))
        XCTAssertFalse(exists(URL(fileURLWithPath: path)))
    }

    /// 等不到：新进程可能还会起来读它，留着（下次启动清）。
    func testALaunchThatDoesNotAnswerKeepsTheFile() throws {
        let seen = Opened()
        let start = Date()
        XCTAssertEqual(
            Relaunch.relaunch(sample, bundle: bundle, dir: dir, open: opener(seen, answer: .none), timeout: 0.2),
            .timedOut)
        XCTAssertLessThan(Date().timeIntervalSince(start), 2)
        let path = try XCTUnwrap(Relaunch.path(in: seen.arguments))
        XCTAssertTrue(exists(URL(fileURLWithPath: path)))
    }

    /// 没有窗口要恢复（restore 是 never 之类）：不写文件，照常起，不带参数。
    func testNothingToRestoreStartsWithoutAFile() throws {
        let seen = Opened()
        XCTAssertEqual(
            Relaunch.relaunch(RelaunchState(windows: []), bundle: bundle, dir: dir, open: opener(seen)), .launched)
        XCTAssertEqual(seen.arguments, [])
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: dir.path), [])
    }
}

extension RuntimeTests {
    /// QUIT_RELAUNCH：和 QUIT 一样在下一轮退出，只退一次，记下要重启。
    func testQuitRelaunchQuitsOnTheNextTurn() throws {
        let (runtime, _) = try open()
        defer { runtime.shutdown() }
        var quits = 0
        runtime.terminate = { quits += 1 }
        XCTAssertFalse(runtime.relaunchRequested)
        var effect = kelp_effect_s()
        effect.tag = UInt32(KELP_EFFECT_QUIT_RELAUNCH.rawValue)
        XCTAssertTrue(runtime.handle(appEffect: effect))
        XCTAssertTrue(runtime.relaunchRequested)
        XCTAssertEqual(quits, 0, "not inside the effect dispatch")
        waitUntil("the quit", quits) { $0 > 0 }
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))
        XCTAssertEqual(quits, 1)
    }

    /// 旧进程这边：每个窗口的字节和几何；Rust 没给字节的窗口跳过。
    func testTheRelaunchStateSkipsWindowsWithoutData() throws {
        let (runtime, first) = try open()
        defer { runtime.shutdown() }
        let second = try XCTUnwrap(runtime.openWindow(contentSize: NSSize(width: 300, height: 200)))
        second.window.setFrame(CGRect(x: 40, y: 50, width: 600, height: 400), display: false)
        let saved = TerminalWindowController.restorableState
        defer { TerminalWindowController.restorableState = saved }
        let secondHandle = try XCTUnwrap(second.handle)
        TerminalWindowController.restorableState = { $0 == secondHandle ? Data("second".utf8) : nil }

        let state = runtime.relaunchState()
        XCTAssertEqual(state.windows.map(\.state), [Data("second".utf8)])
        let geometry = try XCTUnwrap(HandoffGeometry.decode(try XCTUnwrap(state.windows.first).geometry))
        XCTAssertEqual(geometry.frame, CGRect(x: 40, y: 50, width: 600, height: 400))
        _ = first
    }

    /// 新进程这边：照文件建窗口，字节交给 Rust；Rust 不收的窗口关掉；全屏、zoom 的摆在之前的 frame；
    /// 摆不到屏幕上的挪回来；几何认不了的居中。都还不显示。
    func testReopeningBuildsTheWindowsTheLibraryAccepts() throws {
        let (runtime, _) = try open()
        defer { runtime.shutdown() }
        var handed: [Data] = []
        runtime.restoreBytes = { _, bytes in
            handed.append(bytes)
            return bytes != Data("rejected".utf8)
        }
        let screen = HandoffGeometry.Screen(
            frame: CGRect(x: 0, y: 0, width: 1600, height: 1000), visibleFrame: CGRect(x: 0, y: 0, width: 1600, height: 975))
        let plain = HandoffGeometry(frame: CGRect(x: 100, y: 100, width: 700, height: 450), key: true)
        let full = HandoffGeometry(
            frame: CGRect(x: 0, y: 0, width: 1600, height: 1000), restoreFrame: CGRect(x: 200, y: 150, width: 640, height: 400),
            fullScreen: true)
        let offscreen = HandoffGeometry(frame: CGRect(x: 5000, y: 5000, width: 700, height: 450))
        let state = RelaunchState(windows: [
            .init(state: Data("a".utf8), geometry: plain.encoded()),
            .init(state: Data("rejected".utf8), geometry: plain.encoded()),
            .init(state: Data("b".utf8), geometry: full.encoded()),
            .init(state: Data("c".utf8), geometry: offscreen.encoded()),
            .init(state: Data("d".utf8), geometry: Data("garbage".utf8)),
        ])
        let before = runtime.windows.count

        let reopened = runtime.reopen(state, screens: [screen])
        XCTAssertEqual(handed.map { String(decoding: $0, as: UTF8.self) }, ["a", "rejected", "b", "c", "d"])
        XCTAssertEqual(reopened.count, 4)
        XCTAssertEqual(runtime.windows.count, before + 4, "the rejected window is closed")
        XCTAssertEqual(reopened.map { $0.geometry }, [plain, full, offscreen, nil])
        let frames = reopened.map { $0.controller.window.frame }
        XCTAssertEqual(frames[0], plain.frame)
        XCTAssertEqual(frames[1], full.restoreFrame, "full screen goes back to its earlier frame")
        XCTAssertTrue(screen.visibleFrame.contains(frames[2]), "\(frames[2]) moved onto the screen")
        XCTAssertTrue(reopened.allSatisfy { !$0.controller.window.isVisible })
    }

    /// 一个都没建成：返回空，AppDelegate 照常开默认窗口。
    func testReopeningNothingTheLibraryAcceptsReturnsNoWindows() throws {
        let (runtime, _) = try open()
        defer { runtime.shutdown() }
        runtime.restoreBytes = { _, _ in false }
        let before = runtime.windows.count
        let state = RelaunchState(windows: [.init(state: Data("a".utf8), geometry: Data())])
        XCTAssertTrue(runtime.reopen(state).isEmpty)
        XCTAssertEqual(runtime.windows.count, before)
    }
}
