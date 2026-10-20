# Settings 窗口

负责人：kelp-e2（kelp-22）。状态：草案，选型等 orchestrator 和用户定。界面原型在 scratchpad 里（不进仓库），路径见给 orchestrator 的消息。

## 1. 要做什么

用户的要求，kelp-f6 转述：Settings…（⌘,）不再直接打开配置文件，改成打开一个设置窗口。第一版只做 Import 页：

- 列出探测到的来源：Otty、Ghostty、iTerm2 的 `.itermcolors`；
- 先给预览：哪些设置会导入、哪些会跳过，以及原因；
- 用户确认后才写入。写之前先备份 `config.toml`，写的时候保留用户配置里的注释；
- 窗口里另放一个 "Open settings file" 按钮，保留现在 ⌘, 打开配置文件的功能。

UI 文案用英文、sentence case，不用感叹号，不用 sparkles 图标。

## 2. 技术选型

三种做法：

- 原生 AppKit：用 objc2 写，放在 kelp-platform；
- WKWebView 加载本地 HTML；
- 用 wgpu 自己画。

| | 原生 AppKit（objc2） | WKWebView + 本地 HTML | wgpu 自绘 |
|---|---|---|---|
| 外观 | 系统控件。深浅色、强调色、"增加对比度"、系统字号都自动跟随，和 Finder、系统设置看起来是一类东西 | 可以做得像，但不是系统控件。滚动条、焦点环、按钮按下的样子、`<select>` 弹出来的菜单都和原生有差别；深色模式要靠 `prefers-color-scheme` 自己配色 | 全部自己画。能和 tab 栏的风格一致，但不像系统设置 |
| 输入法 | `NSTextField` 自带 | WebKit 自带 | 表单控件没有输入法。终端用的那套 `NSTextInputClient` 只服务网格，输入框得另做一份 |
| 辅助功能（VoiceOver、键盘导航） | 自带。Tab 切换焦点、VoiceOver 读控件和标签 | WebKit 会把网页的 AX 树交给 VoiceOver。用语义化的 HTML 和 `<label>` 基本可用 | 没有。要自己实现 NSAccessibility 协议，工作量很大 |
| 开发量【估计】 | 中等。objc2 写 AppKit 比较啰嗦：每个控件都是 unsafe 调用，按钮的 target/action 要用 `define_class!`，列表要写 data source。Import 页（来源列表、报告列表、三个按钮）大约 2–3 天；以后每加一页，都要继续写控件代码 | 页面本身最快，HTML/CSS 半天就能出样子。但要另做一个 Rust↔JS 的桥：`WKScriptMessageHandler` 收消息，`evaluateJavaScript` 回传，中间用 JSON，再加上安全限制（只加载打包进来的文件，禁止跳转和外部请求）。大约 2 天 | 最多。布局、滚动、列表、按钮、焦点、键盘导航、输入框都要从头写。超过一周 |
| 启动开销 | 几乎为零：同一个进程里建几个 NSView | 【事实】WKWebView 在单独的 WebContent 进程里渲染，每个 web view 至少多一个进程。【待测】第一次打开要多久、多占多少内存，没量过；【推断】冷启动会有几百毫秒，内存多几十 MB | 同一个进程。要给新窗口建一个 wgpu surface，设备可以和终端窗口共用 |
| 能不能离屏测试 | 能。【事实】kelp-platform 已经有建不显示的 NSWindow、在进程内合成 NSEvent 的测试（`tests/macos_titlebar.rs`、`tests/macos_menu.rs`），可以查控件的状态、调它的 action | 桥和数据可以用 Rust 单测；页面里的 JS 逻辑没有现成的测试设施（仓库里没有 JS 工具链）；要测页面，就得在 run loop 里起一个不显示的 WKWebView，异步等加载完 | 渲染能离屏（kelp-render 已有离屏测试），交互逻辑是纯 Rust，好测。缺的输入法和辅助功能本来就测不了 |
| 新增依赖和许可 | 不新增 crate。objc2-app-kit 0.3.2 已在用（`Zlib OR Apache-2.0 OR MIT`），可能要打开更多 feature | 要加 objc2-web-kit。【推断】它和 objc2-app-kit 同属 objc2 项目，许可应该也是 `Zlib OR Apache-2.0 OR MIT`，在 deny.toml 的白名单里。这次没下载核对，加之前要跑 `cargo deny check licenses` | 不新增 |
| 以后上 Windows、Linux | 每个平台各写一套（Win32/WinUI、GTK） | HTML 可以复用。Windows 用 WebView2，Linux 用 WebKitGTK，桥接每个平台写一份 | 一份代码三个平台都能用，但输入法和辅助功能在每个平台都要自己补 |
| 参考 | 系统设置、Terminal.app、Ghostty 的设置都是原生的 | 【实测】Otty.app 的 `Contents/Resources/` 里有 `settings-ui.html`，它的可执行文件链接了 WebKit 和 SwiftUI。【推断】它的设置页是 web view 里的 HTML（只看了文件名和链接的库，没看代码） | — |

**推荐：原生 AppKit。**

1. 设置窗口用户不常开，最要紧的是像个 Mac app，而且对 VoiceOver、键盘、输入法都可用。原生在这几项上不用额外花功夫，另外两种都要补。
2. 没有新依赖，不多起进程，测试的路子和 kelp-platform 现有的一样，可以在进程内离屏测。
3. 难的部分不在 UI。来源探测、预览、备份、保留注释的合并，都放在 kelp-import 里，和平台无关（§3），UI 只负责显示结果和收集"确认"。以后上 Windows、Linux 时，UI 这层薄，重写的成本可控。
4. 代价：每加一页设置都要写 objc2 控件代码，比写 HTML 慢。如果以后设置页会很多（外观、字体、快捷键编辑器……），并且很看重三个平台共用一份界面，WKWebView 更合适，这一点请用户定。

