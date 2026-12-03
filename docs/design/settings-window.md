# Settings 窗口

> **winit 前端已退休**（2026-10-23）：sotty-app、sotty-platform、sotty-settings-ui 已经删掉，macOS 上只有 Swift 外壳（`docs/design/macos-shell.md`）。下文提到 sotty-app、`cargo run -p sotty-app` 的地方是历史记录，手动验证改用 `scripts/macos-dev.sh` 构建的 Sotty.app。

负责人：sotty-e2（sotty-22）。状态：选型已定（Swift + SwiftUI，用户 2026-10-21 定），最小验证在 dev/sotty-swift-spike 上（§2.1）。界面原型在 scratchpad 里（不进仓库），路径见给 orchestrator 的消息。

## 1. 要做什么

用户的要求，sotty-f6 转述：Settings…（⌘,）不再直接打开配置文件，改成打开一个设置窗口。第一版只做 Import 页：

- 列出探测到的来源：Otty、Ghostty、iTerm2 的 `.itermcolors`；
- 先给预览：哪些设置会导入、哪些会跳过，以及原因；
- 用户确认后才写入。写之前先备份 `config.toml`，写的时候保留用户配置里的注释；
- 窗口里另放一个 "Open Settings File" 按钮，保留现在 ⌘, 打开配置文件的功能。

UI 文案用英文，大小写按 AGENTS.md（标题类 title-style，句子 sentence-style），不用感叹号，不用 sparkles 图标。

## 2. 技术选型

**已定：Swift + SwiftUI**（用户定）。下面先是最初比较的三种做法和当时的推荐，留作记录；为什么改成 SwiftUI、验证的结果见 §2.1。

三种做法：

- 原生 AppKit：用 objc2 写，放在 sotty-platform；
- WKWebView 加载本地 HTML；
- 用 wgpu 自己画。

| | 原生 AppKit（objc2） | WKWebView + 本地 HTML | wgpu 自绘 |
|---|---|---|---|
| 外观 | 系统控件。深浅色、强调色、"增加对比度"、系统字号都自动跟随，和 Finder、系统设置看起来是一类东西 | 可以做得像，但不是系统控件。滚动条、焦点环、按钮按下的样子、`<select>` 弹出来的菜单都和原生有差别；深色模式要靠 `prefers-color-scheme` 自己配色 | 全部自己画。能和 tab 栏的风格一致，但不像系统设置 |
| 输入法 | `NSTextField` 自带 | WebKit 自带 | 表单控件没有输入法。终端用的那套 `NSTextInputClient` 只服务网格，输入框得另做一份 |
| 辅助功能（VoiceOver、键盘导航） | 自带。Tab 切换焦点、VoiceOver 读控件和标签 | WebKit 会把网页的 AX 树交给 VoiceOver。用语义化的 HTML 和 `<label>` 基本可用 | 没有。要自己实现 NSAccessibility 协议，工作量很大 |
| 开发量【估计】 | 中等。objc2 写 AppKit 比较啰嗦：每个控件都是 unsafe 调用，按钮的 target/action 要用 `define_class!`，列表要写 data source。Import 页（来源列表、报告列表、三个按钮）大约 2–3 天；以后每加一页，都要继续写控件代码 | 页面本身最快，HTML/CSS 半天就能出样子。但要另做一个 Rust↔JS 的桥：`WKScriptMessageHandler` 收消息，`evaluateJavaScript` 回传，中间用 JSON，再加上安全限制（只加载打包进来的文件，禁止跳转和外部请求）。大约 2 天 | 最多。布局、滚动、列表、按钮、焦点、键盘导航、输入框都要从头写。超过一周 |
| 启动开销 | 几乎为零：同一个进程里建几个 NSView | 【事实】WKWebView 在单独的 WebContent 进程里渲染，每个 web view 至少多一个进程。【待测】第一次打开要多久、多占多少内存，没量过；【推断】冷启动会有几百毫秒，内存多几十 MB | 同一个进程。要给新窗口建一个 wgpu surface，设备可以和终端窗口共用 |
| 能不能离屏测试 | 能。【事实】sotty-platform 已经有建不显示的 NSWindow、在进程内合成 NSEvent 的测试（`tests/macos_titlebar.rs`、`tests/macos_menu.rs`），可以查控件的状态、调它的 action | 桥和数据可以用 Rust 单测；页面里的 JS 逻辑没有现成的测试设施（仓库里没有 JS 工具链）；要测页面，就得在 run loop 里起一个不显示的 WKWebView，异步等加载完 | 渲染能离屏（sotty-render 已有离屏测试），交互逻辑是纯 Rust，好测。缺的输入法和辅助功能本来就测不了 |
| 新增依赖和许可 | 不新增 crate。objc2-app-kit 0.3.2 已在用（`Zlib OR Apache-2.0 OR MIT`），可能要打开更多 feature | 要加 objc2-web-kit。【推断】它和 objc2-app-kit 同属 objc2 项目，许可应该也是 `Zlib OR Apache-2.0 OR MIT`，在 deny.toml 的白名单里。这次没下载核对，加之前要跑 `cargo deny check licenses` | 不新增 |
| 以后上 Windows、Linux | 每个平台各写一套（Win32/WinUI、GTK） | HTML 可以复用。Windows 用 WebView2，Linux 用 WebKitGTK，桥接每个平台写一份 | 一份代码三个平台都能用，但输入法和辅助功能在每个平台都要自己补 |
| 参考 | 系统设置、Terminal.app、Ghostty 的设置都是原生的 | 【实测】Otty.app 的 `Contents/Resources/` 里有 `settings-ui.html`，它的可执行文件链接了 WebKit 和 SwiftUI。【推断】它的设置页是 web view 里的 HTML（只看了文件名和链接的库，没看代码） | — |

**最初的推荐：原生 AppKit（objc2）。**（已被 §2.1 取代）

