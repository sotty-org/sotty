# Sotty iOS

原生 iOS 直连客户端的第一条完整链路：配对、TLS 认证、终端列表、独立终端视图、整实例接管、输入、尺寸更新和释放控制。项目尚未接入云中继，也不声称兼容第三方 wire 协议。

## 结构

- `Sources/SottyClientCore`：平台无关的模型和 codec（`Wire`、`TabModel` 的 tab 分组与 pane 布局、`KeyInput` 的单次修饰键和硬件键映射），以及 Apple 平台共用的 Network.framework TLS（`TLSTransport`，按 `AddressDialer` 的顺序逐个地址连接）、Keychain（`PairingStore`，每台 Mac 一条）、`ScanGate`（扫码页跳过哪些码）、`FontStore`（字体下载与缓存）和 CoreText 绘制（`TerminalDrawing`、`SpriteCanvas`、`ThirdParty` 里的 Powerline、框线、块元素、盲文）。
- `TerminalBackend`（`DirectBackend.swift`）是 UI 唯一依赖的后端协议，`DirectBackend` 是目前唯一的实现：连接、catalog、单 pane watch、每个 pane 的最近快照、整实例控制、输入、字体分块请求。
- `App`：`AppModel`（已配对的 Mac、当前连接、导航、手机本地的 pane 选择、字体设置）；`RootView` 底部 Tabs / Macs / Settings；`TabsView`、`HostBar`、`ControlPill`、`PaneMap`；`TabTerminalView`（聚焦 pane、pane chip、`PaneSheet`、图标下载提示）；`TerminalCanvas`、`TerminalKeyboard`（输入法与硬件键）、`KeyBar`；`MacsView`、`PairingView`、`PairingScanner`（扫码）；`SettingsView` 里的 `FontsSettings`。
- `Sources/SottyProbe`：无窗口的 macOS 互通探针，使用与 iOS 相同的 codec/TLS/字体下载实现。
- `Tests`：帧与 catalog 解码、tab 分组、Keychain 迁移、配对码识别与重复导入、地址回退的顺序和超时（假连接、手动时钟、随机事件顺序，不连网络）、本机回环 TLS（127.0.0.1 上的测试证书：对的证书发 hello，错的证书握手被拒、一个字节都不发、之后不自动重试；测试证书和 Mac 生成的证书一样，有效期 1975–4096）、字体下载、按键、离屏绘制。
- `Sotty.xcodeproj`：工程的唯一来源。`App` 是同步文件夹，里面加、删、改名文件不用改工程；版本号、Info.plist 键等设置直接在 Xcode 里改或改 pbxproj。

不依赖第三方 Swift 包。

## 构建和检查

需要 Xcode 16 以上（同步文件夹）和 Swift。

App 链接 sotty 的 `crates/sotty-mobile`（手机上的终端副本和 Mac 同一套解析、渲染）：构建 App 之前先跑 `scripts/build-mobile.sh`，它在 `Frameworks/SottyMobile.xcframework`（不进 git）编出真机和模拟器两份。默认用旁边的 `../sotty` 检出，`SOTTY_DIR` 可以换。模拟器只有 arm64。

```sh
swift test
xcodebuild -project Sotty.xcodeproj -scheme Sotty -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO build
```

共享 Sotty 开发机器上，执行构建前必须按 `sotty/scripts/check/take_lock.sh` 拿共享锁，并等待 loadavg1 < 16；Swift scratch 和 Xcode DerivedData 都放进取得的 `$SOTTY_TARGET` 子目录。构建不启动模拟器或真实窗口。

### 签名 Team

Team 不进仓库。新建 `Config/Local.xcconfig`（已在 `.gitignore`），写一行 `DEVELOPMENT_TEAM = <你的 Team ID>`。`Config/Signing.xcconfig` 用 `#include?` 读它，工程的 target 以 `Signing.xcconfig` 为基础配置；不要在 Xcode 的 Signing 页改 Team，否则会写进 pbxproj。以前在 pbxproj 里设过 Team 的检出，合并后把 Team 移到 `Local.xcconfig`。

## 使用

