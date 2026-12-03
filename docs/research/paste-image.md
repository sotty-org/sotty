# ⌘V 粘贴图片

2026-10-21，sotty-e2。对照的版本：main @1accbfb0。只调研，不改代码。

问题：剪贴板里只有图片时，Sotty 的 ⌘V 什么都不发；Claude Code 要按 Ctrl+V 才能贴图（它自己用 osascript 读剪贴板）。目标是让 ⌘V 也能贴图。

**推荐**【推断】：

- 剪贴板只有图片时，Sotty 把图片存成临时 PNG，再把路径当作文本粘贴（走现有的 `paste()`，程序开了 bracketed paste 就包在里面）。
- 路径格式用"反斜杠转义 + 空格分隔"，和 Ghostty、Terminal.app 一样。shell 和 Claude Code 都认这种格式（Claude Code 的解析见 §2）。
- 优先级：有文件 URL（Finder 里复制的文件）就粘贴路径，其次是文本，都没有才看图片。Numbers、Excel 这类程序复制时会同时放文本和一张图，所以文本要排在图片前面。
- 读剪贴板用原生 NSPasteboard，直接取 PNG 字节；剪贴板里只有 TIFF 时才转换。arboard 的 `get_image` 只读 TIFF，还要解码成 RGBA，存文件时又得重新编码成 PNG（耗时见 §5）。
- 拖放文件走同一套"粘贴路径"的逻辑。

## 1. 现状

- 【事实】⌘V 走 `crates/sotty-app/src/app.rs:1527` 的 `paste()`，只调 arboard 的 `get_text()`；读不到文本就 `debug!` 后返回，什么都不发。
- 【事实】Sotty 没有处理拖放（`DroppedFile` 在代码里没有出现）。`docs/design/macos-shell.md` §1.4 计划在第 3 阶段用 Swift 的 `NSDraggingDestination` 做拖放。
- 【事实】arboard 3.7.0 的默认特性 `image-data` 是开着的（Cargo.lock 里 arboard 依赖 image crate）。它在 macOS 上的 `get_image`（`src/platform/osx.rs:223-245`）先 `dataForType(TIFF)`，再用 image crate 解 TIFF、转成 RGBA8。`get().file_list()` 能读 Finder 复制的文件。

## 2. Claude Code 怎么处理粘贴进来的路径

【实测】本机 Claude Code 2.1.306（`~/.local/share/claude/versions/2.1.306`）。只读了安装文件里的明文 JS，没有运行它。粘贴处理大致是：