1. 设置窗口用户不常开，最要紧的是像个 Mac app，而且对 VoiceOver、键盘、输入法都可用。原生在这几项上不用额外花功夫，另外两种都要补。
2. 没有新依赖，不多起进程，测试的路子和 sotty-platform 现有的一样，可以在进程内离屏测。
3. 难的部分不在 UI。来源探测、预览、备份、保留注释的合并，都放在 sotty-import 里，和平台无关（§3），UI 只负责显示结果和收集"确认"。以后上 Windows、Linux 时，UI 这层薄，重写的成本可控。
4. 代价：每加一页设置都要写 objc2 控件代码，比写 HTML 慢。如果以后设置页会很多（外观、字体、快捷键编辑器……），并且很看重三个平台共用一份界面，WKWebView 更合适，这一点请用户定。

### 2.1 改成 Swift + SwiftUI

**为什么从 objc2 换过来。** 最初推荐原生 AppKit，看重的是系统控件、辅助功能、输入法都现成，代价是每个控件都要在 Rust 里写 unsafe 的 objc2 调用（§2 第 4 条）。SwiftUI 保留了前一半：它在 macOS 上的控件就是系统的控件，深浅色、强调色、VoiceOver、键盘导航、输入法都不用额外做。后一半没有了：一页设置是几十行声明式的代码，不再要 target/action、`define_class!`、data source。`Form` 的 `.grouped` 样式和系统设置看起来是同一类东西。代价是：

- 构建要用 Xcode 或 Command Line Tools 里的 `swiftc`（AGENTS.md 已写）；
- Rust 和 Swift 之间要手写一层 C ABI；
- SwiftUI 的控件在进程内的测试里按不到（见下）。

**做法**（`crates/sotty-settings-ui`，只有 sotty-app 依赖它，`sotty` 命令不链接 Swift）：

- build.rs 用 `xcrun swiftc` 把设置窗口的 Swift 代码编成静态库放进 OUT_DIR。第 5 阶段起窗口和界面在 `macos/SottyShell/` 下（`SettingsModel.swift`、`SettingsState.swift`、`SettingsPages.swift`、`SettingsImportPage.swift`），和 Swift 外壳共用一份源码，build.rs 直接编它们；crate 里只剩 `swift/Settings.swift` 的 C 入口和测试钩子。共用的文件不能 import CSotty（外壳的 C 模块）。外壳那边经 `sotty_config_*` 接 Rust（`SettingsWindowController.swift`，`docs/design/macos-shell.md` §3.6）。这个 crate 第 6 阶段删掉。不是 macOS 时什么都不编。不用第三方 Swift 包，也不用 swift-bridge 这类生成绑定的 crate。
  - 目标的最低系统取 `MACOSX_DEPLOYMENT_TARGET`，没设或低于 14.0 时用 14.0，低于时打一条 cargo warning。【实测】设成 12.0 时，原来跟着降会让 swiftc 报 `formStyle` 要 macOS 13，整个 sotty 编不过。
  - 重编的条件：源码、`DEVELOPER_DIR`、`SDKROOT`、`MACOSX_DEPLOYMENT_TARGET`、swiftc 本身、SDK 的 `SDKSettings.json`、`/var/db/xcode_select_link`（`xcode-select -s` 换的就是它）变了。
  - swiftc 超过 10 分钟就杀掉，打印完整的命令。
  - 模块缓存放在 OUT_DIR 里，【实测】每个约 140 MB，debug 和 release 各一份。
  - 测试用的入口（`sotty_settings_test_open_settings_file`）只编进非 release 构建（`-D SOTTY_TEST_HOOKS`，Rust 一侧是 cfg `sotty_settings_test_hooks`）。所以 `cargo test --release -p sotty-settings-ui` 显示 0 个测试，这是设计如此，不代表测过；要用默认的 debug 构建跑。
- 别的窗口在前面时：菜单项的 target 是 app 自己，不拦的话 ⌘W 会关掉终端的 tab。key window 不是终端窗口（或终端窗口上的 sheet）时，⌘W 关在前面的窗口；作用在终端上的命令变灰、不执行；Settings、Reload Configuration、Quit 照常。规则在 sotty-app 的 `commands::elsewhere`，判断 key window 用 `sotty_platform::key_window_is_elsewhere`。
- 桥接：Rust→Swift 是 `sotty_settings_open(json, callback, show)`（`@_cdecl`）；Swift→Rust 是一个 C 函数指针，参数是 JSON。字符串都由调用方拥有，只在那一次调用里有效，对方自己拷一份，谁也不释放对方的内存。回调在主线程上，Rust 一侧经 EventLoopProxy 发 `UserEvent::SettingsEvent` 回到 App。
- 窗口：在 winit 的 NSApplication 里，用 `NSHostingController` 把 SwiftUI 的 `Form`（一个 Toggle、一个 "Open Settings File" 按钮）放进 NSWindow，接在 ⌘, 上。按钮保留了原来 ⌘, 打开配置文件的功能。spike 的 Toggle 后来换成了 Import 页（§4）。

**验证结果**（dev/sotty-swift-spike，9c37bebb，rebase 后是 41dbd28b）：