- **Macs**：扫 Mac 上 Sotty 显示的二维码（Macs 页右上角 + › Scan QR Code，或配对页的 Scan QR Code），或粘贴 Mac 导出的配对 JSON 添加；二维码内容就是同一份 JSON，两种方式走同一条校验和保存路径。每台 Mac 一条 Keychain 记录（按证书指纹），同一时间只连一台。再次配对时，证书指纹相同（Mac 换了 token 或地址）的那台直接更新，保留名字和添加时间，不新增一条，也不动别的记录。指纹不同但地址和端口和已存的某台相同（Mac 上 Reset Pairing 换了证书，或那个地址现在是另一台 Mac）时先问 "Replace “<名字>”?"：Replace 用新配对替换那台，保留添加时间，名字栏留空时保留名字、填了名字时用填的名字（确认框正文按这两种情况分别说明）；Add as New 另加一条，名字是新 host（配对页填了名字时用填的名字）；Cancel 什么都不存。主机名比较不分大小写，配对页的名字栏留空不覆盖原名字。`addresses` 里的 IP 不参与判断：局域网 IP 由 DHCP 分配、不同网络会重复，按它判断会提议替换另一台 Mac 的配对，漏判只是多一行，用户可以删。旧版的单条记录首次启动时迁移。
- **地址回退**：配对里可选的 `addresses`（Mac 的 IP，主网卡在前；旧版 Mac 和 Tailscale 配对没有）是 `host` 连不上时的备用地址。连接顺序：本次运行里上次连通的地址（仍属于这份配对时），然后 `host`，然后最多 4 个不重复的 `addresses`（host 不算在这 4 个里），总共最多 5 个。每个地址都单独做证书指纹校验，指纹不对的地址不会收到 token。一个地址 3 秒内没连上（`.local` 解析不了时 NWConnection 多半停在 waiting，不会 failed）、连接失败、或带 DNS 错误等待时换下一个；最后一个地址一直等到开始后 10 秒（和以前单地址的超时一样），且至少有 3 秒。证书被拒后连接停在 waiting（TLS 错误），不会 failed，这种情况当作证书不匹配，立即换下一个。最坏情况（5 个地址都 3 秒没反应）约 15 秒。全部失败时，任一地址指纹不符就报证书不匹配，否则有超时报超时。上次连通的地址只记在内存里：App 每次进后台都会断开，同一次运行里重连最常见，记住它能省掉 `.local` 的 3 秒等待；不写盘，换了网络、重启 App 后不会先去试旧网络的 IP。
- **扫码**：设备支持时用 VisionKit 的 `DataScannerViewController`，否则（`isSupported` 或 `isAvailable` 为 false）用 AVFoundation 的 `AVCaptureMetadataOutput`，只识别 QR。相机权限只在第一次扫码时由系统询问一次；被拒后扫码页显示说明和 Open Settings，不再弹框；受限（屏幕使用时间）或没有相机时只显示说明，提示改用粘贴。回到前台时重新读权限，在设置里打开后回来扫码页自己更新。扫到的不是 Sotty 配对码时底部提示 "This QR code isn't a Sotty pairing code." 并继续扫，同一个码留在画面里不重复处理；保存失败时提示，同一个码 2 秒后再扫会重试；替换确认框里选 Cancel 后，这个码在本次扫码页里不再处理。Live Text 扫描在扫码页进入窗口后才开始（之前开始会失败）。旧版 Mac 的配对码提示更新 Mac 上的 Sotty。成功后震动、关闭扫码页并连接。扫到的内容不进日志也不显示。
- **Tabs**：顶部主机条显示名字、往返延迟和 View Only / Controlling；Take Control 接管整个 Mac 实例。tab 按 Mac 的窗口和侧栏分组，每行有按 Mac 分屏比例画的缩略图（绿框是手机聚焦的 pane）、标题、目录、pane 数和状态。旧 Host 不发 `tabs` 时按 `terminal.tab` 分组，缩略图按等宽列。
- **新建和关闭 tab**（Mac 的 catalog 列出 `folders` 才有，旧版 Mac 什么都不显示）：Tabs 页右上角 + 打开 New Tab，选文件夹，Mac 有多个窗口时再选窗口；文件夹分组标题右边的 + 直接在该文件夹新建。新 tab 打开后直接进入它的 pane、键盘弹出，列表里这一行带框，在列表里看过、离开列表后消失。列表里左滑一行点 Close，或 tab 内右上角 ··· › Close Tab，都先确认（Mac 上该 tab 的进程会结束）。只读时新建按钮是 Take Control and Open、关闭确认按钮是 Take Control and Close，点了先接管再操作；只有这一下会接管，之后 Mac 上 Take Back Control 或租约失效时，正在等的操作直接结束并提示，不会自己再接管。关掉的是正在看的 tab 时先停止 watch 再关，回到列表，连接不断。一次只做一个操作，进行中 +、分组 +、左滑 Close 和 Close Tab 都不可用；每秒最多发两个，Mac 回 busy 时等 1 秒重试一次。Mac 没有终端窗口时新建要先开窗口，最多等 15 秒。
- **tab 内**：一次只 watch 一个 pane，全屏显示；默认取 Mac 上该 tab 的焦点 pane，之后记住手机自己的选择（不改 Mac 的焦点）。点 chip、点小地图里的格子、在终端上左右滑切换；点小地图或下拉头部打开 pane 面板。切回看过的 pane 先显示上次的快照。进入 tab 时固定当时显示的 pane，Mac 上焦点再变也不会换掉手机正在输入的 pane。断线后 tab 页保留，显示 Not Connected 和 Reconnect；断线原因是证书不匹配时，正文改为 "This Mac's pairing code has changed. Scan the new code to reconnect."，主按钮是 Scan QR Code，Reconnect 留作次要按钮。App 不会自己发起连接（不在回到前台、断线或证书不匹配后重试），只有 Macs 列表点一台 Mac、Connect、Reconnect 和新配对会连：Mac 对握手失败按来源 IP 退避（1 秒起翻倍，最长 60 秒），用旧配对反复重试会让之后扫新码的连接也被拒；重连后 tab 已关闭才退回列表。tab 和 pane 编号只在发出它们的 Mac 上有意义：Reconnect 连回 tab 页所属的 Mac，保留打开的 tab 和 pane 选择；那台 Mac 已删除、改连别的 Mac 时回到列表并清空 pane 选择。从 Macs 列表连接总是回到 tab 列表，同一台 Mac 的 pane 选择保留。路径只在推断出 Mac 的 home（所有目录里只出现一个 `/Users/<名字>`，`/Users/Shared` 不分大小写都不算）时缩写成 `~`，协议本身不传 home。控制时光标为实心块，只读为空心框。
- **键盘工具条**：esc、ctrl、alt、tab、方向键、`~`、`|`、`/`、粘贴、收起键盘。ctrl/alt 只作用于下一个键。粘贴键是系统 `PasteButton`（不触发每次的"允许粘贴"提示），只能改颜色和形状，外观尽量贴近其他键。硬件键盘：方向键、Esc、Tab、Home/End/PageUp/PageDown/Delete 带 Shift/Alt/Ctrl 走 key command（按住会重复）；Ctrl/Alt 加字符键走 `pressesBegan`；Cmd 组合、普通输入和输入法组字留给系统。Settings › Hardware Keyboard 的 "Use Option as Alt" 默认开（Option 当 Alt 发送）；关掉后 Option 加字符键交给文本系统（死键、德语法语布局的 `@ [ ]`），Ctrl+Option 和 Option+方向键仍带 Alt 发送。默认值待定。
- **Settings › Fonts from Your Mac**：Off / Icons Only（Mac 的 symbols 字体挂到 Menlo 的 cascade list）/ Match Mac Font（Mac 的主样式作终端字体，字号固定为手机的 13pt，不跟 Mac 的字号；格子尺寸变化后重新上报尺寸）。只下载所选模式需要的一个文件；粗体、斜体用描边和斜切合成。字体按 SHA-256 存在 Application Support/Fonts（不进备份），每次只有一个块请求，整体校验 SHA-256（在后台线程算），不过或读不出文件就删除，两种情况提示不同。断线保留 `.part`，下次从已有长度续传；取消会删除 `.part`；启动时删除超过 7 天、或对应字体已缓存的 `.part`。首次在画面里遇到画不出的图标、Mac 又提供 symbols 字体时，底部提示一次 "Download Icons from Your Mac"。

