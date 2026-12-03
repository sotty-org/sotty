# macos/：Swift 外壳

根目录 AGENTS.md 的规则都适用。下面是只在这里用得上、以前出过事的规则。

## 测试不碰真实的系统 UI

- 拖动会话、菜单的 popUp 和 popUpContextMenu、NSAlert 的 runModal、sheet、NSWorkspace 的 open，都会接管用户的输入，或者弹出别的 app。窗口不显示也一样。
  - 2026-10-23 有一个 xctest 卡在真实的拖动会话里 3 小时，等的是一次真的鼠标松开。
- 凡是测试缝的默认实现会调用这些 API 的，都要在窗口不显示时什么也不做（测试里的窗口都不显示）。已有的例子：
  - PaneDrag.swift 的 beginDraggingSession；
  - TerminalWindowController 的 `titlebarPress`（`performDrag`、`zoom`、`miniaturize` 之前先看 `isOnScreen`）；
  - TerminalWindowController 的 `popUp`（右键菜单）。
- 测试里新建的 Runtime 都要调 `silenceForTests()`（TestSafety.swift）。
- 不要对这些保护做变异测试：去掉保护就可能开出真的会话。
- 在用户手势的路径上加新分支之前，先 grep 一遍现有测试会走到这条路径的哪些地方，再确认那里用的测试缝是不是已经换掉了。

## 事件

- 不准往系统里注入事件：System Events、osascript、CGEvent、自动点菜单都不行。
- 测试只能把合成的 NSEvent 交给自己的 view 或者 window.sendEvent。
- 需要真窗口的验证，写成手动步骤交给用户。

## 测试怎么跑、怎么写

- 用 `scripts/macos-test.sh` 跑，不要直接跑 xcodebuild test。它会起 `scripts/xctest-watchdog.sh`：xctest 超过 `SOTTY_XCTEST_LIMIT` 秒（默认 600）就 sample 主线程，然后停掉。
- 等待循环每一圈都要检查截止时间，超时就 XCTFail，并说清楚在等什么、最后看到的值是什么。不能超时了还当作通过。
- 故意等满一段时间、确认"什么都没发生"的写法可以用，但之后必须有断言。

## 工程文件

- `App`、`SottyShell`、`SottyShellTests` 是 Xcode 的同步文件夹，各属一个 target：文件夹里的 Swift 文件自动编进去，加、删、改名都不用改工程。
- 不该编进 target 的文件（`App/Info.plist`、`App/Sotty.entitlements`、`SottyShell/CSotty/` 下的头文件和 modulemap）登记在工程的例外列表里；往这几个文件夹放这类文件时，一起加进例外列表。
- build settings 放在 `Config/*.xcconfig`，pbxproj 很少需要改；要改时直接在 Xcode 里改或手改。

## 状态归属

- tab、pane、窗口的状态以 Rust 为准（docs/design/direction.md §3 第 1 条）。Swift 只存拖动、改名这类进行中的临时值，判断时读 Rust 推过来的快照。