- 【实测】`cargo build`、`cargo test --workspace --all-features`（66 组全部通过）、两种 clippy `-D warnings`、`cargo deny check licenses` 都通过。
- 【实测】sotty-f6 的 run_checks.sh（orchestrator 放在自己 scratchpad 里的脚本，不在仓库里；在导出的副本上跑，共享 target，CARGO_INCREMENTAL=0）：fmt 通过，clippy 没有输出，874 个测试全部通过，licenses ok。`scripts/package-macos.sh` 打包成功，`codesign --verify --strict --deep` 通过；包里的 `sotty` 命令行没有任何 Swift 引用。
- 【实测】release 二进制只链接 `/usr/lib/swift` 下的 Swift 库（绝对路径）和 `/System/Library/Frameworks` 下的 SwiftUI 等系统库，minos 14.0。Swift 运行时是系统自带的，不打包，third-party-licenses.sh 不用改。
- **坑 1（rpath）**：日常的 debug 构建用 rustc 默认的最低系统 11.0 链接，SDK 的 `libswift_Concurrency.tbd` 带 `$ld$previous`，在 12.0 以下记成 `@rpath/libswift_Concurrency.dylib`，可执行文件启动时 dyld 找不到它。解决：sotty-settings-ui 和 sotty-app 的 build.rs 都加 rpath `/usr/lib/swift`（依赖 crate 的 link-arg 不会传给下游，所以 sotty-app 要自己加）。打包时最低系统是 14.0，记的是绝对路径，这条 rpath 用不上。另外不能把工具链 `usr/lib` 下给旧系统回退部署的目录加进库搜索路径（【实测】`libswift_Concurrency.dylib` 在 `usr/lib/swift-5.5/macosx`）：那里的同名 dylib 链进去以后同样变成 `@rpath`。
  - 【实测，ac9】用 `.cargo/config.toml` 的 `[env] MACOSX_DEPLOYMENT_TARGET` 代替 rpath 不行：shell 里设的值会盖掉它，用 `--manifest-path` 从别的目录构建时也读不到。所以保留两处 rpath。
- **坑 2（测试）**：SwiftUI 的按钮是自己画的，不是 NSButton。窗口不显示时，辅助功能树也是空的，所以进程内的测试按不到这个按钮。测试的做法：建窗口但不显示，排版，然后直接调用按钮背后的方法，检查 JSON 经回调回到了 Rust。按钮和方法之间那一行连线，留给手动验证。
- **构建耗时**【实测，机器负载 12–17，其他会话也在构建，数字偏噪】：
  - 干净的 debug 构建 sotty-app，交替各量两次：main 28.6 s、25.4 s，spike 26.3 s、36.3 s，差别在噪声之内。
  - 从 `--timings` 看，Swift 那一步（build script）要 13.8 s，大部分是在 OUT_DIR 里给 SwiftUI 建模块缓存。它和 Rust 的 crate 并行编，两次都在 sotty-render 编完之前就结束了，不在关键路径上。
  - 增量：只改 Swift 源码时 1.3–1.6 s（重编 Swift、重新链接 sotty-app）；改 app.rs 时 0.9–1.1 s，和 main 的 0.7–1.2 s 一样（Rust 改动不会触发 swiftc）。
- **体积**【实测】：release 的 sotty-app 从 9,199,488 字节变成 9,287,440 字节，多 87,952 字节（约 86 KB）。
- **第一次打开**【实测，release，测试进程里，建窗口不显示】：5 次中，建窗口 71–110 ms，加上排版 82–119 ms；进程内存（phys_footprint）多 11.7–12.1 MB；再打开（复用窗口）0.4–0.8 ms。【推断】测试进程里 AppKit 也是冷的，真正的 app 里 AppKit 已经起来了，应该会快一些，这个没量。第一次打开会让主线程停 100 ms 左右，只发生一次。【推断】可以接受，没有在真实 app 里量过用户的感受；如果要更快，可以在空闲时预先建好窗口。
- 【待验证，交给用户手动跑】见 dev/sotty-swift-spike 的提交说明和给 orchestrator 的消息：⌘, 打开窗口；再按一次 ⌘, 时把窗口带到前面、不新建；按 "Open Settings File" 会在编辑器里打开配置文件；深色模式下的外观；关掉窗口后再按 ⌘, 能重新打开。另加（a8dc7cb4 之后）：设置窗口在前面时，⌘W 关掉设置窗口、终端的 tab 还在；⌘T、⌘K、⌘+ 在菜单里是灰的、按了没反应；⌘, 和 ⌘Q 照常。

【待定】iTerm2 的 `.itermcolors` 没有固定的存放位置，用户下载到哪里都有可能。我的建议是 Import 页给 iTerm2 放一个 "Choose File…" 按钮（NSOpenPanel），不去扫 `~/Downloads`。iTerm2 自己的配置（`com.googlecode.iterm2.plist` 里的配色和字体）是另一种格式，这一版不做。

## 3. sotty-import 给 UI 用的 API

`cli.rs` 是给命令行写的：结果直接打印到 stdout/stderr；写文件时不碰已有的 `config.toml`，另写一份 `config.imported.toml`。UI 需要结构化的数据，还要把设置合并进已有的 `config.toml`。读文件和转换挪到了 `load`，命令行和 UI 共用这一份，两条路径读到的内容一致。UI 用的接口放在 `sotty_import::session`，在 feature `session` 后面，只有 sotty-app 打开（`sotty` 命令不链接 toml_edit）。下面是已实现的接口（`crates/sotty-import/src/session.rs`）：

