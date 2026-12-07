# Sotty iOS

手机上和 Mac 里跑着的 agent CLI（Claude Code、Codex）聊天。Mac 上的 Sotty 是宿主，CLI 原样跑在它的终端里；手机不镜像终端画面，而是读 CLI 自己写的会话记录显示成聊天，发出的消息由 Mac 像键盘一样敲进那个终端。不用任何 agent SDK，不碰 CLI 的登录凭据。

## 它怎么工作

```
手机 ──TLS（证书指纹固定）── Mac 上的 Sotty ──PTY── claude / codex
  chat   ← Mac 追读 ~/.claude/projects/…/<会话>.jsonl 或 ~/.codex/sessions/…/rollout-*.jsonl，压成 user / agent / tool / done 条目
  say    → Mac 粘贴消息，等 CLI 收下后再按 Enter
  screen ← 终端当前画面的文字（会话记录里看不到的提示：信任文件夹、权限确认）
  type   → 单个按键或文字（1/2/3、方向键、Esc、Enter）
```

不需要「接管控制」：这些请求都像在 Mac 键盘上打字一样直接写进终端。

## 结构（`App/`，同步文件夹，加删文件不用改工程）

| 文件 | 内容 |
| --- | --- |
| `Pairing.swift` | 配对码（Mac 的 Share to iPhone 二维码或导出的 JSON）的校验，Keychain 里每台 Mac 一条 |
| `Link.swift` | 一条 TLS 1.3 连接：证书按配对里的 SHA-256 指纹固定，逐个地址拨号（每个 3 秒，最后一个 10 秒），有系统 HTTPS 代理时走代理（蜂窝网络下经代理回家），4 字节长度前缀的 JSON 帧 |
| `Wire.swift` | 协议 v3 用到的消息（`sotty_remote::wire`） |
| `Model.swift` | 连接、断线退避重连、15 秒保活、终端列表、每个打开的聊天 |
| `AgentsView.swift` | Mac 上的终端列表，agent 在前，状态点和 Mac tab 条一致 |
| `ChatView.swift` | 聊天：用户气泡、agent 的 Markdown、连续工具调用折叠成「N steps」；底部输入框，agent 运行中有中断键，等确认时有 Waiting for You |
| `ScreenPanel.swift` | 终端画面文字（每秒刷新）和按键条 |
| `PairView.swift` | 扫码或粘贴配对 |

不依赖第三方包。

## 构建

```sh
xcodebuild -project Sotty.xcodeproj -scheme Sotty -destination 'generic/platform=iOS Simulator' build
```

模拟器里要能用 Keychain，构建得签名（默认的 ad-hoc 即可，不要加 `CODE_SIGNING_ALLOWED=NO`）。Mac 端需要带协议 v3 的 Sotty（`hjdm-labs/sotty` 的 `max/chat` 起）；v2 的 Mac 会在 hello 时拒绝，手机提示更新 Mac。

### 签名 Team

Team 不进仓库。新建 `Config/Local.xcconfig`（已在 `.gitignore`），写一行 `DEVELOPMENT_TEAM = <你的 Team ID>`。`Config/Signing.xcconfig` 用 `#include?` 读它；不要在 Xcode 的 Signing 页改 Team，否则会写进 pbxproj。

## 已知限制

- 只有 Claude Code 和 Codex 有聊天视图；其他终端（含 agy）打开后是画面加按键。
- Codex 0.17x 起，会话记录由共享的 `codex app-server` 守护进程打开，Mac 从进程上认不出终端里的 Codex 是哪个会话：手机发出第一条消息后，Mac 在记录里找到这条消息才对上，之前显示 No Messages Yet。只在 Mac 键盘上聊过的 Codex 会话，手机上看不到历史。
- Claude Code 在第一条消息之后才写会话记录：新开的会话先显示 No Messages Yet，Mac 的终端列表每次更新时手机重新请求。
- 权限确认、信任文件夹这类提示不在会话记录里，靠 Waiting for You → 画面 → 按键处理。
- 旧版（终端镜像版）存在 Keychain 里的配对读不出，升级后要重新配对一次。
