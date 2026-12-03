# 扫码配对 iPhone（Mac 端）

状态：orchestrator 审过，第 14 节的问题已定（2026-10-28）。Rust 部分已实现（dev/sotty-remote-qr），Swift 面板未做。协议仍是 `remote-direct-wire.md` 的 v2，`Pairing` 加一个可选字段 `addresses`（§4.2），`version` 不变。

标注：【实测】本机跑过命令看到的；【代码】读当前分支代码确认的；【文档】Apple 文档或通行做法，没在本机验证；【推断】由前两者推出来的；【待验证】要真机或用户手动确认；【待用户定】产品决定。

## 1. 用户已定的（2026-10-27/28）

1. Sotty 菜单加 "Share to iPhone…"，打开原生面板：顶部分段控件 Local Network / Tailscale，中间二维码，旁边地址、端口、状态，底部 Reset Pairing 和 Stop。
2. 配对跨重启保留：证书（含私钥）和 token 存钥匙串；Reset Pairing 作废旧的。
3. iOS 只在 app 内扫码。二维码内容就是现有的 `Pairing` JSON。
4. 一直监听（经 orchestrator 转达）：共享开过一次以后，Sotty 每次启动都自动监听，用上次的网络和端口，直到用户点 Stop。控制权不恢复，手机重连后是 View Only。上次的网络这次没连上时先不监听，等它连上自动开始，不换到另一个网络。
5. 局域网 host 用 `.local`，连不上时退到 IP（2026-10-28）：`Pairing` 加可选的 `addresses`（§4.2）。
6. 侧栏底部加一个共享的小图标（2026-10-28），已实现，见 §6.3。

## 2. 结论一览

| 问题 | 选择 |
|---|---|
| 局域网地址 | 非隧道、非虚拟机网卡上的 RFC 1918 IPv4，全部监听；面板显示主网卡的那个 |
| 局域网 host | `<LocalHostName>.local`，`addresses` 带各候选 IP（主网卡的在前），连不上 `.local` 时手机按顺序试；取不到 LocalHostName 时 host 是主网卡 IP、不带 `addresses` |
| Tailscale 判断 | 网卡上有 `fd7a:115c:a1e0::/48` 地址；host 和 bind 用同一网卡上的 `100.64.0.0/10` IPv4。不调 tailscale CLI；没有 fd7a 时不退回只看 100.64/10 |
| bind | 只绑所选网络的具体地址，网络变了重绑；不绑 `0.0.0.0` |
| 端口 | 第一次生成身份时从 9237 起找空闲端口（最多到 9246），记进身份；以后固定，被占时报错 |
| 钥匙串 | Rust 存取（新依赖 security-framework，MIT OR Apache-2.0，在白名单里），只在 Release 用（ad-hoc 签的 Release 接受授权框）；Debug 用 state 目录里的 0600 文件；测试用内存 |
| CLI | `sotty remote start` 用同一份身份，IPC 格式不变 |
| 自动恢复 | 一直监听到 Stop（用户定）；控制权不恢复；上次的网络没连上就等，不换网络（§6） |
| 未认证连接 | TLS 加 hello 合计 5 秒；未认证的单独限额、按来源 IP 限并发和退避（§6.2）；不按子网收紧 |
| 空闲开销 | 单线程 runtime（§6.1），字体哈希推迟到第一台手机认证成功；验收线：监听无连接和不共享比，唤醒、CPU 在噪声内，线程只多 1 个，RSS 多不超过 2 MiB |
| Reset Pairing | 证书和 token 都换，端口重新找，退避表清空；连着的手机立刻断开、收回控制权 |
| 二维码 | CoreImage `CIQRCodeGenerator`，纠错 M，整数倍放大、最近邻；只在面板开着时生成 |
| ABI | 30：追加 2 个效果、4 个函数、argv_json 一个键（§10） |

## 3. 面板（Swift）

一个进程一个，普通 NSWindow（不可改大小），内容用 SwiftUI，和 Settings 窗口一样。窗口标题 "Share to iPhone"。菜单项放在应用菜单 Settings 那一组后面，自成一组，是 app 命令（没有终端窗口时也能用），由 Rust 的命令表给出；选中后 Rust 发 `OPEN_REMOTE_PANEL`。

- 分段控件 "Local Network" | "Tailscale"。没在共享时两段都不选，中间写 "Choose how your iPhone reaches this Mac."；点一段就开始在那个网络上共享。共享中点另一段是切换（重绑，身份不变，手机要重扫）。用 CLI 开的共享两段都不选，二维码下面提示 "Started from the command line."。
- 中间：在监听时显示二维码，下面 "Scan with Sotty on your iPhone."；其余时候显示 Rust 给的 message 和 detail（sentence-style），例如 "Tailscale isn't connected." / "Connect to Tailscale on this Mac. Sharing starts when it connects."，"No local network found." / "Connect this Mac to Wi-Fi or Ethernet."，"Port 9237 is in use by another app." / "Quit the other app, or reset the pairing to choose another port."，"Sotty couldn't read the pairing from the keychain."，"Waiting for keychain access."。
- 旁边：标签 "Address"、"Port"、"Status"（title-style）。Address 局域网显示 `HenrydeMacBook-Pro.local`，下一行小字主网卡 IP；Tailscale 显示 100.x。Status 的值："Stopped"、"Starting"（loading）、"Waiting for Network"（waiting）、"Not Sharing"（error）、"Waiting for iPhone"、"Connected to <设备名>"；拿着控制权的那台后面标 " (In Control)"，例如 "Connected to Henry's iPhone (In Control)"，多台时只标它（orchestrator 定）。手机没给名字时写 "an iPhone"（"Connected to an iPhone"），和侧栏图标的 tooltip 一样：它总在 "Connected to …" 这句里，不单独当标签用，按 HIG 冠词小写。
- 底部 "Reset Pairing"（有身份时可用）、"Stop"（在共享时可用；点了以后下次启动也不再监听）。Reset 先在面板上弹 sheet 确认：标题 "Reset the pairing with your iPhone?"，正文 "Your iPhone disconnects and needs to scan the new code."，按钮 "Reset" / "Cancel"（Esc 取消，回车不确认）。
- 文案（message、detail、设备名以外的）由 Rust 给的放在状态 JSON 里，Swift 原样显示；静态标签在 Swift。
- 关面板只藏二维码，不停共享。

