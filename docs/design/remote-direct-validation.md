# 直连与首版移动客户端验证记录

日期：2026-10-27。Mac代码在`dev/sotty-remote-direct`；独立客户端在`sotty-ios`的`dev/direct-client`。本阶段交付可试用的直连链路，云服务尚未创建。

## 已实现

Mac内置显式启停的TLS服务，以本地pane凭据授权CLI；每次启动创建新的证书和随机token。手机固定证书后认证，读取现有终端目录，用自己的布局展示与控制。底层是普通TCP连接，可使用LAN或用户已配置的Tailscale地址。

终端内容独立订阅，桌面不绘制时也持续发布；空闲内容不轮询，持续输出只保留各view最新待发状态。输入不等待逐键确认；尺寸与输入保持同一操作顺序。断线在网络线程撤销旧输入票据，主线程停顿也不能继续写入；新的显式接管重新建立权限。Mac控制提示增加VoiceOver按钮。

iOS提供SwiftUI导航、UIKit网格绘制和输入法桥接；TLS与协议位于独立Backend边界。凭据存Keychain，进入后台断开；重新连接重新watch/acquire，不重放输入。

## 定向验证

- 真实PTY：TLS目录、订阅、接管、连续输入、状态回显、释放及旧租约拒绝；测试不调用桌面present。
- 跨线程断连：停止主线程事件处理后，旧票据仍被网络线程撤销。
- 权限代际：断线后晚取permit仍失败；旧取消回调不影响新接管者。
- 发布唤醒：桌面wake已合并时，后续输出仍唤醒远程订阅。
- 无障碍：离屏真实pane可从Take Back Control动作恢复本地控制。
- 顺序屏障：超过8个可靠响应及writer看到空队列的情况，state均不能越过watching；迟到watching不复活已关闭view。
- Swift与真实TLS/PTY互通：目录/首帧、接管/文本回显/释放成功；错误pin/token拒绝。没有启动模拟器或用户窗口。

最初的无障碍测试夹具重复附加同一窗口导致`AlreadyAttached`失败；改为先创建离屏视图、再添加真实pane后重跑通过。这是测试夹具失败，未隐藏原记录（`/tmp/sotty-direct-targeted.log`与`/tmp/sotty-direct-targeted2.log`）。

## 完整复查基线

固定feature：`0e1875c22f755ef49386cb704aa0086f615e60d7`。
固定main：`7e5e5a8079f422b854e4393bae57a0d719bbf2ed`。
无冲突合并树：`5ccc4a04f8797a209b82a827bd780ed2c8fb7dcf`。

完整Rust检查：2,556 passed / 0 failed。依赖锁、fmt、workspace全部features的Clippy（-D warnings）、release ffi/CLI构建、许可证和snapshot_bench均通过，脚本`VERDICT ok`。日志：`/tmp/sotty-direct-review-0e1875c-rust.log`及其`.test`、`.clippy`。

首次macOS Swift全套：329 passed / 1 failed / 2 skipped，exit65。`testTheSidebarBecomesATabGroup`发现无障碍容器把滚出视野的tab也纳入范围，改变了原侧栏边界。修复为只合并可见元素，保留原测试并新增远程接管按钮覆盖范围断言。原日志保留：`/tmp/sotty-direct-review-0e1875c-swift.log`。

补充提交：`b973af2cb42889d8bf7ec386f5dc79bee99d17dd`，只改Swift实现与测试两行。main仍为上述固定版本，补充合并树：`8c1f594ef6fd0c91df681762db9b3a84c848f207`。保护脚本重跑全部Swift：330 passed / 0 failed / 2 skipped，exit0；日志`/tmp/sotty-direct-review-b973af2-swift.log`。Rust代码未变，没有无意义地重跑Rust全套。

iOS客户端：`0c3c938`的7项Core测试和generic iOS Simulator SDK构建通过；后续`a6e935f`仅扩展测量probe与README，probe Debug构建及参数边界验证通过。没有启动设备UI。

## 三轮回环测量

固定Host为上述`5ccc4a04`合并树的Debug测试宿主，Swift probe为`a6e935f` Debug。双方在同一Mac，TLS 1.3 loopback、真实PTY（raw cat）、40列×24行；主线程测试泵每1 ms推进。持有两编译槽，开始时loadavg1分别为6.49、6.49、6.13，均低于8。

每轮一个连接与一次接管，逐个发送100个短唯一标记；每个标记等待对应完整行回显，再发下一个。计时从Swift提交输入前到其TLS回调收到已解码state；包含输入编码、传输、PTY/VT和状态发布/解码，不包含握手、接管、释放或UI绘制。p50/p95/p99使用nearest-rank，无样本丢弃。

| 轮次 | 完成样本 | p50 (ms) | p95 (ms) | p99 (ms) |
| --- | ---: | ---: | ---: | ---: |
| 1 | 100 | 9.891 | 11.326 | 11.611 |
| 2 | 100 | 9.574 | 11.131 | 11.514 |
| 3 | 100 | 9.403 | 11.457 | 11.758 |

三轮均收到release确认，Host测试正常退出。原始结果：`/tmp/sotty-direct-latency-3rounds.log`；各轮Host日志：`/tmp/sotty-direct-latency-host-{1,2,3}.log`。复现入口是appcore的ignored `direct_interop_host`测试（环境变量`SOTTY_DIRECT_PAIRING`和`SOTTY_DIRECT_DONE`），配合`sotty-probe pairing.json --samples 100`。

这些数字证明此条件下端到端数据链路可测，不是release目标、手机屏幕延迟或弱网结论。8 ms发布间隔与1 ms测试泵都在测量路径内；没有基线对照，不能据此声称性能提升。

## 适用范围

当前是完整状态帧的实验v1，不含远程历史滚动、图片、鼠标和跨网络自动发现。尚未声称第三方协议兼容；Backend边界保留后续适配位置。配对和真机验收步骤见`remote-direct-wire.md`及`sotty-ios/README.md`。

自动测试和回环测量不代表真机屏幕延迟，也不证明各种终端应用的IME/粘贴体验已验收。尚需真机测试中文组字、旋转与键盘尺寸、原生菜单/硬件键盘粘贴、前后台、LAN/Tailscale和弱网。未测量大量并发视图时对桌面性能的影响，不能据此声称没有性能成本。