【待定】iTerm2 的 `.itermcolors` 没有固定的存放位置，用户下载到哪里都有可能。我的建议是 Import 页给 iTerm2 放一个 "Choose file…" 按钮（NSOpenPanel），不去扫 `~/Downloads`。iTerm2 自己的配置（`com.googlecode.iterm2.plist` 里的配色和字体）是另一种格式，这一版不做。

## 3. kelp-import 给 UI 用的 API

`cli.rs` 是给命令行写的：结果直接打印到 stdout/stderr；写文件时不碰已有的 `config.toml`，另写一份 `config.imported.toml`。UI 需要结构化的数据，还要把设置合并进已有的 `config.toml`。读文件和转换挪到了 `load`，命令行和 UI 共用这一份，两条路径读到的内容一致。UI 用的接口放在 `kelp_import::session`，在 feature `session` 后面，只有 kelp-app 打开（`kelp` 命令不链接 toml_edit）。下面是已实现的接口（`crates/kelp-import/src/session.rs`）：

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

/// 按预览写入：检查 config.toml 没变 → 主题文件 → 备份 → 合并写回。
pub fn apply(preview: &Preview, config_dir: &Path, now: SystemTime) -> Result<Applied, ApplyError>;
pub struct Applied { pub themes: Vec<Placed>, pub config: Option<PathBuf>, pub backup: Option<PathBuf> }
pub enum ApplyError { ChangedSincePreview, Blocked(String), Failed(String) }
```

写入规则：

- **主题文件**：和现在一样，用 `create_new` 新建；重名但内容不同时换名（`-2`、`-3`……），内容相同时直接复用。
- **预览之后配置被改过**：`apply` 重新读一遍 `config.toml`，和预览时读到的不同（用户在编辑器里改过、热重载写过），就报 `ApplyError::ChangedSincePreview`，什么也不写。UI 提示用户重新预览。
- **备份**：合并前把原文件拷成配置目录里的 `config.backup-<YYYYMMDD-HHMMSS>.toml`（本地时间）。用 `create_new`，同一秒里重名时加 `-2`。备份写失败就不往下写。值都已经一样时不备份、不改写。
- **保留注释**：用 `toml_edit` 改文档，只动要改的键，其他内容原样保留：注释、空行、键的顺序、用户自己加的键。改已有的键时，保留它行尾的注释。新加的键追加到对应节的末尾，节不存在就在文件末尾新建。值相同但写法不同（单引号、空格）不算改动。
  - `toml_edit`（0.25.17，`MIT OR Apache-2.0`）已经在 Cargo.lock 里。【实测】`cargo tree -i` 显示，它是 winit 在 Android 目标上的依赖链（android-activity → num_enum → proc-macro-crate）带进来的构建期依赖，macOS 构建现在不编译它。现在 kelp-import 把它作为可选依赖（feature `session`，toml_edit 的 features 只开 `parse`、`display`）；打开后 kelp-import 还会多依赖 toml_writer 和 indexmap（以及 indexmap 依赖的 equivalent、hashbrown）。【实测】`cargo deny check licenses` 通过。
- **原子替换**：先写到同目录的临时文件，再 `rename` 覆盖。热重载不会读到写了一半的文件。
  - `config.toml` 是符号链接时（dotfiles 仓库常见），写到链接指向的文件，不把链接本身换成普通文件。临时文件放在链接指向的目录，备份放在配置目录。
  - 新文件沿用原文件的权限。
- **命令行**：`kelp import … --write` 保持现在"不碰已有 config.toml"的规则，还是另写 `config.imported.toml`。合并只由 UI 的"确认"触发：命令行没有交互确认这一步，悄悄改用户的配置不合适。【待定】要不要给命令行加 `--merge`。

测试（`session.rs` 里，都用临时目录，不读用户真实的配置）：探测（有、没有、Ghostty 的两个目录、目录不算）；预览不写文件；新建；合并后注释、空行、未知键、行尾注释都还在；新键追加到节末，新节在文件末尾；写法不同的相同值不算改动、不写；备份逐字节相同、同一秒重名换名；预览后被改过（包括被建出来）时报错且不写；符号链接写到目标；权限保留、临时文件不残留；语法错误和目录报 Blocked；重名主题换名后配置引用新名字，再导入一次时复用；.itermcolors 只写主题。

## 4. 窗口和交互（原型对应的内容）

- 窗口：标题 "Settings"，工具栏式的页签。第一版只有 "Import" 一页。【待定】"General" 页放什么，以后再说。
- Import 页从上到下：
  1. 来源列表：每一行写来源名和它的文件路径（家目录缩写成 `~`）。没探测到的来源灰着显示 "Not found"；iTerm2 那一行是 "Choose file…" 按钮。
  2. 选中一个来源后显示预览，分三组：
     - "Will be imported"：键名，以及改成什么；改动已有的键时同时显示原值；
     - "Approximate"：说明哪里不一样；
     - "Not imported"：说明原因。
     下面另列会新建的主题文件，以及"会先备份 config.toml"。
  3. 底部按钮："Open settings file"（左侧，次要）、"Import"（右侧，默认按钮）。没有改动时 "Import" 灰着。
- 点 "Import" 之后：成功时在页内显示 "Imported. Backup saved as config.backup-….toml"，并提供 "Show in Finder"；失败时显示原因，原文件不动。热重载会自动应用新配置。
- ⌘, 打开这个窗口；窗口已经开着时，把它带到前面。