不加 Start 按钮（2026-10-28 定）：没在共享时点一段就开始。

## 4. 环境检测和地址

### 4.1 分工

- Swift 用 SCDynamicStore 监听 `State:/Network/Interface/[^/]+/IPv4`、`.../IPv6`、`State:/Network/Global/IPv4` 和 `SCDynamicStoreKeyCreateHostNames` 的键，变化时（和启动时、面板回到前面时）调 `sotty_app_set_network`，带上 LocalHostName（`SCDynamicStoreCopyLocalHostName`）和主网卡名（Global/IPv4 的 PrimaryInterface）。Rust 拿不到这两样【推断：没有 POSIX 接口；`gethostname` 给的是 HostName，可能是 DHCP 给的名字】。
- Rust 收到后 300 ms 去抖，用 `getifaddrs`（libc 已是 appcore 的依赖【代码】）列地址，交给纯函数分类。不轮询。
- 【待验证】Tailscale 的 utun 地址出现和消失会不会改 `State:/Network/Interface/utunN/IPv4`。不会的话退一步：Swift 再加 NWPathMonitor，任何路径变化也调一次 `sotty_app_set_network`。

### 4.2 局域网

- 候选：UP 且 RUNNING、非 LOOPBACK、非 POINTOPOINT 的网卡上的 10/8、172.16/12、192.168/16 IPv4。排除名字以 `utun`、`ipsec`、`ppp`、`awdl`、`llw`、`bridge`、`vmnet`、`anpi`、`ap` 开头的（隧道、AirDrop、虚拟机和网络共享），这些手机连不到或不该开放。169.254/16 不要（没有 DHCP 时的自分配地址，换一次就变）。
- 多网卡（Wi‑Fi 和网线同时接在同一个局域网）：全部候选都监听，同一端口。手机经 mDNS 解析 `.local` 时拿到的是它所在那块网卡的地址【文档：mDNSResponder 在每个网卡上回答本网卡的地址】，只绑主网卡的话会连不上。面板显示主网卡的地址；主网卡不在候选里时显示第一个候选。
- host：`<LocalHostName>.local`（2026-10-28 定），`addresses` 带当前各候选 IPv4（主网卡的排第一，最多 4 个，和监听的地址一致）。iOS 先连 host，解析不了或连不上时按顺序试 `addresses`；两者用同一个指纹和 token。取不到（或不是合法的 DNS 标签）LocalHostName 时 host 是主网卡 IP，不带 `addresses`；Tailscale 下 host 是 100.x，不带 `addresses`。`addresses` 为空时序列化省略，旧 iOS 忽略这个键（Swift 合成的 Codable 不拒绝多余的键），`version` 不变。理由：DHCP 换 IP 后配对还能用；TLS 靠指纹固定，服务名固定 `sotty.local`【代码 server.rs】，host 写什么不影响 TLS。`.local` 的风险（`addresses` 兜住了第一条，IP 也变了时仍要重扫）：
  - 访客网络、部分公司网络和 mesh 路由器挡组播，`.local` 解析不了，用 IP 却能连。
  - 用户改了电脑名，或者局域网里重名被系统改成 `-2`，旧配对失效，要重扫。
  - `.local` 也解析出 IPv6，我们只绑 IPv4：客户端要做 Happy Eyeballs（iOS 用 NWConnection 时自带【文档】），否则先试 IPv6 失败。要告诉 iOS 那边。

### 4.3 Tailscale

- 判断已连接：某块网卡上有 `fd7a:115c:a1e0::/48` 的地址。这个前缀是 Tailscale 自己的 ULA，别家不用；`100.64.0.0/10` 是运营商 NAT 段，别的 VPN 也用（例如 Cloudflare WARP 的设备地址在 `100.96.0.0/12`【推断，未核对】），只看它会误判。
- host 和 bind：同一网卡上的 `100.64.0.0/10` IPv4。每个节点固定，重启不变。不用 MagicDNS 名：要 CLI 或 LocalAPI 才拿得到。
- 风险：tailnet 关了 IPv6（策略 `disableIPv6`）时没有 fd7a 地址，会判成没连。不退回"utun 上有 100.64/10 就算"（2026-10-28 定，会把 WARP 一类误认成 Tailscale）：提示写 "Tailscale isn't connected."，detail 是 "Connect to Tailscale on this Mac. Sharing starts when it connects. If Tailscale is on, make sure IPv6 is enabled for this tailnet."。
- 断开时关监听，状态 waiting；地址回来自动重新监听，手机重连即可，不用重扫。

### 4.4 bind 和端口