## 手动真机验收

先在 Mac 上用带 tab 结构与字体扩展的 Sotty 开启共享并导出配对 JSON（含控制凭据，不贴进日志）。

**Macs**
1. 添加两台 Mac（或同一台 Mac 两次不同端口），列表都在；连接第二台时第一台断开。改名、删除生效，重启 App 后仍在。
2. 从旧版本升级安装：旧的那台 Mac 仍在列表里。
3. 扫码导入：Mac 上打开显示二维码的共享面板，Macs 页 + › Scan QR Code 扫码，手机震动、扫码页关闭并连上；配对页里的 Scan QR Code 同样可用，名字栏填了名字时用这个名字。粘贴 JSON 仍可用。有不支持 Live Text 扫描的旧 iPad 时，在它上面再扫一次（走 AVFoundation），横竖屏预览方向都正确。
4. 相机权限：第一次扫码时出现系统权限提示，选不允许后扫码页显示 Camera Access Is Off 和 Open Settings，点按钮进入 Sotty 的设置页；之后再打开扫码页不再弹提示。在设置里允许后回到 Sotty，扫码页自己切到相机画面（系统若已结束 App，重新打开后扫码页能扫码）。
5. 扫非 Sotty 二维码（网址、Wi-Fi 码）：底部显示 "This QR code isn't a Sotty pairing code."，不崩溃、不关闭，移到 Mac 的二维码后正常配对。
6. 已配对并改过名字的 Mac，在 Mac 上 Reset Pairing 后重新扫码：弹出 Replace “<名字>”?；选 Replace 后列表里仍是一条、名字不变、能连接，确认框正文说 "Replacing removes the old pairing and keeps its name."；在配对页填了名字再扫码选 Replace，正文说 "Replacing removes the old pairing and names the Mac “<填的名字>”."，选完列表里那一条用的是填的名字；再做一次选 Add as New，列表多一条，名字是 host；选 Cancel 什么都不变，扫码页不再对这个码弹框。只换 token 不换证书时不弹框，直接更新那一条。Reset Pairing 后先不扫码，在打开的 tab 里点 Reconnect：显示 "This Mac's pairing code has changed. Scan the new code to reconnect." 和 Scan QR Code、Reconnect 两个按钮，之后不再自己发起连接；点 Scan QR Code 扫新码、选 Replace 后能连上。
7. 地址回退：让配对里的 `.local` 名字解析不了而 IP 仍可达，例如手机和 Mac 在挡组播（mDNS）但放行单播的网络、或不同子网之间；没有这种网络时，配对后在 Mac 的 系统设置 › 通用 › 共享 › 本地主机名 里临时改名。扫 Local Network 模式的码，约 3 秒内经 IP 连上；切后台再回来点 Reconnect，几乎立即连上（先试上次连通的 IP）；改回主机名后照常连接。Tailscale 模式的码照常连接。不要用关掉手机的本地网络权限来模拟：那样连局域网 IP 也会被拦。