```rust
/// 探测用的环境：HOME、XDG_CONFIG_HOME。测试里注入临时目录。
pub struct Env { pub home: Option<OsString>, pub xdg_config_home: Option<OsString> }

pub enum SourceKind { Otty, Ghostty, ItermColors }

/// 一个可以导入的来源。files 是探测到的文件，给用户看；空的表示没找到。
pub struct Source { pub kind: SourceKind, pub files: Vec<PathBuf>, /* 内部：读哪个文件 */ }
impl Source { pub fn found(&self) -> bool; }

/// 探测 Otty、Ghostty 的默认配置，各返回一项。只看文件在不在，不解析。
pub fn detect(env: &Env) -> Vec<Source>;
/// 用户选的 .itermcolors。
pub fn itermcolors_source(path: &Path) -> Source;
/// 给用户看的路径，家目录写成 ~。
pub fn display_path(path: &Path, env: &Env) -> String;

/// 读来源并转换，再和配置目录里现有的文件比较。只读，不写任何文件。Err 是给用户看的说明。
pub fn preview(source: &Source, env: &Env, config_dir: &Path) -> Result<Preview, String>;

pub struct Preview {
    pub report: Report,                 // 现有的：mapped / approximate / skipped + 原因
    pub read_from: Vec<String>,         // 读过的文件（Ghostty 含 config-file 引用的）
    pub themes: Vec<ThemePlan>,         // { path, reused, renamed }
    pub config: ConfigPlan,
    // 内部：导入结果、预览时 config.toml 的内容（apply 时用来检查有没有被改过）
}
impl Preview { pub fn has_changes(&self) -> bool; }   // false 时 Import 按钮灰着

pub enum ConfigPlan {
    Nothing,                                          // 只导入主题
    Create { path: PathBuf },                         // 没有 config.toml：新建
    Merge { path: PathBuf, changes: Vec<KeyChange> }, // changes 为空：值都已经一样
    Blocked { path: PathBuf, reason: String },        // 语法错误、不是普通文件、读不了：不写
}

/// 一个键的改动：key 是点分的全名（"font.family"），值是 TOML 写法；old 为 None 表示新加的键。
pub struct KeyChange { pub key: String, pub old: Option<String>, pub new: String }

/// 按预览写入：检查 config.toml 没变 → 临时文件和备份 → 主题文件 → 再检查一次 → rename。
pub fn apply(preview: &Preview, config_dir: &Path, now: SystemTime) -> Result<Applied, ApplyError>;
pub struct Applied { pub themes: Vec<Placed>, pub config: Option<PathBuf>, pub backup: Option<PathBuf> }
/// wrote：失败前已经新写的主题文件，UI 要告诉用户。config.toml 在任何错误下都没有被改。
pub enum ApplyError {
    ChangedSincePreview { wrote: Vec<PathBuf> },
    Blocked(String),
    Failed { reason: String, wrote: Vec<PathBuf> },
}
```

写入规则：

- **顺序**：先做所有不写文件的检查；再写好临时文件和备份（这时还没有替换任何东西，失败就删掉它们）；然后才写主题；最后 rename。所以 Create 冲突、备份名用尽、临时文件写不了时，主题都还没写。
- **主题文件**：和现在一样，用 `create_new` 新建；重名但内容不同时换名（`-2`、`-3`……），内容相同时直接复用。文件头写明导入的地方（`by \`sotty import\`` 或 `in Sotty settings`）；已有的文件和两种文件头中任何一种的内容相同，都算同一个主题，直接复用。
- **预览之后配置被改过**：`apply` 开始时重新读一遍 `config.toml`。和预览时不同（用户在编辑器里改过、热重载写过、换成了指向别处的链接），就报 `ApplyError::ChangedSincePreview`。比较的是两样：跟随链接后的真实路径，和文件内容。UI 提示用户重新预览。
  - rename 之前再读一次、再比一次，变了就删掉临时文件和备份，报 `ChangedSincePreview`，并带上已经写好的主题。
  - 剩下的窗口：这次比较和 rename 之间只隔几次系统调用，ac9 复查时实测为 0.13–0.30 ms。这期间别的程序写进去的内容会被覆盖，备份里也没有。
- **备份**：合并前把原文件拷成配置目录里的 `config.backup-<YYYYMMDD-HHMMSS>.toml`（本地时间）。用 `create_new`，同一秒里重名时加 `-2`。权限和原文件相同。备份写失败就不往下写。值都已经一样时不备份、不改写。没有改写成功（后面任何一步失败）时，备份也删掉。
- **保留注释**：用 `toml_edit` 改文档，只动要改的键，其他内容原样保留：注释、空行、键的顺序、用户自己加的键。改已有的键时，保留它行尾的注释。新加的键追加到对应节的末尾，节不存在就在文件末尾新建。值相同但写法不同（单引号、空格）不算改动。
  - 节和值互换（用户写的是 `[theme]` 节，片段是 `theme = "…"`，或者反过来）时，整个换掉，键的空白用默认的（不然会印成 `theme= "…"`）。
    - 节换成值：只有紧挨着表头、中间没有空行的那段注释是这一节的说明，跟着键走；再往前的（上一节末尾的注释、文件开头的注释）留在原处，也就是旧节后面第一个表头的前面，没有的话放到文件末尾。根级已经有别的值时，带过来的注释和上一个值之间空一行。
    - 根级原来没有值时，文件开头的注释（和第一个表头隔着空行的那段）留在最前面，新的根级值排在它后面，和下面"填进注释掉的位置"的规则一致。文件里只有一段注释时，新值和它之间空一行。唯一的根级值换成节时，去掉文件开头多出来的空行。
    - 值换成节：新节和别的新节一样排到文件最后，原来值前面的注释跟着它排到文件最后，**包括文件开头的注释**（这时它记在第一个根级值上）。所以设置窗口写 `theme` 时一律写成字符串或行内表（`theme = "…"`、`theme = { light = "…", dark = "…" }`），从不写 `[theme]` 节；Import 也一样。