- 只绑所选网络的具体地址。和 `0.0.0.0`/`[::]` 比：后者不用重绑，但也开在 Tailscale、公司 VPN、虚拟机网卡和公网 IPv6 上（`net.inet6.ip6.v6only` 是 0【实测】，`[::]` 连 IPv4 也收）。认证靠指纹加 256 位 token，开得宽主要多了扫描、握手耗资源和 TLS 栈的暴露面，没必要。
- 地址集合变了（DHCP 换址、切 Wi‑Fi、Tailscale 断开）就重绑：sotty-remote 的 Server 改成可以增删监听地址，身份和已有连接不动。地址消失的连接靠现有的 30 秒空闲超时收掉。
- 端口：第一次生成身份时从 9237 试到 9246，找所有要绑的地址上都空闲的那个，记进身份（端口是配对的一部分）。以后固定；被占时报 "Port 9237 is in use by another app."，不悄悄换端口（换了手机反正连不上）。Reset Pairing 重新从 9237 找。Debug 和 Release 同时开时，后开的那个第一次生成身份会拿到 9238，各自记住。
- std 的 `TcpListener::bind` 在 Unix 上设 SO_REUSEADDR，别的程序占着 `0.0.0.0:9237` 时我们绑具体地址可能成功，抢走那个地址上的连接【推断，BSD 语义】。少见，记一笔，不处理。
- 刚关掉的监听要等所有持有它的 fd 都关了才真的释放。fork 出来的子进程在 exec 之前拿着父进程全部 fd 的副本，这一小段时间里重绑同一个端口会报端口被占。产品里不会发生（复查员核实）：std 的 `Command::spawn` 要等子进程 exec 成功（或失败）以后才返回，监听的 fd 带 CLOEXEC，exec 时就关了；PTY 也是在主线程 spawn 的，和重绑在同一个线程上，重绑时不会有 fork 了还没 exec 的子进程。只在测试里出现：appcore 的测试在同一进程里多线程并行，别的测试线程正好在开终端时 fork【实测：别的测试在开终端时，这组测试 20 轮里 7 轮重绑失败；这组测试不开终端时 30 轮 0 次】。测试里按网络变化的路径重试（`settle`），产品不加定时重试（会在 error 时多出唤醒）。
- 防火墙提示见 §6.2。

## 5. 身份和钥匙串

### 5.1 存什么

身份：`{"v":1,"cert":"<base64 DER>","key":"<base64 PKCS#8>","token":"<64 hex>","port":9237}`。指纹由证书算，不存。rcgen 默认有效期 1975–4096【代码：rcgen 0.14.10 的 CertificateParams::default】，长期保留不会过期。

非机密的"上次选的网络"和"退出时在不在共享"放 `state.toml`：钥匙串存储（Release）用 `[remote]` 表，文件存储（Debug）用 `[remote_debug]` 表，免得 Debug 和 Release 互相恢复；内存存储不记。放在同一个文件、分两张表，而不是 Debug 再建一个文件：用户机器上少一个文件，写入沿用 state_file 的临时文件加 rename。侧栏的写入改成先读再改，不丢掉这两张表。

### 5.2 谁来存：Rust

- Rust 在 sotty-appcore 里定义 `IdentityStore` trait，三种实现：Keychain（security-framework，generic password，service `com.hjdmlabs.sotty.remote`，account `identity`）、File、Memory。argv_json 的 `"remote_store"` 选：Release 的 Swift 传 `"keychain"`，Debug 传 `"file"`，不传（进程内测试、Rust 测试）是 `"memory"`，测试永远碰不到用户钥匙串。
- 理由：配对状态本来在 Rust；启动时自动恢复不用 Swift 来回；FFI 上不多出"读/写/删身份"三个效果和回报函数。私钥和 token 在同一个进程里，"跨 FFI"不是安全边界；token 反正要交给 Swift 画二维码。
- 代价：多一个依赖（连带 security-framework-sys、core-foundation、core-foundation-sys，都是 MIT OR Apache-2.0【待实现时用 cargo deny check licenses 核对】）。另一种做法是 Swift 用 Security.framework 存、Rust 发效果要，零新依赖，FFI 面大一些；如果 orchestrator 更看重不加依赖，可以换。
- 钥匙串调用可能卡在授权框上（SecItemCopyMatching 要等用户点完才返回【文档】），一律在后台线程做，结果经 MainMsg 回主线程，主线程不等。等待期间状态 "Waiting for keychain access."。
- 只在要用时读（打开面板选了网络、启动时 `[remote]` 记着在共享、CLI start）。Stop 过的不读，免得没在用共享也弹框。
- 读到的内容解析不了：重新生成并覆盖，记 warn（不带内容）。读被拒（用户点了 Deny，errSecAuthFailed / errSecUserCanceled）：不重新生成，报错误状态，面板给 Reset Pairing。
- CLI 进程不碰钥匙串：`sotty remote start` 经 IPC 到 app，由 app 读身份。

### 5.3 授权框风险的核实

结论：**会弹**。Debug（ad-hoc 签名）每次重编以后第一次读钥匙串都会弹 "Sotty wants to use your confidential information stored in …"；用 Personal Team 证书签的 Release 重编、重装都不弹。所以 Debug 不用钥匙串。

依据：

1. 【实测】三个 worktree 的 Debug Sotty.app 都是 `Signature=adhoc`，designated requirement 是 `cdhash H"…"`，三个值各不相同（remote-direct `aefe66ca…`、remote-tabs `c2257c3d…`、shortcuts-design `ccb0ee0b…`）。`/Applications/Sotty.app` 的是 `identifier "com.hjdmlabs.sotty" and anchor apple generic and certificate leaf[subject.CN] = "Apple Development: … (QC9U3F6X28)" and certificate 1[…] /* exists */`，和证书绑定，不随重编变。
2. 【实测】在 scratchpad 里新建一个临时钥匙串（`security create-keychain`，先后核对过用户的钥匙串搜索列表没变，用完 `delete-keychain` 删掉；没碰登录钥匙串，没有弹框），用 `security add-generic-password -T <app>` 分别以 Debug 和 Release 的 Sotty.app 为受信应用加条目，`security dump-keychain -a` 看到 decrypt 那条 ACL 里记的就是上面的 designated requirement：Debug 是 `requirement: cdhash H"c2257c3d…"`，Release 是那串证书条件。
3. 【推断】由 1、2：ad-hoc 重编以后 cdhash 变了，新的 Sotty 不满足 ACL 里的条件，系统要问用户；点 "Always Allow" 只把这一次的 cdhash 加进去，下次重编又问。签名的 Release 满足原条件，不问。macOS 10.12 以后还有按 team ID 或 cdhash 分的 partition list，结论相同【文档】。
4. 【文档】不用传统钥匙串、改用 data protection keychain（`kSecUseDataProtectionKeychain`）可以按 access group 而不是代码签名判断，但要 `keychain-access-groups` 或 application-identifier 权限，需要描述文件；ad-hoc 签名拿不到，Sotty 现在也没有 entitlements 文件【代码：macos/ 下没有 .entitlements】。第一版不走这条。
5. 【待验证】真的弹框这一步没在本机触发过（不能弹窗、不能写登录钥匙串）。手动清单 M7 请用户确认一次。