**Tabs 列表**
8. 分组与 Mac 侧栏一致；多窗口时每组标题带 Window 编号。缩略图比例与 Mac 分屏一致，绿框跟随手机上次聚焦的 pane。
9. agent 状态（Needs Input / Running / Done / Error）与 Mac tab 条一致；主机条显示延迟和 View Only。
10. Take Control 后主机条显示 Controlling；从 Controlling 菜单 Release Control。Mac 上 Take Back Control 后变回 View Only。

**tab 内**
11. 头部和状态栏是终端背景色，没有黑色条；标题下显示目录和 "Pane i of n"。
12. chip、小地图、左右滑切换 pane，不出现空白帧；下拉头部或点小地图打开面板，面板显示标题和目录。
13. 控制时光标为实心块且字符反色；只读为空心框。powerline 状态行没有问号方块和细缝。Claude Code 启动画面的小怪物和 Mac 上一样（眼睛位置对、顶部没有黑缝、块之间对齐），每条回复前的 ⏺ 是白色实心圆点，框线、圆角框连成一体。
14. 键盘工具条：键帽一致；ctrl 后按 c 发 Ctrl-C，再按 c 是普通字符；alt+b 在 shell 里按词后退；方向键盘、`~|/`、粘贴（含多行、bracketed paste）、收起键盘。中文输入法组字正常。
15. 硬件键盘：Ctrl-C、Ctrl-R、Alt-B/F、Shift-Tab、Shift/Alt+方向键、按住方向键重复；Cmd-V 粘贴。
16. 旋转与键盘显隐后尺寸正确；切后台断开，回前台 tab 页显示 Not Connected，点 Reconnect 回到同一个 tab 和 pane。
17. 点 tab 列表里的缩略图能进入 tab；点 tab 内头部小地图能打开 pane 面板。
18. 关掉 "Use Option as Alt" 后，德语布局 Option-L 输入 @、死键能组合重音；Ctrl+Option+字母和 Option+方向键仍发到终端。
19. Mac 上切换该 tab 的焦点 pane，手机正在输入（含中文组字）的 pane 不变。

