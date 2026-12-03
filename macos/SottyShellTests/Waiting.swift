// 测试里转主 run loop 等一个条件。等不到就失败，写明在等什么、最后看到的值：以前的等待循环超时
// 不报错，等不到的条件只会让用例白等 10 秒照样通过（RuntimeTests 里 b 的分隔线光标就这样藏过）。
// 超时本来就是预期的等待（确认什么都没发生）不用它，直接转满那段时间。

import XCTest

/// 转主 run loop 直到 done(value()) 为真；每圈先调 tick（Rust 的效果在 tick 里派发），再在 mode 里
/// 转最多 step 秒（once 照 CFRunLoopRunInMode 的 returnAfterSourceHandled）。timeout 秒还不为真就
/// XCTFail，报 what 和 value() 最后的值。返回等没等到。
@discardableResult
func waitUntil<T>(
    _ what: String, _ value: @autoclosure () -> T, timeout: TimeInterval = 10,
    mode: CFRunLoopMode = .defaultMode, step: CFTimeInterval = 0.05, once: Bool = false,
    tick: () -> Void = {}, file: StaticString = #filePath, line: UInt = #line,
    _ done: (T) -> Bool
) -> Bool {
    let deadline = Date(timeIntervalSinceNow: timeout)
    while true {
        let seen = value()
        if done(seen) { return true }
        guard Date() < deadline else {
            XCTFail("waited \(timeout) s for \(what); last seen: \(seen)", file: file, line: line)
            return false
        }
        tick()
        _ = CFRunLoopRunInMode(mode, step, once)
    }
}