避免的办法和剩下的风险：

- Debug：File 存储，`<state_dir>/remote-debug.json`，0600，目录检查沿用 state_file 的"别人能改的目录不读不写"。私钥落盘只在开发构建，和现在 CLI 的 0600 配对文件同一级别。
- Release 用证书签：不弹。证书续期后 CN 不变，条件仍满足【推断】。
- Release 不带 `SOTTY_SIGN_IDENTITY`（ad-hoc）：每次重装后第一次读会弹，要输登录密码。接受（2026-10-28 定，正式发布都是签名的），不改用文件。
- 钥匙串锁着（很少见，登录钥匙串登录时就解锁）：读时系统要密码，同样走后台线程。

## 6. 一直监听（用户定）

- `[remote]` 记 `sharing = true`、`network`（lan / tailscale）。在面板上开始共享、切换网络时写，Stop 时写 `sharing = false`；不在退出时写，崩溃后也按最后的状态。端口在身份里，不另记。
- 启动时 `sharing = true`：后台读身份，按上次的网络和端口监听，不等面板打开。CLI 开的（custom）不记、不恢复。
- 控制权不恢复：租约本来只在连接里，重启后没有任何租约【代码：wire 文档"不能恢复旧lease"】。手机重连后是 View Only，要 Take Control 才能输入。
- 上次的网络这次没连上（Tailscale 没开、没有局域网）：phase 是 waiting，不监听，不换到另一个网络；SCDynamicStore 报地址出现后自动开始。监听中网络断了也一样回到 waiting。
- 一直监听时用户要能看见正在共享：侧栏底部有共享图标（§6.3）。

### 6.1 空闲开销和测量计划

改动前【代码】：`Server::start` 起一个 `sotty-remote` 线程跑 `block_on`，加上 `worker_threads(2)` 的多线程 tokio runtime（server.rs:285），共 3 个线程，blocking 池按需起。`direct_tick` 在 `peers` 为空时直接返回，不跑每秒一次的 catalog（session/remote_direct.rs:440）。`start_remote_direct` 一开始共享就在后台算字体哈希。

【推断】没有连接时 `serve` 只在 `accept` 和 stop 信号上等，没有定时器，tokio 的 worker 应该都停在 park 里，唤醒接近 0；要测。一直监听以后，字体哈希会变成每次启动都算一遍（几 MB 到几十 MB 的读和 SHA-256），这一项是确定的启动开销。

改动提议：

- 字体哈希推迟到第一台手机认证成功以后再开始（手机通常连上以后才请求字体，catalog 里没算完的先不列，现有协议允许）。
- runtime 改成 `current_thread`，跑在 `sotty-remote` 线程上：空闲时 1 个线程。担心的是单线程让大 state 的写和读按键互相等。【代码】一个连接的读和写本来就在同一个 task 里（`connection` 用一个 `select!` 同时等 `read_requests` 和 `write_responses`），多线程 runtime 也不会让同一个连接的读写并行；state 从终端取快照在 appcore 的 view worker 线程里做，tokio 线程只做 JSON 编码、TLS 加密和写；字体读文件在 blocking 池。多线程只在多台手机同时连着时让不同连接并行。所以改成单线程，测量见实现报告。

测量（离屏，不开真实窗口；按 cpu-probe 的做法跳过第一个窗口期、同显示状态比较，跑 3 轮以上，单轮的只报【待验证】）：

| 项 | 条件 | 怎么测 |
|---|---|---|
| 唤醒次数 | 不共享 / 监听无连接 / 1 台手机连着不看 pane / 连着 watch 一个空闲 pane | `top -l` 的 IDLEW 或 `powermetrics --show-process-wakeups`（要 sudo，交给用户跑）；按线程看用 `spindump` 采样 30 s |
| 线程数 | 同上 | `ps -M -p <pid>` 计数 |
| RSS / footprint | 同上，每档等 20 s 稳定（footprint 释放慢） | `footprint -p`、`vmmap --summary` |
| CPU | 同上，各 60 s | `ps -o time` 前后差，或 `top -l` |
| catalog 每秒开销 | 1 台手机连着，10 / 50 / 200 个 pane | appcore 里给 catalog 的构建、比较、编码各计时（测量用 feature，不进默认构建），取 p50/p99；同时看主线程每秒多花多少 |
| 启动开销 | `sharing = true` 启动 vs 关着 | 启动到第一帧的时间；字体哈希推迟前后各测 |

验收线（2026-10-28 定）：监听无连接时和不共享相比，唤醒、CPU 在噪声内，线程只多 1 个，RSS 多不超过 2 MiB。

实现后（`current_thread` runtime，字体哈希推迟到第一台手机认证后）：

- 【实测】离屏、只量 sotty-remote 的服务端（`server/tests.rs` 的 `idle_listening_cost`，debug 构建，测试进程里只有它；显示器醒着），不共享和监听 127.0.0.1 无连接交替 3 轮，每段先等 5 s 再用 `top -l 2 -s 30` 量 30 s：线程 2 → 3（每轮都是只多 `sotty-remote` 一个）；CPU 每段都是 0.0%；空闲唤醒（top 的 IDLEW，累计值）整个 3.5 分钟一共 2 次，第 1 轮监听那段 1 次，之后各段 0 次；RSS 不共享 4976/5888/5936 KiB、监听 5776/5952/5520 KiB，差 +800/+64/−416 KiB，在噪声里，没超过 2 MiB。
- 没量的：整个 Sotty.app 里的同样对比（要开真窗口）、`powermetrics` 的唤醒（要 sudo）、catalog 每秒开销、启动开销。前两项是手动 M11；后两项只在有手机连着时、或者启动时发生，这次没做。
- 【代码】Session 一侧空闲时不加线程：读写身份的线程（钥匙串、文件）做完就退出；`direct_tick` 没有手机时直接返回；`share_deadline` 只在网络变化的 300 ms 去抖期间有值。