**字体**
20. Off 状态下打开有 Nerd 图标的 pane，底部出现一次 "Download Icons from Your Mac"（约 21 MB）；Not Now 后不再出现。
21. Icons Only：下载进度、取消、删除缓存；下载中断网后 Resume 从断点继续；完成后图标正确、格子尺寸不变。
22. Match Mac Font：终端字体变为 Mac 字体，Mac 上收到新的尺寸；粗体、斜体可辨认，不下载其他样式。

**新建和关闭 tab**（Mac 用带 tab 操作的 Sotty）
23. Tabs 页 + 打开 New Tab：文件夹与 Mac 侧栏的文件夹分组一致，最后一项是 Home；Mac 有多个窗口时有窗口选择。只读时按钮是 Take Control and Open，点了主机条变 Controlling，新 tab 加在 Mac 对应窗口末尾、工作目录是所选文件夹，手机直接进入它的 pane、键盘弹出；回到列表这一行带框，离开列表后框消失。
24. 文件夹分组标题右边的 + 直接在该文件夹新建。
25. 只读时左滑一行点 Close：确认框标题是 Close “<标题>”?，确认按钮是 Take Control and Close；Cancel 什么都不发生；确认后接管并关闭，Mac 上该 tab 消失、进程结束。控制时确认按钮是 Close Tab。
26. 在 tab 内 ··· › Close Tab 关掉正在看的 tab：回到列表，不显示 Not Connected，能继续进别的 tab。
27. Mac 上关掉所有终端窗口后在手机上新建：Mac 开出新窗口和 tab，手机进入新 tab；等待期间 +、分组 +、左滑 Close、Close Tab 都是灰的。
28. 手机控制时在 Mac 上 Take Back Control，随即在手机上新建或关闭 tab：提示 "Sotty couldn't get control of your Mac. Take control and try again."，主机条是 View Only，手机不会自己再接管。
29. 旧版 Mac（不发 `folders`）：没有 +、左滑没有 Close、tab 内没有 Close Tab。

## 实例控制版本升级

当前直连协议为 v2。Mac 和 iOS 必须一起更新；v1旧配对不再适用，需要在更新后的Mac停止并重新开启共享，重新粘贴导出的配对JSON。已有签名Team配置无需重设。

连接只读；Take Control获得整个实例的一个租约。Release Control、Mac收回、连接断开或租约到期会阻止后续输入。切换pane仅更换订阅，不重新申请控制；只有已显示pane会发送手机尺寸。

## 无窗口互通探针

```sh
swift run sotty-probe /private/path/pairing.json
swift run sotty-probe /private/path/pairing.json --input UNIQUE_MARKER
```

```sh
swift run sotty-probe /private/path/pairing.json --font
```

