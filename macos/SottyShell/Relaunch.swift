// 普通重启（角落的按钮、菜单的 Restart Sotty，sotty.h 的 QUIT_RELAUNCH）：旧进程退出前把每个窗口的恢复数据
// （sotty_window_restorable_state）和几何写进这个用户的临时目录里的一个文件，起新包时把路径放在参数里；
// 新进程读完马上删，自己建回窗口。不走 AppKit 的窗口恢复：系统设置里"退出应用时关闭窗口"勾着时（默认）
// 正常退出以后 AppKit 不恢复；新进程起的时候旧进程还没退完，AppKit 的恢复数据也可能还没写完。
// 平时正常退出不经过这里。文件里有工作目录和 tab 标题：权限 0600，路径和内容都不写日志。

import AppKit

/// 文件的内容：窗口从前到后，每个是 Rust 那段字节（S2 的 JSON，带它自己的版本号）和 HandoffGeometry
/// 编好的几何。
struct RelaunchState: Codable, Equatable {
    static let version = 1

    struct Window: Codable, Equatable {
        var state: Data
        var geometry: Data
    }

    var v = RelaunchState.version
    var windows: [Window]

    init(windows: [Window]) {
        self.windows = windows
    }
}

enum Relaunch {
    /// 参数：--sotty-relaunch <路径>。
    static let argument = "--sotty-relaunch"
    static let prefix = "sotty-relaunch-"
    /// 一般几 KB。超过就不写、不读。
    static let maxBytes = 4 << 20
    /// 新包没起来留下的文件，启动时清掉超过这么久的。
    static let maxAge: TimeInterval = 600
    /// 起新包最多等这么久（sotty.h 的 QUIT_RELAUNCH）。
    static let launchTimeout: TimeInterval = 5
    /// 拿不到标题栏高度（窗口还没显示）时，摆窗口用的拖动区高度。
    static let fallbackDragHeight: CGFloat = 28

    /// 这个用户的临时目录（/var/folders/…/T），realpath 解析过：新旧进程比的是同一个字符串。
    static func directory() -> URL? {
        guard let real = realpath(NSTemporaryDirectory(), nil) else { return nil }
        defer { free(real) }
        return URL(fileURLWithPath: String(cString: real), isDirectory: true)
    }