### 6.2 暴露面

一直监听意味着在公共 Wi‑Fi 上也开着端口（Local Network 模式）。认证本身【代码】：token 是 ring `SystemRandom` 的 32 字节（256 位），比较用 `subtle` 的常数时间比较；只接 TLS 1.3；客户端先校验指纹，再发 token。猜 token 不可行，限速不是为了防猜，是为了防占满连接和耗 CPU。

现状的缺口【代码 server.rs】：

- 连接名额 16 个，在 `accept` 时就占上，认证前和认证后共用；满了以后新连接接了就关。
- TLS 握手和读 hello 各有一个 5 秒超时，未认证连接最长占 10 秒。
- 没有按来源限并发，也没有失败后的退避。同一局域网里的人开 16 个半截连接、每 10 秒重开一次，就能让手机一直连不上；每次握手还要 Sotty 做一次签名运算。

提议：

- TLS 握手加 hello 合计 5 秒（一个超时包住两步）。
- 未认证连接单独限额：最多 8 个，同一来源 IP 最多 2 个；认证成功后才占 16 个里的名额。超额的接了就关，不做 TLS。
- 明确的认证失败按来源 IP 退避：TLS 没握成（包括手机校验指纹后拒绝我们的证书）、hello 不对、token 或版本不对。第一次 1 秒，之后翻倍到 60 秒，10 分钟没失败清零；退避期间接了就关。认证成功清掉这个 IP 的记录。表最多 256 个 IP，满了丢最久没失败的。Reset 时清空退避表（2026-10-28 定）：Reset 换新的 Server，表随旧的一起丢掉。认证失败以外的关闭（16 个名额满了）不算失败。
- TLS 加 hello 超时**不算失败**（2026-10-28 orchestrator 定）。理由：慢网络（蜂窝经 Tailscale、信号差的 Wi‑Fi）上合法的手机会超时，算失败的话它下次重连先被退避挡掉，越慢越连不上；占着连接不放这种攻击已经由未认证的限额兜着（总共 8 个、同一 IP 2 个），超时也照样让出名额。Reset 以后旧手机重连时指纹对不上、拒绝我们的证书，算失败；iOS 那边改成收到证书不匹配就不再自动重试，所以旧手机不会一直把它那个 IP 的退避推高【待验证：要 iOS 实现以后真机看】。
- 只记失败次数，每分钟最多一条 warn，不记 IP 以外的内容。一分钟里压下的次数，到一分钟时由一个一次性的定时补写（只在有压下的失败时才有这个定时，空闲不多唤醒）；补写之前下一次失败正好过了一分钟、自己写了，补写就不再写；停的时候（Stop、Reset、退出）把还压着的写出来。
- bind：只绑所选网络的具体地址（§4.4），不绑 `0.0.0.0`。公共 Wi‑Fi 上这和 `0.0.0.0` 一样暴露在那个网络上，区别是不顺带开在 VPN、虚拟机网卡和公网 IPv6 上。
- 防火墙：macOS 应用防火墙打开时，第一次在非回环地址上监听会弹 "Do you want the application "Sotty.app" to accept incoming network connections?"【文档】。用证书签名的 Release 允许一次以后按签名记住【推断】；ad-hoc 签名的 Debug 每次重编 cdhash 都变（§5.3 实测），【推断】每次重编后第一次监听都会再弹，一直监听时就是每次启动 Debug 都弹。本机防火墙现在是关的【实测：socketfilterfw --getglobalstate】，没法离线确认，列为手动 M10。Debug 的进程内测试只绑 127.0.0.1，【推断】回环不触发提示。
- 不按子网收紧（2026-10-28 定）：拿不到 SSID，子网是弱判断，家里和咖啡馆都可能是 192.168.1.0/24。靠上面的限额和退避。
### 6.3 侧栏底部的共享图标（用户定，已实现）

- 在角落（`Chrome::corner`：侧栏展开时是底部 footer，tab 在上方时是 tab 栏右端；侧栏折叠时没有）里，和重启按钮一行。共享图标在最右，重启按钮在它左边：图标可能一直开着，重启按钮出现、消失不挪动它。Rust 画（`Icon::Phone`，竖着的圆角矩形轮廓加一道细的 home 横线，线宽、尺寸和别的图标一样）。
- 样子按 phase：off 不显示；loading、listening 没有手机时用 `text_dim`（悬停时 `text`，和重启按钮一样）；有手机连着时 `accent`；waiting 用 `status_blocked`、error 用 `status_error`（tab 状态里表示"在等""出错"的颜色，不新加颜色）。
- tooltip（也是 VoiceOver 的 help）："Starting to share with iPhone."、"Sharing with iPhone. No iPhone is connected."、"Connected to <设备名>."（多台按面板的写法列出）、"Waiting for Tailscale."、"Waiting for a local network."、"Not sharing with iPhone. <面板上那句原因>"。设备名只显示，不进日志和 Debug。
- 点击、VoiceOver 的 Press：发 `OPEN_REMOTE_PANEL`（和菜单一样）。无障碍种类 `SOTTY_A11Y_ITEM_SHARE`（7），label "Share to iPhone"，排在重启按钮后面；ABI 30 还没离开这个分支，追加时不升版本号。
- 重画：每轮 tick 比一次图标的样子，变了才要帧；出现、消失时角落变了，走已有的重排。tab 栏缓存的 key 带着样子。没有变化时不要帧（离屏测试：开始共享以后连转 5 轮都不要帧）。
- 面板的 `devices[].control` 改成按现在谁拿着控制权算（和清单的 `mine` 同一个判断）。原来读手机的 `lease`，只有手机发 Release 才清：Mac 上收回控制权以后还报 true【实测：测试先失败后通过】。