- **填进注释掉的位置**（`commented.rs`）：Sotty 的模板（sotty-app 的 `config::template()`）把每节的表头和每一项都注释掉。toml_edit 看不到注释里的结构，只靠它的话，新的根级键会排到文件最前面，新节会把别的节的注释挤走；用户以后照模板说明解开注释时，还会重复定义。所以在 toml_edit 之前先按行处理文档里还没有的键：
  - 同一节里有 `# key = …`：换成 `key = 值`；
  - 这一节只有注释掉的表头 `# [sec]`：把表头解开（文档里已经用别的形式定义了这个表时不解开）；
  - 没有可换的行：放在这一节的末尾；根级的键放在第一个表头（真的或注释掉的）之前。
  - 紧挨着下一个表头（真的或注释掉的）、中间没有空行的那段注释，算下一节的说明（比如 `# Text settings` 紧挨着 `[text]`）。值放在它前面，后面没有空行时补一个。
  - 节末是一段和上面隔着空行的注释（比如文件开头的 `# my notes`）时，值放在空行后面，和下一节之间也留一个空行，不贴到那段注释下面。
  - 按行判断表头会被多行字符串、多行数组骗到。所以填完后重新解析，和"原文档加上这些值"逐项比较，不一致就整步不用，退回只用 toml_edit。
  - 新节放在文件最末尾：文件末尾的注释（模板最后那段关于 `[colors.*]` 的说明）挪到第一个新节的前面。
  - `changes` 按导入片段里的顺序排。
  - `toml_edit`（0.25.17，`MIT OR Apache-2.0`）已经在 Cargo.lock 里。【实测】`cargo tree -i` 显示，它是 winit 在 Android 目标上的依赖链（android-activity → num_enum → proc-macro-crate）带进来的构建期依赖，macOS 构建现在不编译它。现在 sotty-import 把它作为可选依赖（feature `session`，toml_edit 的 features 只开 `parse`、`display`）；打开后 sotty-import 还会多依赖 toml_writer 和 indexmap（以及 indexmap 依赖的 equivalent、hashbrown）。【实测】`cargo deny check licenses` 通过。
- **原子替换**：先写到同目录的临时文件，再 `rename` 覆盖。热重载不会读到写了一半的文件。
  - `config.toml` 是符号链接时（dotfiles 仓库常见），写到链接指向的文件，不把链接本身换成普通文件。临时文件放在链接指向的目录，备份放在配置目录。
  - 新文件沿用原文件的权限。
  - 临时文件名带进程号和序号（`.config.toml.sotty-import-<pid>-<n>`），上次崩溃留下的同名文件不挡路；写不了时，报错里写的是临时文件本身的路径。
  - rename 换的是目录项：`config.toml` 有别的硬链接时，硬链接会断开，那个硬链接仍指向旧内容。
  - 文件的样子（BOM、换行、末尾）：toml_edit 输出时去掉开头的 BOM、把所有换行写成 LF、给最后一行补上换行，所以输出后再和原文逐行对齐（只比行的内容），改回原来的样子：
    - 值都已经一样时不改写、不备份，文件一个字节也不动（即使只有主题是新的）；
    - 没变的行原样用原文的，包括行尾；改过的行用被它换掉的那一行的行尾；新加的行用上一行的行尾（在最前面时用下一行的，都没有时用 LF）。CRLF 和 LF 混用的文件也逐行保留；
    - 原来开头有 BOM 时保留；最后一行原来没有换行、末尾又没有追加新行时，仍然没有换行；
    - 编辑步数超过 2000 时不逐行对齐（一行改动算删一行加一行，约 1000 行改动），退回整份的规则（全是 CRLF 才用 CRLF），BOM 照样保留。改配置远到不了这么多。对齐的记录是 (D+1)² 个 isize，D 是 2000 时约 32 MB（ac9 实测 maxrss 多 36 MB）。D 是按锚点分段以后各段步数之和，可能比整体的最短编辑多：两个表头互换、中间隔 1000 行时，最短编辑只要 4 步，分段后要 2002 步，会提前退回整份的规则；toml_edit 合并不挪已有的表头，碰不到这种输入；
    - 对齐的做法：两边都只出现一次、去掉行首空白后以 `[` 开头的行当锚点（多数是表头，也可能是多行数组里的元素行，比如 `  [1, 2],`；两边各正好一次、内容相同才算，对上它不会错），取前后顺序一致的最多的一组（patience diff 的做法），锚点之间用 Myers。只用 Myers 时，最短编辑不唯一就可能对错：前一节末尾新加的 `enabled = false` 和后一节第一行原有的一样，Myers 对上了它，后一节的表头成了"删掉再插入"，混用换行时行尾变了（ac9 随机 2 万份里找到 1 次）。按表头分段以后，键只和同一个表里的行对，表里的键名不会重复；键行不当锚点，因为它们也可能两边各只有一次，会和表头抢位置；
    - 【实测】仿照 ac9 的生成方式随机 3 万份（混用换行、重复的键、注释、空行，随机改值、加键、加表）：结果的语义和 toml_edit 的输出都相同，原有表头的行尾都没变，值都一样时都原样返回。同一组输入只用 Myers 时，有 6 处表头的行尾变了。对齐不再保证编辑最短，但只在锚点两侧分别取最短；
    - 【实测】release，机器负载约 21：42,000 行、537 KB 的配置改 40 处，合并约 50 ms，对齐另加 5–8 ms。加了锚点以后（负载约 6）对齐 2.6–3.1 ms，只用 Myers 时 1.3–1.6 ms；ac9 复查时另测（负载没有记录）对齐 1.6–1.8 ms，只用 Myers 时 0.17 ms，ac9 认为多出来的主要是给每一行建 HashMap 的开销。和合并整体约 50 ms 比可以接受。
- **给 sotty-app 别处用的部分**：读配置和合并（上面"保留注释""填进注释掉的位置"两条）在 `sotty_import::edit`，原子写在 `sotty_import::write`，sotty-app 改单个键（比如右键切换 tab 位置）时直接用，规则和 Import 一样：
  - `edit::read(path) -> Result<Option<Config>, EditError>`：跟随符号链接，`Config { path, bytes }` 里的 `path` 是真实路径；文件不存在时 `None`；
  - `edit::merge(base, snippet) -> Result<String, EditError>`：返回合并后的全文，换行的规则和 Import 一样（见上一条）；值都已经一样时原样返回 `base`，调用方比较一下就知道要不要写；
  - `EditError`（`#[non_exhaustive]`）：`Syntax`（toml_edit 的完整说明，第一行是位置）、`NotUtf8`、`Snippet`（片段本身解析不了，是调用方的 bug，debug 构建里 `debug_assert` 失败）、`TooLarge`、`NotAFile`、`Io`。`Display` 是一句给用户看的话，不带 "before importing"；Import 页的说明由 session 自己拼，文案不变；
  - `write::replace(path, bytes)`：原子替换已有文件，跟随符号链接、保留权限位，限制见上一条和它的文档；`write::install_new(path, bytes)`：只在不存在时写。