1. 把粘贴的文本按 `/ (?=\/|[A-Za-z]:\\)/`（空格后面紧跟 `/` 或盘符）和换行切成几段。
2. 每段：`trim()`；首尾是一对 `"` 或一对 `'` 就去掉；再做反斜杠反转义（`\\` 变成 `\`，`\x` 变成 `x`）。
3. 结果匹配 `/\.(png|jpe?g|gif|webp)$/i` 的，读这个文件、附成图片（BMP 内容会转成 PNG，内容不是图片就记一条警告）。还特判了 macOS 截图的临时目录 `/TemporaryItems/.*screencaptureui.*/Screenshot`。
4. Ctrl+V 是另一条路：`osascript -e 'the clipboard as «class PNGf»'` 写成临时文件再读，也会读 `«class furl»`（Finder 复制的文件）。

推论【推断】：

- 只认 png、jpg、jpeg、gif、webp 这几个扩展名，所以临时文件一律存成 `.png`；剪贴板里只有 TIFF 时先转成 PNG。
- 反斜杠转义、空格分隔的多个路径：每段以 `/` 开头，能切开，反转义后就是原路径。shell 也认这种格式。
- 单引号包住一个路径能认；但多个单引号路径用空格连起来时，空格后面是 `'` 而不是 `/`，切不开。路径里本身有 `'` 时，shell 的 `'\''` 写法反转义后会变成 `'''`。所以不用单引号。
- 它在粘贴处理里判断，不是在敲键时判断；Sotty 走 bracketed paste 正好对上。没开 bracketed paste 时会怎样，【待验证】。
- 字符串里没有找到 `?5522`（kitty 剪贴板协议的 paste events）。

## 3. 其他终端的做法

| 终端 | ⌘V 只有图片 | ⌘V 遇到 Finder 复制的文件 | 拖放文件 | 来源 |
|---|---|---|---|---|
| Ghostty（765ea37） | 什么都不发 | 路径，反斜杠转义，多个用空格分隔 | 同左，走粘贴保护 | 【事实】源码 `NSPasteboard+Extension.swift` 的 `getOpinionatedStringContents`、`SurfaceView_AppKit.swift:2307`（MIT，只看了设计） |
| Terminal.app | 【待验证】 | 【待验证】 | 路径，反斜杠转义，多个用空格分隔 | 【事实，二手】Macworld、scriptingosx |
| iTerm2 | 说法矛盾：有教程说 ⌘V 能贴进 Claude Code，也有 issue 说不行 | 【待验证】 | 路径（Claude Code issue 62208 说拖放"插入本地路径"） | 只看行为，不看代码（GPL） |
| Otty | 能贴（用户实测）；二进制里有 `ComposerAttachments.swift`、`![pasted-image](`，【推断】它自己读图再转成附件或路径 | 【待验证】 | 【待验证】 | 只看行为 |

- Ghostty 的转义字符集【事实】：`\`、空格、`()[]{}<>"'` 和反引号、`!#$&;|*?`、制表符，每个前面加反斜杠；非 ASCII 原样保留，换行不处理。
- Ghostty 开发树里还实现了 kitty 剪贴板协议 OSC 5522 和 paste events（mode 5522，`src/Surface.zig:6321` 起）：程序打开 mode 5522 后，用户按粘贴键时终端只告诉程序剪贴板里有哪些 MIME 类型，程序再用 OSC 5522 去读 `image/png`。【事实】runtimewire 2026-08-24 的报道说这还没进稳定版。
- 有人 fork 的 libghostty-swift 有一个提交 "forward image-only Cmd+V to the tui as ctrl+v"（ghostty issue #11444 页面上看到，没看代码）。

## 4. 方案比较

| | 做法 | 好处 | 代价 |
|---|---|---|---|
| **P1 存文件、粘贴路径**（推荐） | 只有图片时存成临时 PNG，粘贴转义后的路径 | 不依赖程序支持新协议；在 shell 里也有用（`cp`、`open`）；拖放、Finder 复制文件共用一套 | 要管临时文件；SSH 到远端时路径是本机的，远端程序读不到 |
| P2 只有图片时转发 Ctrl+V | ⌘V 发现只有图片，就给程序发 `0x16` | 几乎不用写代码 | 在 shell 里 Ctrl+V 是"下一个键按字面插入"，会让用户莫名其妙；只对自己读剪贴板的程序有用；远端同样不行 |
| P3 kitty 剪贴板协议（OSC 5522） | 实现读请求和 paste events | 走终端协议，SSH 也能用；不落盘 | 程序要支持；Claude Code 2.1.306 里没找到；协议本身要做权限和一次性口令 |

【推断】先做 P1。P3 等有程序支持时再做，它和 P1 不冲突：开了 mode 5522 的程序走 P3，其余走 P1。

## 5. 读剪贴板的耗时

【实测】Apple M5，macOS 27.0.1，2026-10-21。测的时候机器上还有别的会话在跑，负载 15–22，所以数字有噪声，只看量级。

做法：

- 用私有的命名 pasteboard（`NSPasteboard(name:)`），不碰用户的剪贴板。写入方和读取方是两个进程，量的是跨进程取数据。
- 图片是合成的：3024×1964（14 寸 MBP 全屏截图的尺寸），浅色底、色块和 70 行等宽文字。PNG 约 0.8 MB，未压缩的 TIFF 约 23.8 MB。
- 读出来以后逐页摸一遍字节，免得 `Data` 只是映射、没真正拷贝。每项量 9–15 次取中位数，另记第一次（冷读）。
- arboard 那条路，用和它同版本的 image crate 0.25.10（release 构建）按它的步骤做：解 TIFF、转 RGBA8；再加上存文件必须的 PNG 编码。
- 程序在 sotty-e2 的 scratchpad（`pbbench/`），没有进仓库。

| 剪贴板里有 | `types` | 读 PNG 字节 | 读 TIFF 字节 | TIFF→PNG（AppKit，`NSBitmapImageRep`） |
|---|---|---|---|---|
| 只有 PNG | 0.01 | 0.05（冷读 0.5） | 25–54（系统现转） | 38–100 |
| 只有 TIFF | 0.01 | 没有（系统不会把 TIFF 转成 PNG） | 1.6（冷读 4.5） | 41–68 |
| PNG 和 TIFF 都有 | 0.01 | 0.04（冷读 0.5） | 1.6（冷读 4.4） | 40–43 |

单位是 ms。arboard 那条路的后半段（image crate）：解 TIFF 加转 RGBA8 1.6–3.6 ms，编 PNG 12–21 ms，编出来 1.4–1.5 MB，比 AppKit 编的大 1.7 倍左右。

- 【事实】只写了 PNG 时，`types` 里也会出现 `public.tiff`，读它的时候系统现场把 PNG 转成 TIFF；只写了 TIFF 时，没有 PNG 可读。
- 【推断】合起来：
  - 原生：剪贴板有 PNG 时约 0.5 ms，拿到的就是原始 PNG，直接写文件。
  - arboard：剪贴板只有 PNG 时约 25–54（系统转 TIFF）+ 2–4（解码）+ 12–21（编 PNG）≈ 40–80 ms，中间还要一块 24 MB 的 RGBA 缓冲；有 TIFF 时约 18–30 ms。文件也更大。
  - 只有 TIFF 时两边都要转换：image crate（约 15–25 ms）比 AppKit（约 40–70 ms）快，但文件大 1.7 倍。这种情况【待验证】在实际里有多常见（看 §11 第 1、4 步用户记下的类型）。
- 结论：用原生 NSPasteboard 取 PNG。只有 TIFF 时用哪个转换器差别不大，都在 100 ms 以内，取实现简单的那个。

## 6. 临时文件

- 位置：`$TMPDIR/Sotty/paste/<pid>/`（Linux 上是 `$XDG_RUNTIME_DIR/sotty/paste/<pid>/`，没有这个变量时是 `/tmp/sotty-<uid>/paste/<pid>/`，属主和权限检查一样）。macOS 的 `$TMPDIR` 在 `/var/folders/…/T/`，本来就只有当前用户能读（【实测】本机 `$TMPDIR` 是 `drwx------`，属主是当前用户）。按进程分子目录，同时开着的几个 Sotty 不会删到彼此的文件。
- 权限：目录 0700，文件 0600。目录用 `mkdir` 建，建好后检查属主是自己、不是符号链接；文件用 `O_CREAT | O_EXCL | O_NOFOLLOW` 打开，名字冲突就换一个。
- 文件名：`sotty-paste-<YYYYMMDD-HHMMSS>-<4 位随机十六进制>.png`。只有 ASCII、没有空格，路径里不用转义（除非 `$TMPDIR` 本身有特殊字符）。
- 同一份剪贴板内容只存一次：记下 `NSPasteboard.changeCount`，没变就复用上次的文件。
- 清理（截图可能有敏感内容）：
  - Sotty 正常退出时删掉自己的子目录；
  - 启动时删掉进程已经不在的子目录（崩溃留下的）；
  - 不按时间删：用户可能刚把路径粘贴进 shell，正要 `cp`。【推断】Claude Code 在粘贴处理里就读文件（§2），不依赖文件长期存在。
- 大小上限：64 MiB。超过就不粘贴，给一条提示（"The image is too large to paste."）。【推断】Retina 全屏截图的 PNG 一般在几 MB 到十几 MB。

## 7. 剪贴板同时有文本和图片

优先级（推荐）：

1. 有文件 URL（`public.file-url`，Finder 里复制的文件）：粘贴这些路径，转义、空格分隔。和 Ghostty 一样。
2. 有文本：粘贴文本，和现在一样。Numbers、Excel、Word 复制单元格或文字时会同时放一张渲染好的图，这时用户要的是文本。
3. 只有图片（`public.png`、`public.tiff`）：存临时文件，粘贴路径。

- 【待验证】各个程序复制时到底放了哪些类型。请用户在下面的手动步骤里看。
- 以后要是需要"有文本也要贴图"，可以另加一个命令（比如 Edit 菜单里的 "Paste image as file path"），不改 ⌘V 的默认行为。

## 8. 路径怎么引用

- 用 Ghostty 的转义字符集（§3），每个前面加反斜杠；非 ASCII（中文名）原样保留，按 UTF-8 发送。shell 和 Claude Code 能共用这一种格式（§2）。
- 多个路径用一个空格分隔。
- 文件名里有换行或其他控制字符时，反斜杠加换行在 shell 里是续行，会把换行吃掉。这种情况【推断】极少见，处理办法：整段交给现有的粘贴保护（`sotty_core::paste_risk` 会因为控制字符先弹确认），路径改用 `$'…'` 写法，Claude Code 不认也没关系。我们自己的临时文件名不会有这种字符。
- 实现（76da9121 之后）：制表符也改用 `$'…'`（交互式 bash 里真的制表符会触发补全）；`$'…'` 里只用 `\t`、`\n`、`\r` 和逐字节的 `\xHH`，不用 `\uHHHH`。【实测】macOS 自带的 bash 3.2.57 不认 `\u`：`$'\u202e'` 原样留下 `\u202e` 六个字符，不报错。单元测试把转义结果交给 `/bin/bash`（3.2）和 `/bin/zsh -o extendedglob` 还原，逐字节比较。

## 9. 放在哪一层

- winit 前端现在就能用原生 NSPasteboard：sotty-platform 已经依赖 objc2-app-kit，读 PNG 字节、文件 URL 不需要等 Swift 外壳。§5 的数字说明原生读 PNG 比 arboard 快两个数量级，所以不必为了先上线而先用 arboard 的 `get_image`。
- 拆成三块：
  - sotty-platform（macOS）：`pasteboard_snapshot()` 之类的函数，返回有哪些类型、文件 URL 列表、PNG 字节（只有 TIFF 时在这里转 PNG）。先查类型，有文本时不读图片。
  - sotty-appcore：纯逻辑——按 §7 选来源、按 §8 转义、临时文件的存放和清理（§6）。单元测试全在这里，不碰真实剪贴板。
  - 接线（`paste()` 里调用前两块，拖放事件收集路径）：在 app.rs，第 7 步之后在 Session 里。【已做】第 7 步之后在 Session 里接上：`Session::paste` 先 `Host::clipboard_snapshot` 再 `choose_and_read`，只有图片时用 `PasteStore` 存（只在 unix 上，别的平台只有图片时不粘贴、记 debug）；`Session::file_dropped` 把同一轮拖进来的文件攒在窗口上，`Session::tick` 一次粘贴；启动时 `sweep_dead`、退出时 `cleanup`。
- 和第 0 阶段的关系【推断】：第 6 步正在改粘贴确认的调用点，第 7 步要把 `paste()` 搬进 Session、剪贴板读写走 Host。接线这一步要排在第 7 步之后，或者由 sotty-99 在第 7 步里一起做；前两块可以先做，不碰 app.rs。
- 第 3 阶段换成 Swift 时，Host 的剪贴板接口已经是 `clipboard_snapshot` 加三个 `clipboard_read_*`（和 `macos-shell.md` §3.6 的 C 接口一一对应），Swift 实现它们即可；Rust 这边的选来源、转义、存文件逻辑不用变。

## 10. 分工和接口（建议，sotty-f6 定）

| 谁 | 做什么 |
|---|---|
| sotty-e2 | sotty-platform 的 NSPasteboard 读取；sotty-appcore 的新模块（选来源、转义、临时文件）；第 3 阶段 Swift 的 NSPasteboard 和拖放 |
| sotty-99 | app.rs / Session 里的接线：`paste()` 先问来源再发；winit 的 `DroppedFile` 收集同一轮事件里的多个文件后一次粘贴；Host 的剪贴板接口 |

要定的接口：

1. Host 的剪贴板读取：从"读文本"改成"先问类型，再按需读文本、文件 URL 或 PNG"。
2. appcore 新模块的入口，比如 `paste_source::choose(snapshot) -> PasteSource { Text, Paths, Image }` 和 `PasteStore::save_png(bytes) -> PathBuf`。
3. 拖放：winit 一个文件发一个 `DroppedFile`，要在一轮事件结束时合并。

## 11. 手动步骤（交给用户）

不需要 Sotty 新版本，看的是现有终端的行为。每一步在普通的 zsh 提示符下做一次，在 Claude Code 里再做一次。

准备：在 Finder 里建一个名字带空格和中文的图片，比如 `~/Desktop/测试 图 (1).png`。

1. 只有图片：按 ⌘⌃⇧4 截一块屏幕到剪贴板。在终端里运行 `osascript -e 'clipboard info'`，记下有哪些类型。然后分别在 Terminal.app、iTerm2、Ghostty、Otty 里按 ⌘V，记下出现了什么。
2. Finder 复制的文件：在 Finder 里选中上面那个文件按 ⌘C，再在各个终端里按 ⌘V，记下粘贴出来的原文（有没有引号、怎么转义）。
3. 拖放：把这个文件拖进各个终端；再同时选两个文件拖进去，看用什么分隔。
4. 文本加图片：在 Numbers 或 Excel 里选几格按 ⌘C，在 Safari 和 Chrome 里右键一张图选"拷贝图像"，各运行一次 `osascript -e 'clipboard info'`，记下类型。
5. Claude Code 认哪种路径（验证 §2 的推论）：在 Claude Code 里分别粘贴下面三行文字（先在文本编辑器里写好再 ⌘C、⌘V），看哪几行变成 `[Image #N]`：
   - 反斜杠转义：`/Users/<你>/Desktop/测试\ 图\ \(1\).png`
   - `'/Users/<你>/Desktop/测试 图 (1).png'`
   - 两个反斜杠转义的路径用空格连起来

下面几步要用带粘贴图片功能的 Sotty（接线合进 main 之后）：

6. Safari 的"拷贝图像"：在 Safari 里右键一张网页图片选"拷贝图像"，运行 `osascript -e 'clipboard info'`，记下有哪些类型。如果同时带 URL 文本，Sotty 的 ⌘V 会按文本粘贴（贴出网址，不是图片），这是 §7 的优先级决定的，记下来就行。
7. 剪贴板访问提示（macOS 27）：在别的 app 里复制一段文字、一张图片，各切回 Sotty 按一次 ⌘V，记下有没有弹出"允许 Sotty 访问剪贴板"之类的提示；有的话把文案和出现的时机记下来。
8. fish（装了 fish 才做）：先在终端里运行 `touch ~/Desktop/a$'\t'b.png`（zsh 下）建一个文件名带制表符的文件，在 Finder 里选中它按 ⌘C；然后在 Sotty 里进 fish，按 ⌘V 再回车，看是不是报解析错误、没有执行任何东西。做完删掉这个文件。
9. 截图：按 ⌘⌃⇧4 截一块屏幕到剪贴板，在 Sotty 的 zsh 里按 ⌘V，应该出现 `…/Sotty/paste/<pid>/sotty-paste-<时间>-<随机>.png` 这样的路径（不回车）；在前面补上 `open ` 回车能看到这张截图。再按一次 ⌘V，路径和上一次相同。在 Claude Code 里按 ⌘V，应该变成 `[Image #N]`。
10. Finder 复制的文件：选中准备好的 `测试 图 (1).png` 按 ⌘C，在 Sotty 里按 ⌘V，应该是反斜杠转义的路径（`测试\ 图\ \(1\).png` 结尾），不是文件名。
11. 拖放：从 Finder 同时选两个文件拖进 Sotty 窗口，应该一次出现两个转义后的路径，空格分隔；再单独拖一个进去，出现一个。
12. 清理：做完第 9 步后 ⌘Q 退出 Sotty，运行 `ls "$TMPDIR/Sotty/paste"`，刚才那个进程的目录应该没有了（目录本身可能也没有了）。

## 12. 已知限制

实现（dev/sotty-paste-impl）之后，复查时（ac9）发现的，不改代码，记在这里：

- Claude Code 的切分规则（§2：在"空格后面跟 `/` 或盘符"处切开）在三种情况下会切错【推断】，来自复查员对规则的分析，没在 Claude Code 里实测：
  - 目录名以空格结尾：转义后是 `/a\ /b.png`，转义的那个空格后面正好是 `/`，被当成两个路径；
  - 文件名以空格结尾：切开后每段都要 trim，末尾转义的那个空格会被去掉，单独一个路径也一样；
  - 路径里有"空格 + 盘符"（比如目录名里有 ` C:\`）。
  - Ghostty 用的是同一种转义，有一样的问题。shell 里都是对的，只影响 Claude Code 认图片。
- fish 不支持 `$'…'`：路径里有控制字符时，粘贴出去的文本在 fish 里会报解析错误，不会执行，算安全失败。【待验证】见 §11 第 8 步。
- 【已解决】接线的第一版里超过 64 MiB 的图片没有提示（平台层当作没有内容）。现在平台层返回 `PngError::TooLarge`，Session 提示 "The image is too large to paste."，和 §6 一致；Swift 侧的 C 接口照这个返回（`macos-shell.md` §3.6）。
- 【已解决】存图和 TIFF 转 PNG 原来都在主线程上同步做（`PasteStore::save_png`、sotty-platform 的 `clipboard_read_png`）。安静窗口里量了，TIFF 转换远超 100 ms，现在两样一起在后台线程上做（dev/sotty-paste-async，做法见下）。同一份剪贴板第二次 ⌘V 不再读图、不再转换（`PasteStore::saved_for`）。
  - 【实测】Apple M5，macOS 27.0.1，2026-10-21，release 构建。开跑前 loadavg 约 3.5 / 8.4 / 10.3。用的是两个 ignored 测试：sotty-appcore `bench_save_png_at_the_limit`、sotty-platform `bench_tiff_to_png_near_the_limit`，跑法写在测试的注释里。
  - 存图：写 64 MiB 的随机字节，5 次耗时 11.5–20.7 ms。
  - TIFF 转 PNG：用私有的 pasteboard，量 `read_png` 的全程，包括取数据、解 TIFF、编 PNG、拷进 Rust。TIFF 是手写的不压缩 RGBA。8000×8000 是 TIFF 字节上限（256 MiB）以内最接近像素上限的方图：不压缩的 8192² 连同文件头会超过字节上限，转换之前就被拒掉。每种跑 3 次，进程内存峰值 1.75 GB。

    | 内容 | 尺寸 | 结果 | 耗时 |
    |---|---|---|---|
    | 噪声 | 3024×1964 | PNG 20.7 MB | 376–389 ms |
    | 噪声 | 8000×8000 | TooLarge（转出 222 MB） | 4.02–4.11 s |
    | 每个分量只取 0 或 255 的噪声 | 8000×8000 | TooLarge（转出 68.8 MB） | 1.81–1.83 s |
    | 渐变 | 8000×8000 | PNG 2.8 MB | 286–288 ms |

  - 耗时主要看图好不好压缩，不只看像素数。同样是 3024×1964，§5 的合成截图（浅色底加文字）是 41–68 ms，噪声是 380 ms。原先按像素线性外推的 0.5–0.8 s 偏低。
  - 原先推断"两级噪声"转出来能在 64 MiB 以内，实测不对：转出 68.8 MB，也报 TooLarge。
  - 最坏的情况：难压缩的大图让主线程卡 4 s，最后只是提示 "The image is too large to paste."。转出来多大要转完才知道。
  - 【已做】做法（sotty-f6 定，可推翻）：
    - Session 在主线程上看完类型、选中图片以后，向宿主要一个读图的任务（`Host::clipboard_png_reader`），交给读图线程跑，接着在同一个线程里存文件（`PasteStore::saver`），做完发 `MainMsg::ImageRead` 回主线程。读图线程只有一个，第一次只有图片的 ⌘V 时才起。Session 释放或者 `shutdown` 时告诉它不要了：排着的任务不读，正在读的读完不存，然后线程退出。C 接口的线程约定见 `macos-shell.md` §3.6。
    - 结果按 pane id 送回发起粘贴的那个 pane：tab 切走了照样粘贴进原来的 pane；送到时 pane 已经关了或者子进程退出了就不粘贴、不提示，不另做取消。存好的文件照样登记，退出时删掉。
    - 等待期间再按 ⌘V，change_count 相同就不再读，按 ⌘V 的 pane 挂到正在读的那一次上，读完每个 pane 都粘贴（同一个 pane 连按只粘贴一次；先按的 pane 关了，后按的照样收到）；剪贴板换了内容就另读一次，各自粘贴。太大或者存不了时只提示一次，等着的 pane 全都不在了就不提示。
    - 太大照旧提示，只是变成转换完才提示。
    - 看类型和后台读之间剪贴板换了内容（读到的是新内容）：照样粘贴。文件按发起时的 change_count 记，change_count 只增不减，旧的不会再来，不会被错用。原先打算回主线程时再比一次 change_count、变了就不记，变异核对时发现这一步拦不住任何错用，去掉了。
    - 像素上限不降。
    - 【待做】等待超过约 300 ms 时的"正在处理"提示，第一版不做。【推断】常见的截图转换在 380 ms 以内（上面 3024×1964 的噪声图是 380 ms，真截图比噪声好压缩），4 s 只在 8000² 难压缩的图上出现。
    - 【已知】`shutdown` 先让读图线程停下再清理。只剩一个窄的空档：读完时检查过"还要"、刚开始存，这时清理了，那张图会在清理之后写出来，留在 `<pid>` 目录里，下次启动由 `sweep_dead` 删掉。存到一半 panic 留下的半截文件也一样由 `sweep_dead` 删（`catch_unwind` 接得住 Rust 的 panic，接不住读图回调里的 ObjC 异常和 Swift 的崩溃）。Session 已经释放、进程还在时，结果送不回主线程，或者送到了没处理就丢掉了：存好的文件在消息丢掉时删掉（`SavedImage` 的析构），不留下没人登记的截图。
    - 【已做】线程数有上限：原先每份不同的剪贴板内容按一次 ⌘V 就起一个线程，两张大图同时转换时内存跟着翻倍（一张 8000² 的峰值约 1.75 GB，见上面的表）。现在几次不同的 ⌘V 排队，一张读完、存好再读下一张，结果按按下的顺序粘贴（`different_images_are_read_one_at_a_time_in_order`）。代价是一张慢的大图会拖住后面的图。读图中途 panic 时提示 "Sotty couldn't paste the image."，线程接着处理后面的（`a_read_that_panics_is_reported_and_the_next_paste_still_works`）。线程意外没了（发不进去）时，排在它那里的读图作废，起新线程读这一次（`a_lost_image_reader_is_replaced_and_its_pastes_reported`）；不清掉的话，之后同一份剪贴板的 ⌘V 都会合并进等不到结果的记录里。作废的都是更早的剪贴板内容，这一次照常贴出来，所以提示 "Sotty couldn't paste an earlier image."，说明要重新复制那张图；等着它的 pane 都不在了就不提示。Session 直接释放（不经过 `shutdown`）时，字段的析构顺序也是先停线程、再清理。

## 来源

- Ghostty 源码 765ea37（MIT）：`macos/Sources/Helpers/Extensions/NSPasteboard+Extension.swift`、`macos/Sources/Ghostty/Ghostty.Shell.swift`、`macos/Sources/Ghostty/Surface View/SurfaceView_AppKit.swift`、`src/Surface.zig`
- arboard 3.7.0：`src/platform/osx.rs`
- kitty 剪贴板协议：https://sw.kovidgoyal.net/kitty/clipboard/
- runtimewire，Ghostty 加了图片剪贴板支持：https://runtimewire.com/article/ghostty-kitty-clipboard-images-libghostty
- ghostty issue #11444：https://github.com/ghostty-org/ghostty/issues/11444
- Claude Code issue #48153（Warp 拖放插入的是反斜杠转义的路径）：https://github.com/anthropics/claude-code/issues/48153
- Claude Code issue 62208（iTerm2 拖放插入路径）：https://claudeissues.com/issue/62208-iterm2-image-drag-and-drop-pastes-file-path-instead-of-attaching-after-clearing
- Terminal.app 拖放：https://www.macworld.com/article/352788/how-to-find-the-path-of-a-file-in-macos.html、https://scriptingosx.com/2017/02/terminal-finder-interaction/