    /// 写一个新文件（O_EXCL，0600），写完才返回。写不成时返回 nil，不留半个文件。
    static func write(_ state: RelaunchState, in dir: URL) -> URL? {
        guard let data = try? JSONEncoder().encode(state), data.count <= maxBytes else { return nil }
        let url = dir.appendingPathComponent(prefix + UUID().uuidString + ".json")
        let fd = Darwin.open(url.path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
        guard fd >= 0 else { return nil }
        defer { close(fd) }
        // umask 可能去掉了位，这里再设一次。
        var ok = fchmod(fd, 0o600) == 0
        data.withUnsafeBytes { raw in
            var offset = 0
            while ok, offset < raw.count {
                let n = Darwin.write(fd, raw.baseAddress! + offset, raw.count - offset)
                if n > 0 {
                    offset += n
                } else if n < 0, errno == EINTR {
                    continue
                } else {
                    ok = false
                }
            }
        }
        guard ok else {
            unlink(url.path)
            return nil
        }
        return url
    }

    /// 参数里 --sotty-relaunch 后面那个。
    static func path(in arguments: [String]) -> String? {
        guard let i = arguments.firstIndex(of: argument), i + 1 < arguments.count else { return nil }
        return arguments[i + 1]
    }

    /// 读出来并删掉。只认 dir 下、名字是 prefix 开头的：别处的不读也不删。认得的读不成（不是普通文件、
    /// 不是这个用户的、权限不是 0600、太大、格式或版本不对）也删，返回 nil，照常启动。
    static func take(_ path: String, in dir: URL, uid: uid_t = getuid()) -> RelaunchState? {
        let url = URL(fileURLWithPath: path)
        let name = url.lastPathComponent
        guard url.deletingLastPathComponent().path == dir.path, name.hasPrefix(prefix) else { return nil }
        // O_NOFOLLOW：是符号链接时打不开；unlink 删的是链接本身。
        let fd = Darwin.open(path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
        unlink(path)
        guard fd >= 0 else { return nil }
        defer { close(fd) }
        var info = stat()
        guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_uid == uid,
            info.st_mode & 0o777 == 0o600, info.st_size <= maxBytes
        else { return nil }
        var data = Data(count: Int(info.st_size))
        let read = data.withUnsafeMutableBytes { raw -> Int in
            var offset = 0
            while offset < raw.count {
                let n = Darwin.read(fd, raw.baseAddress! + offset, raw.count - offset)
                if n > 0 {
                    offset += n
                } else if n < 0, errno == EINTR {
                    continue
                } else {
                    break
                }
            }
            return offset
        }
        guard read == data.count, let state = try? JSONDecoder().decode(RelaunchState.self, from: data),
            state.v == RelaunchState.version
        else { return nil }
        return state
    }

    /// 清掉 dir 里这个用户的、超过 maxAge 的旧文件（新包没起来时留下的）。
    static func sweep(_ dir: URL, now: Date = Date(), uid: uid_t = getuid()) {
        guard let names = try? FileManager.default.contentsOfDirectory(atPath: dir.path) else { return }
        for name in names where name.hasPrefix(prefix) {
            let path = dir.appendingPathComponent(name).path
            var info = stat()
            guard lstat(path, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_uid == uid else { continue }
            let modified = Date(timeIntervalSince1970: TimeInterval(info.st_mtimespec.tv_sec))
            if now.timeIntervalSince(modified) > maxAge { unlink(path) }
        }
    }

    /// 新进程启动时（applicationWillFinishLaunching 一开始）：参数里有文件就读出来、删掉，再清旧文件。
    static func takeAtLaunch(_ arguments: [String] = CommandLine.arguments) -> RelaunchState? {
        guard let dir = directory() else { return nil }
        let state = path(in: arguments).flatMap { take($0, in: dir) }
        sweep(dir)
        return state
    }

    /// 起新实例，激活它。file 为 nil 时（没有窗口要恢复）只带参数名：新进程凭它知道旧进程正在退出，
    /// 不当自己是多起的那个（SottyMain.anotherInstanceRunning）。
    static func configuration(file: URL?) -> NSWorkspace.OpenConfiguration {
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.createsNewApplicationInstance = true
        configuration.activates = true
        configuration.arguments = [argument] + (file.map { [$0.path] } ?? [])
        return configuration
    }

    /// 起新实例。加载了 XCTest 的进程里什么也不做（也不回调）：测试不能真的起一个 Sotty。
    static let defaultOpen: HandoffLauncher.Open = { url, configuration, done in
        guard NSClassFromString("XCTestCase") == nil else { return }
        NSWorkspace.shared.openApplication(at: url, configuration: configuration, completionHandler: done)
    }

    enum Outcome: Equatable {
        case launched, failed, timedOut
    }

    /// 旧进程 applicationWillTerminate 的最后（Rust 已经释放）：写文件，起 bundle，在这个线程上最多等
    /// timeout。completion 不在主线程上回来，不会死锁。报错时删文件，告诉用户（report）；等不到时留着，
    /// 不提示：新进程可能还会起来读它，没起来的话下次启动清掉。
    @discardableResult
    static func relaunch(
        _ state: RelaunchState, bundle: URL, dir: URL?, open: HandoffLauncher.Open = defaultOpen,
        timeout: TimeInterval = launchTimeout, report: (Outcome) -> Void = reportFailure
    ) -> Outcome {
        let file = state.windows.isEmpty ? nil : dir.flatMap { write(state, in: $0) }
        let result = Result()
        open(bundle, configuration(file: file)) { _, error in
            result.set(error == nil)
        }
        let outcome: Outcome
        switch result.wait(timeout) {
        case true?: outcome = .launched
        case false?: outcome = .failed
        case nil: outcome = .timedOut
        }
        if outcome == .failed, let file { unlink(file.path) }
        if outcome != .launched { NSLog("Sotty: couldn't start the new Sotty after quitting") }
        report(outcome)
        return outcome
    }

    /// 起不来时（包不在、打不开）说一句：这时用户已经确认过结束会话，Rust 也释放了，退出照常，只是不会
    /// 自己再打开。等不到的不说：新进程可能只是起得慢。加载了 XCTest 的进程里什么也不做（runModal 会
    /// 接管输入）。
    static func reportFailure(_ outcome: Outcome) {
        guard outcome == .failed, NSClassFromString("XCTestCase") == nil else { return }
        let alert = NSAlert()
        alert.messageText = "Sotty couldn't open again."
        alert.informativeText = "Open Sotty from the folder you installed it in."
        alert.addButton(withTitle: "OK")
        alert.runModal()
    }

    /// completion 在别的线程上设一次，这边等。
    private final class Result: @unchecked Sendable {
        private let lock = NSLock()
        private let done = DispatchSemaphore(value: 0)
        private var value: Bool?

        func set(_ ok: Bool) {
            lock.lock()
            let first = value == nil
            if first { value = ok }
            lock.unlock()
            if first { done.signal() }
        }

        func wait(_ timeout: TimeInterval) -> Bool? {
            guard done.wait(timeout: .now() + timeout) == .success else { return nil }
            lock.lock()
            defer { lock.unlock() }
            return value
        }
    }

    /// 新进程把建回来的窗口显示出来：从后到前 orderFront，原来的 key 窗口（没有时是最前面那个）
    /// makeKey，再恢复 zoom、全屏、最小化。窗口已经摆在全屏、zoom 之前的 frame 上，退出全屏、取消 zoom
    /// 时回得去。
    @MainActor
    static func show(_ windows: [(window: NSWindow, geometry: HandoffGeometry?)]) {
        for item in windows.reversed() { item.window.orderFront(nil) }
        let key = windows.first { $0.geometry?.key == true } ?? windows.first
        key?.window.makeKey()
        for (window, geometry) in windows {
            guard let geometry else { continue }
            if geometry.fullScreen {
                window.toggleFullScreen(nil)
            } else if geometry.zoomed {
                window.zoom(nil)
            }
            if geometry.miniaturized { window.miniaturize(nil) }
        }
    }
}

extension Runtime {
    /// 旧进程这边（applicationWillTerminate，shutdown 之前）：每个终端窗口的恢复数据和几何，从前到后。
    /// Rust 没给数据的窗口（restore 是 never、tab 都关了、还没开过 tab）跳过。
    func relaunchState(ordered front: [NSWindow]? = nil) -> RelaunchState {
        let front = front ?? NSApp.orderedWindows
        let ordered = front.compactMap { window in windows.first { $0.window === window } }
        let rest = windows.filter { controller in !ordered.contains { $0 === controller } }
        let items = (ordered + rest).compactMap { controller -> RelaunchState.Window? in
            guard let handle = controller.handle,
                let state = TerminalWindowController.restorableState(handle)
            else { return nil }
            return RelaunchState.Window(state: state, geometry: controller.handoffGeometry.encoded())
        }
        return RelaunchState(windows: items)
    }

    /// 新进程这边（applicationDidFinishLaunching）：照文件建回窗口，还不显示。Rust 不收那段字节
    /// （版本不认、restore 改成了 never）的窗口关掉，不留一排只有 home tab 的窗口；全都不收时（新包改了
    /// 恢复数据的版本）留下第一个，它在原来的位置开一个 home 的 tab（sotty_window_restore 返回 false 时
    /// Rust 照常开）。一个都没建成时返回空，照常开默认窗口。几何认不了时窗口居中。要关的窗口在
    /// set_titlebar 之前 free，Rust 不给它开 tab。
    func reopen(
        _ state: RelaunchState, screens: [HandoffGeometry.Screen] = NSScreen.screens.map(HandoffGeometry.Screen.init)
    ) -> [(controller: TerminalWindowController, geometry: HandoffGeometry?)] {
        if !systemStatePushed { pushSystemState() }
        var reopened: [(controller: TerminalWindowController, geometry: HandoffGeometry?)] = []
        var rejected: [(controller: TerminalWindowController, geometry: HandoffGeometry?)] = []
        for item in state.windows {
            guard let controller = openWindow(contentSize: Self.defaultContentSize) else { continue }
            let accepted = controller.handle.map { restoreBytes($0, item.state) } ?? false
            let geometry = HandoffGeometry.decode(item.geometry)
            if let geometry {
                let frame = geometry.fullScreen || geometry.zoomed ? geometry.restoreFrame ?? geometry.frame : geometry.frame
                let height = controller.titlebarMetrics().height
                let placed = HandoffGeometry.placedFrame(
                    frame, dragHeight: height > 0 ? height : Relaunch.fallbackDragHeight, screens: screens)
                controller.window.setFrame(placed, display: false)
            } else {
                controller.window.center()
            }
            if accepted {
                reopened.append((controller, geometry))
            } else {
                rejected.append((controller, geometry))
            }
        }
        if reopened.isEmpty, let first = rejected.first {
            reopened.append(first)
            rejected.removeFirst()
        }
        for item in rejected { closeWindow(item.controller) }
        return reopened
    }
}