- **体积**【实测，release，`MACOSX_DEPLOYMENT_TARGET=14.0`，和打包脚本一样一条命令同时构建 sotty-app 和 sotty-cli】：接上 Import 页（sotty-app 打开 feature `session`）之后，sotty-app 从 9,309,952 字节变成 10,054,976 字节，多 745,024 字节（约 8%，包括 toml_edit、session 和 Import 页的 Swift 代码）；`sotty` 命令从 1,053,280 字节变成 1,053,008 字节，基本不变。feature 统一让 sotty-cli 也编了 toml_edit，但它不调用 session，链接时去掉了。
- **命令行**：`sotty import … --write` 保持现在"不碰已有 config.toml"的规则，还是另写 `config.imported.toml`。合并只由 UI 的"确认"触发：命令行没有交互确认这一步，悄悄改用户的配置不合适。【待定】要不要给命令行加 `--merge`。

测试（`session.rs`、`commented.rs` 里，都用临时目录，不读用户真实的配置）：导入到模板的三种形状（全注释、解开 `[font]`、解开 `[text]`），结果再把剩下的注释全部解开也要能解析；模板的拷贝 `tests/fixtures/settings/sotty-template.toml` 由 sotty-app 的测试保证和 `config::template()` 一致；多行字符串里像表头的行不被采信；隔着空行的注释下面加根级键时保留空行；紧挨着下一个表头的注释算下一节的；备份失败、备份名用尽、临时文件写不了时什么也不写，报错指向临时文件；残留的同进程号临时文件不挡路；rename 前被改了不覆盖；换成内容相同的另一个链接算变了；预览后被建出来时主题也不写；备份权限、CRLF；新表和子表排在已有的表后面；探测（有、没有、Ghostty 的两个目录、目录不算）；预览不写文件；新建；合并后注释、空行、未知键、行尾注释都还在；新键追加到节末，新节在文件末尾；写法不同的相同值不算改动、不写；只有主题是新的、配置有 BOM、混用换行或末尾没有换行时，配置不改写、不备份；值改了时其余字节（BOM、混用的换行、末尾没有换行）都不变；备份逐字节相同、同一秒重名换名；预览后被改过（包括被建出来）时报错且不写；符号链接写到目标；权限保留、临时文件不残留；语法错误和目录报 Blocked；重名主题换名后配置引用新名字，再导入一次时复用；.itermcolors 只写主题。

## 4. 窗口和交互

- 窗口：可以改大小（最小 700×480）。左边是侧栏，列出各页，上面有搜索框。2026-10-28 起窗口骨架改了（统一工具栏、页名在工具栏里、后退和前进、彩色图标），见 §4.2；这一条原来写的"标题栏透明、不显示标题"是旧样子。前三页的内容、接口和测试见 `docs/research/settings-pages.md` §4.4，这一节只讲 Import 页。
- Import 页从上到下：
  1. 来源列表：每一行写来源名和它的文件路径（家目录缩写成 `~`；Ghostty 读好几个文件时写 "… and 2 more files"）。没探测到的来源灰着显示 "Not Found"，点了没反应；iTerm2 那一行带 "Choose File…" 按钮（NSOpenPanel，只能选 `.itermcolors`，挂在设置窗口上），选过的文件留在这一行，可以再选回来。打开窗口时选中第一个找到的来源。
  2. 预览，分三组，空的组不显示：
     - "Will Be Imported"：合并进已有的 `config.toml` 时，列出真正会改的键，改已有的键写成 "原值 → 新值"；新建配置或者只写主题时没有原值，列出报告里对上的项，写成 "from 源里的写法"；
     - "Approximate"：键、源里的写法、哪里不一样；
     - "Not Imported"：源里的写法和原因。
     下面的 "Read From" 列出这次读过的文件（Ghostty 包括 `config-file` 引用的），"Files to Write" 列出会写的文件：主题（new、already there、名字被占用换了名），`config.toml`（new、backed up first、already has these values）。`config.toml` 有语法错误、读不了时，用红字说明不能改。没有可导入的内容时说明原因：来源里一项都对不上（"Nothing in this source can be imported."），或者值都已经一样（"Nothing new to import: Sotty already has these settings."）。
  3. 底部："Open Settings File"（左侧，次要）、"Import"（右侧，默认按钮，回车触发）。没有改动时 "Import" 灰着。
- 点 "Import" 之后，按钮上面一行显示结果：
  - 成功："Imported. Backup saved as config.backup-….toml."，旁边 "Show in Finder" 选中备份；新建配置时只写 "Imported."，选中新文件。热重载会自动应用新配置。
  - 预览之后配置被改过："config.toml changed since the preview. Check the new preview and import again."。
  - 其他失败："Could not import: 原因"；已经写好的主题文件也列出来。
  - 不论成败，预览都按现在的文件重做一遍（成功后 Import 变灰）。换一个来源时结果行清掉。
- ⌘, 打开这个窗口；窗口已经开着时，把它带到前面。每次打开都重新探测、重新预览。

### 4.1 实现