## 7. Reset Pairing

- 证书和 token 都换，端口重新找。只换 token 已经能挡住旧手机，但手机反正要重扫，一起换没有额外代价，还能应对钥匙串内容外泄。
- 连着的手机：先走现有 `stop_remote_direct` 的路径（关全部连接、撤销输入代际、收回控制权），再用新身份监听。旧手机重连时指纹对不上，在发 token 之前就断开【代码：wire 文档要求指纹不匹配不发 token】，iOS 那边应提示重新配对。
- 写新身份是覆盖旧条目（SecItemUpdate，不存在时 SecItemAdd），在后台线程；写失败时新身份只在内存里用到这次退出，面板报 "Sotty couldn't save the pairing to the keychain."。
- 没在共享时也能 Reset：只换身份，不监听。

## 8. 二维码

- 内容：`serde_json::to_string(&Pairing)`（紧凑格式）的原始字节，Rust 生成，Swift 不重新序列化。iOS 按 `version` 字段认，和 CLI 写的文件同一结构（CLI 是 pretty 格式，不带 `addresses`，iOS 两种都要能解析）。长度【实测：Rust 测试按这几种输入序列化后量的，见 sotty-remote 的 `pairing_lengths`】：Tailscale `100.101.102.103` 206 字节；没有 LocalHostName、host 是 `192.168.1.20` 203；`HenrydeMacBook-Pro.local` 带 1 个 IP 244、2 个 259、3 个最长的 IP 281；63 字符的主机名带 4 个最长的 IP 346。
- `CIQRCodeGenerator`，`inputCorrectionLevel` 设 "M"。拍 Retina 屏有反光和摩尔纹，L 太紧；按 ISO 18004 字节模式容量，244 字节在 M 下是 version 11（61×61 模块），259–287 是 version 12（65×65），346 是 version 14（73×73）【推断，按记忆中的容量表；Swift 测试解码时核对】。
- 尺寸：显示 240 pt 见方。模块数乘整数倍放大到不小于 240 pt × backingScaleFactor，用最近邻（`samplingNearest`），四周留至少 4 个模块的白边（【待验证】生成器自带的边距有多宽）。深色模式也是白底黑码。
- 面板关了就丢掉 CIImage 和 pairing 字符串；之后 Rust 不再在状态里给 pairing。
- token 不进日志和 Debug：`Pairing` 的 Debug 已打码【代码】，保持；新的身份和状态类型同样手写 Debug，只出阶段、网络、端口；Swift 不打印状态 JSON。
- 可选：面板设 `sharingType = .none`，截屏和屏幕共享里看不到二维码。【待验证】macOS 15 起 ScreenCaptureKit 是否还认这个设置。

## 9. 状态机（Rust）

`desired: Option<Network>`（lan / tailscale / custom）加 `phase`：

- off：不监听。
- loading：后台读身份中。
- waiting：要共享，但所选网络没有地址（Tailscale 没连、没有局域网）。不监听，不换网络；地址出现自动转 listening。
- listening：在监听，有地址集合。
- error：端口被占、钥匙串被拒、bind 全失败。端口被占时网络变化也重试一次绑定。

事件：选网络（off → loading → listening/waiting；listening 间切换只重绑，写 `[remote] network`）、Stop（→ off，desired 清空，写 `sharing = false`）、Reset、网络变化（重算地址，有变才重绑）、身份读完、CLI start/stop、启动时 `sharing = true`（→ loading，网络取记下的）。手机连上、断开、拿到控制权只改 devices，不改 phase；重启后 devices 为空，没有租约。

## 10. sotty.h 草案（ABI 30）

main 的 ABI 29 是可配置的快捷键（效果 SHORTCUTS_CHANGED = 48）。这个分支原来的 29（remote-direct 的 TAKE_CONTROL）和扫码配对合并时一起算作 ABI 30，排在 main 的 29 后面；效果号顺延到 49、50，无障碍种类 6、7 没有冲突，不变。只追加。

