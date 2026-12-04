// 普通重启（Relaunch.swift）：写文件、读完删、只认自己临时目录下的私有文件、清旧文件、起新包。目录放在
// /private/tmp 下，不碰用户的临时目录；起新包换成替身，不起真的进程。Runtime 那几个用例在下面的
// extension RuntimeTests 里（要真库）。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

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
        let made = URL(fileURLWithPath: "/private/tmp").appendingPathComponent("sotty-rl-\(UUID().uuidString)")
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

    /// 名字对的 FIFO：不能卡在 open 上（O_NONBLOCK），不用，删掉。在别的线程上读，卡住时这里失败，
    /// 再从写的一端打开一次把它放出来。
    func testAFifoDoesNotHangTheLaunch() throws {
        let fifo = dir.appendingPathComponent(Relaunch.prefix + "fifo.json")
        XCTAssertEqual(mkfifo(fifo.path, 0o600), 0)
        let dir = self.dir!
        let done = DispatchSemaphore(value: 0)
        let result = Taken()
        DispatchQueue.global().async {
            result.state = Relaunch.take(fifo.path, in: dir)
            done.signal()
        }
        if done.wait(timeout: .now() + 2) == .timedOut {
            XCTFail("take blocked on a FIFO")
            let writer = Darwin.open(fifo.path, O_WRONLY | O_NONBLOCK)
            if writer >= 0 { close(writer) }
            _ = done.wait(timeout: .now() + 2)
            return
        }
        XCTAssertNil(result.state)
        XCTAssertFalse(exists(fifo))
    }

    private final class Taken: @unchecked Sendable {
        var state: RelaunchState?
    }

    func testTheArgumentNamesTheFile() {
        XCTAssertEqual(Relaunch.path(in: ["/Sotty", "--sotty-relaunch", "/p"]), "/p")
        XCTAssertNil(Relaunch.path(in: ["/Sotty", "--sotty-relaunch"]))
        XCTAssertNil(Relaunch.path(in: ["/Sotty", "/p"]))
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

    private let bundle = URL(fileURLWithPath: "/private/tmp/Sotty.app")

    /// 先写完文件再起：起的时候文件已经在，参数指向它；起来了就留给新进程去删。
    func testTheFileIsWrittenBeforeTheBundleOpens() throws {
        let seen = Opened()
        var reported: [Relaunch.Outcome] = []
        XCTAssertEqual(
            Relaunch.relaunch(sample, bundle: bundle, dir: dir, open: opener(seen), report: { reported.append($0) }),
            .launched)
        XCTAssertEqual(reported, [.launched])
        XCTAssertEqual(seen.url, bundle)
        XCTAssertTrue(seen.newInstance)
        XCTAssertTrue(seen.activates)
        XCTAssertEqual(seen.arguments.first, Relaunch.argument)
        XCTAssertEqual(seen.arguments.count, 2)
        XCTAssertTrue(seen.fileExisted)
        let path = try XCTUnwrap(Relaunch.path(in: seen.arguments))
        XCTAssertEqual(Relaunch.take(path, in: dir), sample)
    }

    /// 起不来（包不在、打不开）：删文件，报出去（默认实现弹一句提示，测试里不弹）。
    func testAFailedLaunchDeletesTheFileAndIsReported() throws {
        let seen = Opened()
        let error = NSError(domain: "test", code: 1)
        var reported: [Relaunch.Outcome] = []
        XCTAssertEqual(
            Relaunch.relaunch(
                sample, bundle: bundle, dir: dir, open: opener(seen, answer: error), report: { reported.append($0) }),
            .failed)
        XCTAssertEqual(reported, [.failed])
        let path = try XCTUnwrap(Relaunch.path(in: seen.arguments))
        XCTAssertFalse(exists(URL(fileURLWithPath: path)))
    }

    /// 等不到：新进程可能还会起来读它，留着（下次启动清）。
    func testALaunchThatDoesNotAnswerKeepsTheFile() throws {
        let seen = Opened()
        let start = Date()
        var reported: [Relaunch.Outcome] = []
        XCTAssertEqual(
            Relaunch.relaunch(
                sample, bundle: bundle, dir: dir, open: opener(seen, answer: .none), timeout: 0.2,
                report: { reported.append($0) }),
            .timedOut)
        XCTAssertEqual(reported, [.timedOut])
        XCTAssertLessThan(Date().timeIntervalSince(start), 2)
        let path = try XCTUnwrap(Relaunch.path(in: seen.arguments))
        XCTAssertTrue(exists(URL(fileURLWithPath: path)))
    }

    /// 没有窗口要恢复（restore 是 never 之类）：不写文件，照常起，只带参数名（新进程不当自己是多起的）。
    func testNothingToRestoreStartsWithoutAFile() throws {
        let seen = Opened()
        XCTAssertEqual(
            Relaunch.relaunch(RelaunchState(windows: []), bundle: bundle, dir: dir, open: opener(seen)), .launched)
        XCTAssertEqual(seen.arguments, [Relaunch.argument])
        XCTAssertNil(Relaunch.path(in: seen.arguments))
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
        var effect = sotty_effect_s()
        effect.tag = UInt32(SOTTY_EFFECT_QUIT_RELAUNCH.rawValue)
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

    /// 从前到后：先是 AppKit 给的顺序里的，再是不在里面的（按建的先后）。
    func testTheRelaunchStateKeepsTheFrontToBackOrder() throws {
        let (runtime, first) = try open()
        defer { runtime.shutdown() }
        let second = try XCTUnwrap(runtime.openWindow(contentSize: NSSize(width: 300, height: 200)))
        let third = try XCTUnwrap(runtime.openWindow(contentSize: NSSize(width: 300, height: 200)))
        let saved = TerminalWindowController.restorableState
        defer { TerminalWindowController.restorableState = saved }
        let names = [(first.handle, "first"), (second.handle, "second"), (third.handle, "third")]
        TerminalWindowController.restorableState = { handle in
            names.first { $0.0 == handle }.map { Data($0.1.utf8) }
        }
        let state = runtime.relaunchState(ordered: [third.window, first.window])
        XCTAssertEqual(state.windows.map { String(decoding: $0.state, as: UTF8.self) }, ["third", "first", "second"])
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
        let zoomed = HandoffGeometry(
            frame: CGRect(x: 0, y: 0, width: 1600, height: 975), restoreFrame: CGRect(x: 300, y: 250, width: 660, height: 420),
            zoomed: true)
        let offscreen = HandoffGeometry(frame: CGRect(x: 5000, y: 5000, width: 700, height: 450))
        let state = RelaunchState(windows: [
            .init(state: Data("a".utf8), geometry: plain.encoded()),
            .init(state: Data("rejected".utf8), geometry: plain.encoded()),
            .init(state: Data("b".utf8), geometry: full.encoded()),
            .init(state: Data("z".utf8), geometry: zoomed.encoded()),
            .init(state: Data("c".utf8), geometry: offscreen.encoded()),
            .init(state: Data("d".utf8), geometry: Data("garbage".utf8)),
        ])
        let before = runtime.windows.count

        let reopened = runtime.reopen(state, screens: [screen])
        XCTAssertEqual(handed.map { String(decoding: $0, as: UTF8.self) }, ["a", "rejected", "b", "z", "c", "d"])
        XCTAssertEqual(reopened.count, 5)
        XCTAssertEqual(runtime.windows.count, before + 5, "the rejected window is closed")
        XCTAssertEqual(reopened.map { $0.geometry }, [plain, full, zoomed, offscreen, nil])
        let frames = reopened.map { $0.controller.window.frame }
        XCTAssertEqual(frames[0], plain.frame)
        XCTAssertEqual(frames[1], full.restoreFrame, "full screen goes back to its earlier frame")
        XCTAssertEqual(frames[2], zoomed.restoreFrame, "a zoomed window goes back to its earlier frame")
        XCTAssertTrue(screen.visibleFrame.contains(frames[3]), "\(frames[3]) moved onto the screen")
        XCTAssertTrue(reopened.allSatisfy { !$0.controller.window.isVisible })
    }

    /// Rust 全都不收（新包改了恢复数据的版本）：留下第一个，摆在它原来的位置，别的关掉。
    func testWhenTheLibraryAcceptsNoneTheFirstWindowStays() throws {
        let (runtime, _) = try open()
        defer { runtime.shutdown() }
        runtime.restoreBytes = { _, _ in false }
        let before = runtime.windows.count
        let screen = HandoffGeometry.Screen(
            frame: CGRect(x: 0, y: 0, width: 1600, height: 1000), visibleFrame: CGRect(x: 0, y: 0, width: 1600, height: 975))
        let first = HandoffGeometry(frame: CGRect(x: 120, y: 90, width: 700, height: 450), key: true)
        let second = HandoffGeometry(frame: CGRect(x: 400, y: 300, width: 500, height: 300))
        let state = RelaunchState(windows: [
            .init(state: Data("a".utf8), geometry: first.encoded()),
            .init(state: Data("b".utf8), geometry: second.encoded()),
        ])
        let reopened = runtime.reopen(state, screens: [screen])
        XCTAssertEqual(reopened.count, 1)
        XCTAssertEqual(reopened.first?.geometry, first)
        XCTAssertEqual(reopened.first?.controller.window.frame, first.frame)
        XCTAssertEqual(runtime.windows.count, before + 1, "the others are closed")
    }

    /// 文件里没有窗口：返回空，AppDelegate 照常开默认窗口。
    func testReopeningNoWindowsReturnsNone() throws {
        let (runtime, _) = try open()
        defer { runtime.shutdown() }
        let before = runtime.windows.count
        XCTAssertTrue(runtime.reopen(RelaunchState(windows: [])).isEmpty)
        XCTAssertEqual(runtime.windows.count, before)
    }
}