- **分工**：页面的状态和文案在 sotty-appcore 的 `settings` 模块（`settings/import.rs` 的 `ImportPage`）：探测、预览、写入都经 sotty-import 的 `session`。它不依赖窗口，整窗的 `SettingsWindow` 把 Import 页的事件转给它，状态放在整窗 JSON 的 `import` 里；sotty-app 只负责打开窗口、把事件交给 `SettingsWindow`。SwiftUI（`macos/SottyShell/Settings*.swift`，Import 页在 `SettingsImportPage.swift`）只画 Rust 给的 JSON。
- **接口**：
  - Rust → Swift：整窗状态的 JSON，打开时交给 `sotty_settings_open`，之后每处理完一个事件调 `sotty_settings_update`；
  - Swift → Rust：`{"action":"select","index":n}`、`{"action":"choose_file","path":…}`、`{"action":"import"}`、`{"action":"open_settings_file"}`，经回调交给 `ImportPage::handle`；
  - `SettingsWindow`（包含 `ImportPage`）由回调持有，在回调里同步处理并更新界面。只有 "Open Settings File" 经 `UserEvent::SettingsEvent` 回到 App，照旧写模板、用编辑器打开。
- **主线程上的耗时**【实测，debug 构建，机器负载约 15，用 sotty-import 的 Ghostty fixture 和完整模板】：打开时探测加预览加编 JSON 1.1–2.9 ms；点 Import（写入、重新预览、编 JSON）一次 33 ms。当时每个文件写完调 `sync_all`（macOS 上是 F_FULLFSYNC），一次 apply 写 4 个文件，sync 约占 13.5 ms。现在改成 `F_BARRIERFSYNC`（只保证在 rename 之前落盘，不保证持久，理由见 `sotty-import` 的 `write::fill`）。【实测】同样条件下连跑 20 轮 apply，两次对比：F_FULLFSYNC 中位数 16.2 / 15.2 ms（12.2–22.4），barrier 2.8 / 3.1 ms（2.2–4.0）；冷的第一轮两种都在 8–37 ms 之间。所以不挪后台线程。
- **测试**：
  - `settings/import.rs` 的单元测试（临时家目录，不读真实配置）：第一个找到的来源被预览；导入后状态行指向备份，备份是原文件，重做的预览没有改动、再点不再写；新建配置；预览后配置被改过时不写、预览按新文件重做、换来源时清掉结果行；语法错误挡住导入；选 `.itermcolors`（能导入主题、能再选回来）和坏掉的 `.itermcolors`；不适用的事件忽略；没有配置目录。
  - **两边对 JSON 的理解一致**：`settings/import.rs` 的 `fixture` 测试把 5 份真实的状态写成 `sotty-appcore/tests/fixtures/import-views.json`：导入前、导入后、`config.toml` 有语法错误（`preview.notice`）、一个来源也没找到（`preview` 是 null）、没有配置目录时选了文件（`preview.error`）。临时目录和备份时间换成固定写法，和仓库里的逐字比较；改了字段时用 `SOTTY_UPDATE_FIXTURES=1` 重新生成。`macos/SottyShellTests/SettingsUITests.swift`（原来是 sotty-settings-ui 的 `tests/macos_settings.rs`，随 winit 前端删掉）读每一份，让 Swift 解码以后再编回 JSON，和原文比较。比较前去掉 null（Swift 编码时省略空的可选字段），所以一直是 null 的字段改了名也比不出来；测试因此先检查 fixture 里每个字段至少有一次值不是 null。【实测】把 Swift 的 `notice`、`error`、`readFrom`、`preview` 分别改名，都被抓到；换回只有导入前后两份的旧 fixture，检查报 `.preview.notice` 一直是 null。抓不到的一种：Swift 多了 Rust 从来不给的字段。
  - `SettingsUITests` 还检查：每个按钮背后的方法发出的事件；在回调里同步更新不死锁、不重复借用；再打开时换成新的状态和处理函数；认不出的 JSON 当成空页面。
  - 【实测】Swift 一侧变异 5 处，4 处被抓到；剩下那处（再打开时不换回调）是等价变异：两次给的都是同一个 C 函数，处理函数在 Rust 一侧换。
  - 【实测】用不显示的窗口截图（临时的测试入口，没有提交）看过浅色模式下导入前后的布局。深色模式截不出窗口背景，留给手动验证。
- **手动验证**（交给用户，`cargo run -p sotty-app`）：
  1. ⌘, 打开设置窗口：列出 Otty、Ghostty、iTerm2 三行，本机有的来源显示路径并被选中，预览和 `sotty import` 命令行的报告一致。
  2. 点没找到的来源没反应；点 "Choose File…" 弹出挂在设置窗口上的面板，只能选 `.itermcolors`；选了以后那一行显示路径并被选中。
  3. 点 Import：结果行显示备份文件名，"Show in Finder" 在 Finder 里选中备份；终端随即按新配置重绘（热重载）；Import 变灰。
  4. 预览之后用编辑器改一下 `config.toml` 再点 Import：显示 "config.toml changed since the preview…"，文件保持你改的样子。
  5. 回车触发 Import；深色模式下的外观；窗口拉大拉小时预览区滚动、底部按钮不动。
  6. "Open Settings File" 照旧用编辑器打开配置文件。
  7. 打开 VoiceOver（⌘F5）：来源每一行读成一个按钮（名字和路径），选中的读出 "selected"；iTerm2 那一行的 "Choose File…" 能单独移到并按下（VO-空格）。预览里的 "Read From" 列出读过的文件。
  8. 选中即复制（dev/sotty-copy-on-select）。进程内的测试只数到假剪贴板，下面这些写真的 NSPasteboard，要手动看：
     - Controls 页打开 "Copy on Select"，config.toml 多出 `[selection] copy_on_select = true`；
     - 在终端里拖选一段字，松开后到别的 app（比如 TextEdit）⌘V，粘出来的和 ⌘C 复制的一样；双击选词、三击选行、Shift 点击扩展选区，松开后也一样；
     - 单击（不拖）不改剪贴板：先在别处复制一段字，回来单击一下网格，再去粘贴，还是原来那段；
     - 跑 `vim`（`:set mouse=a`）时普通拖动交给 vim，不改剪贴板；按住 Shift 拖出来的选区松开后会复制；
     - 关掉开关后拖选不改剪贴板，⌘C 照常复制。
  9. 光标样式（dev/sotty-cursor-style-app）。进程内的测试只数到假内核收到的调用，画出来的样子要手动看：
     - Appearance 页 Cursor 一节的 "Cursor Style" 改成 Bar，config.toml 多出 `[cursor] style = "bar"`；开着的每个 tab、每个分屏 pane 的光标马上变成竖线，新开的 tab 也是竖线；改成 Underline 同样；
     - 在一个 pane 里跑 `printf '\e[2 q'`（程序要方块），再把设置改成 Underline：这个 pane 仍是方块，别的 pane 变下划线；在这个 pane 里跑 `printf '\e[0 q'` 后变成下划线；
     - vim 不配 `t_SI`/`t_EI` 就不发 DECSCUSR（【实测】`vim --clean` 从启动到退出一次也没发），所以要带 vimrc 跑：`vim -u NONE -c 'let &t_SI="\e[6 q"' -c 'let &t_EI="\e[0 q"'`。按 `i` 进插入模式，光标变竖线；按 Esc，回到设置的形状；`:q` 退出后仍是设置的形状；
     - 设成 Bar，跑 `nvim` 再 `:q` 退出，看光标回不回竖线。不回的话，多半是 nvim 按 terminfo 的 `Se=\E[2 q` 复位，这个 pane 就以程序为准了（sotty-shell.md §9.1），把结果告诉 orchestrator；
     - Appearance 页 Cursor Style 下面的说明是 "Programs such as editors can still change it."（控制序列只写在配置模板的注释里）。
  10. Window 一节（dev/sotty-appearance-window、dev/sotty-appearance-followups）：
     - 默认（不透明）时 "Blur Background" 是灰的；把 "Background Opacity" 拖到 0.8，松手后 config.toml 写进 `background_opacity = 0.8`，终端背景变半透明，"Blur Background" 变成可点；打开它，桌面在背景后面变模糊；拖回 1，它又灰掉；在编辑器里把 config.toml 改成 `background_opacity = 0.999` 保存，切回设置窗口后它也是灰的（画出来就是不透明），改成 0.998 再切回来就可点。