```c
/* argv_json 新键（ABI 30）：
 *   "remote_store": "keychain" | "file" | "memory"
 *       共享给 iPhone 的配对身份存在哪里。Release 传 "keychain"（钥匙串，service
 *       com.hjdmlabs.sotty.remote），Debug 传 "file"（<state_dir>/remote-debug.json，0600）；省略、
 *       null、不认识的值是 "memory"：不保存，退出就丢（测试用，不碰用户的钥匙串和文件）。 */

/* 效果（接在 SHORTCUTS_CHANGED = 48 后面） */
    /* app：打开或提到前面 Share to iPhone 面板。面板开出来以后调 sotty_remote_open。 */
    SOTTY_EFFECT_OPEN_REMOTE_PANEL = 49,
    /* app：面板的状态变了。data.string 是整窗状态，格式同 sotty_remote_open 的返回；只在
     * sotty_remote_open 之后、sotty_remote_close 之前发，同一次 tick 里合并成一次。可能带配对 token，
     * 不要写进日志。 */
    SOTTY_EFFECT_REMOTE_STATE = 50,

/* ---- 共享给 iPhone（ABI 30，docs/design/remote-qr-pairing.md） -------------------------- */

/*
 * 面板开了（或再次到前面）：返回整窗状态，UTF-8 JSON，用完 sotty_string_free。
 * {
 *   "network": null | "lan" | "tailscale" | "custom",   正在用的网络；没在共享时 null
 *   "phase": "off" | "loading" | "waiting" | "listening" | "error",
 *   "message": null | "Tailscale isn't connected.",       sentence-style，原样显示
 *   "detail": null | "…",
 *   "host": null | "HenrydeMacBook-Pro.local",
 *   "address": null | "192.168.1.20",                    主网卡（或 Tailscale）的 IP，显示用
 *   "port": null | 9237,
 *   "available": {"lan": true, "tailscale": false},
 *   "devices": [{"name": "…", "control": true}],          设备名是手机给的，不要写进日志
 *   "can_reset": true,
 *   "pairing": null | "<紧凑的 Pairing JSON>"            只在 listening 时有；二维码的内容，原样编码
 * }
 * 主线程；不能在同步回调里调，效果回调里可以。
 */
sotty_string_s sotty_remote_open(sotty_app_t app);

/*
 * 面板上的操作，以 \0 结尾的 JSON，只在调用期间有效：
 *   {"action": "select", "network": "lan" | "tailscale"}   开始，或切换网络
 *   {"action": "stop"}
 *   {"action": "reset"}                                     Swift 已经确认过
 *   {"action": "refresh"}                                   面板回到前面
 * 返回新的整窗状态（同 sotty_remote_open），之后的异步变化走 REMOTE_STATE。没有 sotty_remote_open
 * 过、json 不对时返回 {NULL, 0}，记 debug（不记原文）。
 */
sotty_string_s sotty_remote_event(sotty_app_t app, const char *json);

/* 面板关了：不再发 REMOTE_STATE，状态里不再给 pairing。不停共享。 */
void sotty_remote_close(sotty_app_t app);

/*
 * 网络环境（ABI 30）。启动时在 sotty_app_start 之前调一次（sotty_app_start 先用上排着的，再恢复
 * 共享），之后 SCDynamicStore 报变化时调。
 * json 以 \0 结尾：{"local_host_name": "HenrydeMacBook-Pro" | null, "primary_interface": "en0" | null}
 * 地址由 Rust 自己用 getifaddrs 列。只往队列里发消息，任何回调里都可以调。
 */
void sotty_app_set_network(sotty_app_t app, const char *json);
```

菜单：`sotty_app_menu_spec` 的 `app_items` 里多一项 command "Share to iPhone…"（新命令号），JSON 格式不变。

实现时和草案的差别（以 sotty.h 为准）：`sotty_app_set_network` 只往队列里发消息，`sotty_app_start` 末尾恢复共享时这条消息还没处理；所以 start 先把队列里的网络消息当场取出来、用上最后一份，别的消息按原来的顺序留到下一轮（取舍见实现报告：比"等第一份网络信息到了再恢复"少一个永远等不到的情况，不加定时）。状态里多了 `can_stop`（Stop 能不能点）；phase 是 listening 时 `message` 不是 null 表示提醒（例如身份没存进钥匙串），显示在二维码下面，不是错误。菜单项前面有分隔线：`app_items` 现在会出现 separator 项。

Rust 侧：`sotty_effect_s` 的 union 不加成员（两个新效果都用 `string` 或不带数据）；abi.rs 的布局测试加两个效果号。sotty-ffi 的 `sotty_remote_*` 只把 JSON 转给 appcore 的 RemoteShare 模块。

## 11. IPC 和 CLI

- `remote.share` 的格式不变（Start{bind, host}、Stop）。行为变：Start 用同一份持久身份（没有就生成），network 记成 custom，不参与自动恢复；回复等身份读完、监听成功以后才发。CLI 的 3 秒超时可能撞上钥匙串授权框：回复发不出去时停掉共享【代码 share_apply；测试 `a_command_line_share_stops_when_its_reply_cannot_be_sent`】，安全上没问题，CLI 报 "Sotty did not respond…"，用户点完授权再跑一次即可。
- CLI 导出的配对文件一直有效到 Reset Pairing（持久身份）。wire 文档"本地试用"提醒导入手机以后删掉它，`sotty remote start` 写完文件也打一行：`The pairing stays valid until you reset it in Sotty, so delete this file after importing it on your iPhone.`
- 面板在共享时 CLI start 照旧报 "remote sharing is already running"；CLI stop 和面板 Stop 一样。
- wire 文档"本地试用"里"下次启动生成新的证书和token，需要重新导入"的说法实现时改掉。
- 不加 `sotty remote reset`：Reset 在面板里。需要的话以后再加 RemoteShare::Reset。
- CLI 用同一份持久身份（2026-10-28 定）：面板和 CLI 一套身份，不会混。端口按 CLI 给的 `--bind`，不用身份里记的。

## 12. sotty-remote 的改动（实现时）

实现后的接口（和上面草案的差别：`start` 不带地址，先起服务端，再 `set_listeners`）：

- `Identity::generate()` / `Identity::from_parts(cert_der, key_pkcs8, token)`，`fingerprint()`；Debug 打码。
- `Server::start(&Identity, sink)` 不监听；`ServerHandle::set_listeners(&[SocketAddr]) -> Vec<(SocketAddr, io::Result<SocketAddr>)>`（去重；移除的等它关掉再返回，最多 1 s）；`local_addrs()`；`pairing(host)` 的端口取第一个监听。
- 加载时校验私钥和证书配对，不配对按"解析不了"处理。
- 未认证限额、合计超时、按 IP 退避（§6.2）；runtime 改 `current_thread`（§6.1，按测量定）。
- appcore：字体哈希从"开始共享"挪到"第一台手机认证成功"。

## 13. 测试

自动（不弹窗口、不注入键鼠、不碰用户钥匙串）：

