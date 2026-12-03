# 远程会话与控制权：本地验证

2026-10-27。实现与接口见 [设计说明](../design/remote-session.md)。本阶段未接网络，不将以下结果解释为手机网络延迟或真窗口体验。

## 独立检查

独立 AI 复查员 `remote_review2` 将固定 main `fe90b1aa` 与实现 `17d2aea2` 导出为合并树 `a1f3ce8875f9d6ca1c23e8b55dfe38bc1089f498`，运行仓库完整检查脚本，包含 workspace/all-features 测试与 all-targets/all-features clippy。

- 测试 **2531 项通过、0 项失败**，测试日志无 panic/error。
- locked、fmt、release ffi/CLI、许可、snapshot_bench 均通过。
- 初次脚本 **VERDICT FAIL**：仅 `items_after_test_module`，新增 helper 放在 pane 测试模块之后。
- `47e4e50d` 只移动该 helper，无行为变化。最终合并树 `f19c8a4771b976b988dfc2421a8a0289c635d27d` 补跑 fmt 与完整 clippy，均通过；未重复整套测试。原始 FAIL 保留，不改写为原脚本全绿。

证据：[结构化检查结果](remote-session-validation/result.json)、[原始脚本摘要](remote-session-validation/checks.log)、[最终补检](remote-session-validation/supplement.log)。完整原始日志与复查报告归档的 SHA256 为 `541ee4a4d36258de60eb3d7c8948194b7c29170cd49ee06c2f4b5270b81494ef`；本地归档在 `/var/folders/78/wlnl2kj14cv802hs_xbvthqm0000gn/T/sotty-remote-session-review-_fz0vkei/evidence.tar.gz`。

本地模拟手机使用真实 Session、sotty-vt、PTY，覆盖现有 shell 接管、本地输入阻断、桌面尺寸恢复、连续操作和去重、失效连接/租约、最后视图释放、不影响桌面 damage、同步事务、焦点与按键隔离、续租竞态。离屏测试覆盖分 pane 提示和明确点击收回，以及旧 IME/按键/异步粘贴清理。PTY 层另用确定性写入模拟覆盖部分写入、取消、预算、顺序、到期和本地升级交接，并以真实子进程查询验证 resize 后输入。

静态复查发现并修复了本地输入容量/升级交接回归、替换权限对象导致可绕过额度、满队列撤销后缺少唤醒、每轮扫描整个输入队列、以及过期续租伪报成功。复查结束没有未解决阻断项。

## 本地输入开销：三轮

使用同一个 [测量程序](../../crates/sotty-appcore/examples/control_input_bench.rs)，比较基线 `2ef8610b` 与 `17d2aea2`。后续 `47e4e50d` 只移动函数位置，未改变实现。release 构建切换源码时刷新时间戳，再复制为不同二进制；SHA256、环境和逐轮结果见 [原始测量](remote-session-validation/measurements.json)。

环境：Apple M5、macOS 27.0.1、rustc 1.98.1。测量持有两个共享槽，每次前后 loadavg1 均为 7.772，低于仓库要求的 8。每个进程预热 1000 次，再连续提交 10000 次单字符本地 IME 文本；子进程 raw 模式读取输入并丢弃输出。三轮交替先后顺序。

| 提交调用耗时 | 基线 | 新实现 |
|---|---:|---:|
| p50 | 0.042 µs | 0.083 µs |
| p95 | 0.042–0.083 µs | 0.959–1.125 µs |
| p99 | 0.083–0.084 µs | 2.083–3.250 µs |

这是持续提交压力下的**本地调用/入队耗时**，包含与 PTY 线程的竞争，不等 receipt 写完。不测远端读快照、网络、编码加密、渲染、按键到屏幕延迟、CPU 总量或能耗；也不是日常打字节奏。底部数值接近时钟粒度，不把几十纳秒差异过度解释。可撤销票据增加了真实开销，不能声称零影响；本次测得 p99 增量约 2–3 微秒。是否影响实际交互仍需后续真窗口与手机链路测量。

## 尚未验证/实现

- 网络认证与加密、LAN/Tailscale/云中继、实际 iOS 接入。
- 独立内容发布唤醒、状态 diff、慢消费者调度与网络拥塞。
- 新收回按钮的 Swift/FFI 无障碍入口与真窗口验收。
- 底层尺寸 ioctl 的成功反馈；当前接口只知道调用已返回。