### 4.2 窗口骨架（2026-10-28，dev/settings-native）

用户 2026-10-28 定的方向：页名和导航放进窗口工具栏，内容区只放设置项；侧栏用彩色图标区分各页。

- **工具栏和标题**：窗口是统一工具栏（`toolbarStyle = .unified`，`fullSizeContentView`，侧栏通到顶上，红绿灯在侧栏里）。当前页的名字用 `navigationTitle` 放进工具栏，同时是窗口标题；内容里不再画大标题（General、Appearance、Controls、Shortcuts、Import 都去掉了）。工具栏上没有收起侧栏的按钮（`.toolbar(removing: .sidebarToggle)`）。`NSHostingController.sceneBridgingOptions = [.title, .toolbars]`，标题和工具栏才交给窗口。
- **后退、前进**：工具栏左边两个按钮（chevron.left / chevron.right），名字（无障碍、tooltip）来自 Rust 整窗 `labels` 的 back、forward（旧状态里没有时为 nil）。历史在 `SettingsModel`：换到别的页（点侧栏、点搜索结果）算一次访问，上一页进后退的历史、前进的历史清掉；同一页、nil 不算；后退、前进自己换页不记。没有可去的方向时按钮灰掉。没有给它们配键盘快捷键：⌘[ ⌘] 会不会和现有绑定冲突没查，要配的话另定。
- **页名和工具栏只能在根视图设**：每页在自己的 NSHostingView 里（页缓存 `SettingsPageContainer`），页里的 `.navigationTitle`、`.toolbar` 到不了窗口。所以 Shortcuts 页的筛选放在表单里，不放工具栏。
- **侧栏图标**：彩色圆角方块（20×20，圆角 5）里的白色 SF Symbol，每页一个系统色：General gearshape.fill / 灰，Appearance circle.lefthalf.filled / 蓝，Controls computermouse.fill / 青，Shortcuts command / 靛蓝，Import square.and.arrow.down.fill / 绿。系统色在深浅色下自己换。
- 侧栏的列表点空白处不会取消选中（选中的页一直有一个）。
- **侧栏宽度**（2026-10-28 修）：`.toolbar(removing: .sidebarToggle)` 要写在 `.navigationSplitViewColumnWidth(min: 170, ideal: 190, max: 260)` 前面。【实测】写在后面时列宽到不了分栏：隐藏窗口里侧栏的 NSSplitViewItem 是 min 140、宽约 144pt，和完全不写列宽一样，侧栏底部的 "Open Settings File…" 被截断；换过顺序后是 min 170 / max 260、宽 190。另外按内容建出来的窗口是最小尺寸 700×512，`makeSettingsWindow` 现在先设成建议的 780×580 再居中；以后打开由 autosave 记住的位置和大小为准。`SettingsUITests.testSidebarStartsAtItsIdealWidth` 检查这两点。真窗口里拖动分隔线、以及 autosave 恢复旧大小以后的侧栏宽度没验证，在手动验收清单里。
- **侧栏搜索框的占位符**用整窗 `labels.search`（"Search"），经 `.searchable(text:placement:prompt:)` 传进去；不传时系统按系统语言写（中文系统上是"搜索"）。
- 保留：侧栏搜索、底部 "Open Settings File…"、已访问页的缓存、问题/提示的红字（FormPage 只在有问题或提示时多出一节）。
- 测试：`SettingsUITests.testBackAndForwardFollowTheVisitHistory`（历史、旧状态里没有 back/forward 也解得开）；`SettingsShortcutsTests.testWindowStatesLayOutInAHiddenWindow` 在不显示的真设置窗口里检查窗口标题跟着页变（"General"、"Appearance"）、窗口有工具栏，可选导出整窗截图（侧栏的行和搜索框在离屏截图里画不出来，见 shortcuts-editor.md）。真窗口里的样子在 shortcuts-editor.md 的手动验收清单里。
