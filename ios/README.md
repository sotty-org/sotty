# Kelp iOS

原生 iOS 直连客户端的第一条完整链路：配对、TLS 认证、终端列表、独立终端视图、整实例接管、输入、尺寸更新和释放控制。项目尚未接入云中继，也不声称兼容第三方 wire 协议。

## 结构

- `Sources/KelpClientCore`：平台无关的模型/codec，以及 Apple 平台共用的 Network.framework TLS、Keychain 和 Backend 边界。
- `App`：SwiftUI 导航与 UIKit 终端绘制、输入法桥接。
- `Sources/KelpProbe`：无窗口的 macOS 互通探针，使用与 iOS 相同的 codec/TLS 实现。
- `Tests`：帧、尺寸/字形、控制代际和输入序列验证。
- `project.yml`：XcodeGen 工程来源，`scripts/generate-project.sh` 重建工程。

不依赖第三方 Swift 包。`TerminalBackend` 是 UI 与后端的能力边界；后续后端可以单独提供实现，当前只有 Kelp 直连。

## 构建和检查

需要 Xcode、Swift 和 XcodeGen。工程已生成，可直接打开 `Kelp.xcodeproj`。

```sh
./scripts/generate-project.sh
swift test
xcodebuild -project Kelp.xcodeproj -scheme Kelp -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO build
```

共享 Kelp 开发机器上，执行构建前必须按 `kelp/scripts/check/take_lock.sh` 拿共享锁，并等待 loadavg1 < 16；Swift scratch 和 Xcode DerivedData 都放进取得的 `$KELP_TARGET` 子目录。构建不启动模拟器或真实窗口。

## 手动真机验收

1. 在 Xcode 给 Kelp target 选择自己的签名 Team，安装到 iPhone。
2. 在 Mac 上显式启动 Kelp 直连共享，安全地转交该次启动导出的配对 JSON。它包含控制凭据，不贴到日志或公开文档。
3. iPhone 的 Pair with a Mac 中粘贴配对内容，Save and Connect。凭据保存在仅当前设备可用的 Keychain，输入区随后清空。
4. 点一次 Take Control 接管整个 Kelp；切换终端时控制权保留。点击终端画布唤起键盘，输入英文、中文 IME、Enter、箭头、Ctrl-C 和短粘贴（包括系统菜单 Paste 与硬件键盘 Cmd-V）。组字时应能看见未提交的文字。
5. 旋转手机，确认当前显示的终端按手机尺寸更新；未显示的 pane 保持原尺寸。Mac 上只有统一控制提示，任一窗口 Take Back Control 都收回整个实例。
6. 手机切后台，确认连接断开；回前台必须显式连接/接管，不重放未确认输入。
7. 修改配对指纹，确认不能连接。关闭 Mac 共享后，旧配对凭据失效。

本版一屏显示一个当前终端，以手机本地选择条切换；不镜像 Mac 的 pane 布局。接管不依赖当前选择，关闭当前pane也不会释放实例控制权；新建pane继承同一权限。字形起点与宽度以 Host 为准，客户端不重新推断 Unicode 列宽。首版不显示图片，不提供远程历史滚动/选择/搜索。

## 实例控制版本升级

当前直连协议为 v2。Mac 和 iOS 必须一起更新；v1旧配对不再适用，需要在更新后的Mac停止并重新开启共享，重新粘贴导出的配对JSON。已有签名Team配置无需重设。

连接只读；Take Control获得整个实例的一个租约。Release Control、Mac收回、连接断开或租约到期会阻止后续输入。切换pane仅更换订阅，不重新申请控制；只有已显示pane会发送手机尺寸。

## 无窗口互通探针

```sh
swift run kelp-probe /private/path/pairing.json
swift run kelp-probe /private/path/pairing.json --input UNIQUE_MARKER
```

第一条只验证认证、目录和首帧；第二条会明确接管并把 marker 输入第一个可用终端，只应对专门的测试 shell 运行。输出只有结果和输入到状态回显耗时，不打印 token、证书或终端内容。单次耗时不是性能结论。

## 首版v1验证记录（2026-10-27）

7 个 Core 测试通过，generic iOS Simulator SDK 构建通过。macOS Swift probe 使用和 iOS 相同的 TLS/Core，连接 Kelp 的真实 TLS 服务与专用 PTY：认证、目录和首帧通过；接管、文本输入、终端回显、释放确认通过；错误指纹和错误 token 都被拒绝。此轮是 loopback 功能互通，不是正式延迟测量。

尚未运行设备 UI 验收：中文输入法、系统菜单/硬件键盘粘贴、旋转和前后台操作仍需按上述步骤在真机检查。Core 粘贴测试验证语义与连续序号，不能替代 UIKit 事件验收。

## Loopback 路径采样

```sh
swift run kelp-probe /private/path/pairing.json --samples 100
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
| Ghostty Powerline 字形绘制（`src/font/sprite/draw/powerline.zig`，commit 765ea37） | `Sources/KelpClientCore/ThirdParty/Powerline.swift`，经 Kelp 的 Rust 移植再译为 Swift | MIT，Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors | `Sources/KelpClientCore/ThirdParty/LICENSE-ghostty` |

发布的 App 需要附带上表许可全文。改动处在源码里标 `Kelp:`。