- 地址分类（纯函数，喂假的网卡列表）：RFC 1918 和排除的网卡名、169.254、多网卡全选、主网卡排序；fd7a 判 Tailscale，只有 100.64/10 不判；Tailscale 的 IPv4 取同一网卡；host 选 `.local`，没有 LocalHostName 时退回 IP。
- 身份存储：Memory、File 往返；File 是 0600，目录别人能改时不读写；内容坏了重新生成；"被拒"（假存储返回）不重新生成、报 error；所有新类型的 Debug 里没有 token 和私钥。
- 状态机（Session 测试，Memory 存储，绑 127.0.0.1 当"局域网地址"，网络环境用假的输入）：选网络 → listening；地址消失 → waiting，回来 → listening 且指纹不变；切网络重绑；端口被占（测试里先占住）→ 第一次生成取下一个、已记住的报 error；Stop 写 `sharing = false`；Reset 后旧连接被关、指纹和 token 变、旧 token 连不上；`sharing = true` 启动后按记下的网络和端口监听、custom 不恢复；记下的是 tailscale 而只有局域网地址时停在 waiting、不绑局域网地址；重启后重连的手机没有控制权，输入被拒；面板关着时不发 REMOTE_STATE、状态里没有 pairing；字体哈希在第一台手机认证前不开始。
- sotty-remote：多地址监听；`set_listeners` 增删不断已有连接；用持久身份启动后指纹等于身份证书的哈希；未认证限额（第 9 个未认证连接、同 IP 第 3 个被关）、TLS 加 hello 合计 5 秒超时（用 tokio 的暂停时钟，不真等；4.9 秒能过、5.5 秒不能）、超时不记失败而拒绝记、失败退避的翻倍和 10 分钟清零、退避表上限 256；认证成功的连接不受退避影响，认证成功当下让出未认证名额、清掉失败记录，认证以后才占 16 个名额；压下的失败日志到时补写。数值在测试里写死，不引用常量。
- FFI：abi.rs 布局和常量测试；`sotty_remote_open` 在 memory 存储下的 JSON。
- 共享图标（§6.3）：图标的形状（离屏渲染、参考图）；角落里两个按钮的位置、命中、tooltip；每种样子画出来的颜色；各 phase 的样子和 tooltip；状态不变时不要帧，只换样子时下一帧就是新颜色；点击和 VoiceOver 的 Press 发 OPEN_REMOTE_PANEL；真手机连上、断开时样子和 tooltip 跟着变。
- Swift（xctest，不建窗口或只建不显示的 view）：二维码生成后用 `CIDetector(ofType: CIDetectorTypeQRCode)` 解回来，和输入字节相等；放大倍数是整数、白边够宽；状态 JSON 到界面模型的映射（哪种 phase 显示什么、按钮能不能用）。
- Keychain 实现本身不进自动测试。

手动（攒进手动验证批，交给用户）：

- M1 Release（证书签名）：打开面板，选 Local Network，iPhone 扫码连上，Take Control 输入。
- M2 选 Tailscale：没连时显示 "Tailscale isn't connected."；连上后自动出二维码；手机走蜂窝网络经 Tailscale 连上。
- M3 退出 Sotty（在共享），重开：不开面板就在监听，手机不用重扫，连上后是 View Only；全程没有钥匙串框。Stop 后重开不监听。
- M3b 上次选 Tailscale，关掉 Tailscale 再开 Sotty：不监听、面板显示 "Tailscale isn't connected."，局域网上连不上；打开 Tailscale 后自动开始。
- M4 换 Wi‑Fi 或续租换 IP：手机重连成功（`.local`）。
- M4b `.local` 解析不了的网络（访客 Wi‑Fi、或手机上临时关掉 mDNS 不方便时，用改过电脑名的旧配对）：手机按 `addresses` 里的 IP 连上。这一条要 iOS 那边实现了回退才能测。
- M4c 手机连着时关掉 Wi‑Fi 再打开：面板先显示 "No local network found."，地址回来后自动监听，手机重连成功、指纹不变。
- M5 Reset Pairing，手机连着：手机立刻断开、旧配对连不上、新二维码能连。
- M6 先在终端里 `nc -l 9237`，再全新配对：端口是 9238；关掉 nc、Reset 后回到 9237。
- M7 钥匙串授权框（核实 §5.3 的推断）：Release 不带 SOTTY_SIGN_IDENTITY 装一次，开共享（第一次写入，不应弹）；重编再装，开面板选网络，应弹 "wants to use your confidential information"。点 Deny 时面板显示错误、不崩。
- M8 Debug：多次重编，从不弹钥匙串框；`remote-debug.json` 是 0600。
- M9 关面板后二维码不再显示；VoiceOver 读得出分段控件、地址、状态和按钮。
- M10 打开系统防火墙（系统设置 › 网络 › 防火墙），分别启动签名的 Release 和重编过的 Debug，看是否弹入站连接提示、Release 允许一次后是否还弹（核实 §6.2 的推断）。
- M11 §6.1 里要 sudo 的 `powermetrics` 那一项。
- M12 共享图标（§6.3）：侧栏展开、tab 在上方时各看一次，图标在角落最右；开始共享出现、Stop 消失；手机连上变强调色、断开变回灰；关掉网络变"在等"的颜色；悬停的 tooltip 按状态说；点它打开面板；侧栏折叠时没有；VoiceOver 读 "Share to iPhone" 和 help，按下打开面板。手机拿到控制权时面板 Status 带 "(In Control)"，Mac 上收回后去掉。

## 14. 已定（2026-10-28，orchestrator 和用户）

1. 局域网 host 用 `.local`，连不上时退到 IP（用户定）：`Pairing` 加可选的 `addresses`（§4.2）。
2. 侧栏底部的共享图标（用户定）：已实现，见 §6.3。
3. 钥匙串由 Rust 存取，加 security-framework（§5.2）。
4. CLI 用同一份持久身份（§11）。
5. Tailscale 没有 fd7a 地址时不退回 100.64/10，detail 加 IPv6 的提示（§4.3）。
6. Release ad-hoc 时接受钥匙串授权框（§5.3）。
7. 不加 Start 按钮，点分段就开始（§3）。
8. Reset Pairing 时清空退避表（§6.2）。
9. 不按子网收紧（§6.2）。
10. 验收线按 §6.1：监听无连接和不共享比，唤醒、CPU 在噪声内，线程只多 1 个，RSS 多不超过 2 MiB。
11. 面板 `sharingType = .none` 是 Swift 的事，保留在 §8。