第一条只验证认证、目录和首帧；第二条会明确接管并把 marker 输入第一个可用终端，只应对专门的测试 shell 运行。`--font` 取 catalog 里第一个 roles 含 `symbols` 的字体，按块下载到临时目录、校验 SHA-256 后删除，输出 `bytes`、`chunks`、`download_ms`，不需要控制权。输出只有结果和耗时，不打印 token、证书、字体内容或终端内容。单次耗时不是性能结论。

## 首版v1验证记录（2026-10-27）

7 个 Core 测试通过，generic iOS Simulator SDK 构建通过。macOS Swift probe 使用和 iOS 相同的 TLS/Core，连接 Sotty 的真实 TLS 服务与专用 PTY：认证、目录和首帧通过；接管、文本输入、终端回显、释放确认通过；错误指纹和错误 token 都被拒绝。此轮是 loopback 功能互通，不是正式延迟测量。

尚未运行设备 UI 验收：中文输入法、系统菜单/硬件键盘粘贴、旋转和前后台操作仍需按上述步骤在真机检查。Core 粘贴测试验证语义与连续序号，不能替代 UIKit 事件验收。

## Loopback 路径采样

```sh
swift run sotty-probe /private/path/pairing.json --samples 100
```

`--samples N` 接受 1...1000，与 `--input` 互斥。一次 TLS 连接和一次接管后，顺序发送带随机运行标识的短 marker，每个 marker 前后带 CR/LF；必须在解码后的同一行找到完整 marker 才发下一个。输入序号连续，长运行期间续租，最后等释放确认。它会向专用测试终端真实输入并执行换行，不要用于正在工作的 shell。

输出 `samples`、`p50_ms`、`p95_ms`、`p99_ms`，分位数用 nearest-rank。计时从应用调用 transport.send 前到匹配 state 的解码回调入口，包含客户端排队、TLS、Host PTY 和状态发布；不包含握手、接管、释放，也不包含 UIKit 绘制。失败输出 `ok:false`，不可将部分样本当作完整结果。最多等待 300 秒。

本阶段 Swift probe 和 Host 测试宿主均为 Debug 构建。正式 loopback 对比由 Host 侧拿双编译槽测量锁、等待 loadavg1 < 8 后运行三轮，并保留每轮 JSON。仅反映本机实际路径，不代表 Wi-Fi、Tailscale 或真机触屏延迟。

## 实例控制与绘制适配验证（v2）

整合代码`73ffc8e`：15项Core/绘制测试全部通过，generic iOS Simulator SDK build成功。真实Swift TLS客户端与Mac v2宿主完成目录、状态、整实例接管、尺寸、输入回显与释放确认。Mac完整复查Rust 2,571项通过，macOS Swift 330项通过。

[绘制说明](docs/mobile-rendering.md) · [真实离屏绘制样图](docs/terminal-rendering.png)。样图采用与App相同的CoreText绘制器，13pt字体、约7.827pt列宽、19pt行高；不是手机整屏截图。手机上的IME候选、切pane取消组字、旋转与键盘切换仍需真机复测。

本轮改动保留了本地Xcode签名配置。重新构建Mac开发版和iOS App后，导出v2配对信息再连接；只更新手机不能连接仍在运行的v1 Mac服务。

## 第三方许可

| 组件 | 使用位置 | 许可 | 许可全文 |
| --- | --- | --- | --- |
| Ghostty Powerline 字形绘制（`src/font/sprite/draw/powerline.zig`，commit 765ea37） | `Sources/SottyClientCore/ThirdParty/Powerline.swift`，经 Sotty 的 Rust 移植再译为 Swift | MIT，Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors | `Sources/SottyClientCore/ThirdParty/LICENSE-ghostty` |
| Ghostty 框线、块元素、盲文绘制（`src/font/sprite/draw/box.zig`、`block.zig`、`braille.zig`、`common.zig`，commit 765ea37） | `Sources/SottyClientCore/ThirdParty/BoxDrawing.swift`、`BlockElements.swift`、`Braille.swift`，经 Sotty 的 Rust 移植再译为 Swift | MIT，Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors | `Sources/SottyClientCore/ThirdParty/LICENSE-ghostty` |

发布的 App 需要附带上表许可全文。改动处在源码里标 `Sotty:`。
