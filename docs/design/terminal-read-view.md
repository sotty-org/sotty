# 独立终端视图读取

本轮仅增加 `sotty_vt::Terminal::read_view`，不接网络、不修改 PTY 行列数，也不接入产品 UI。实现分支 `dev/sotty-read-view`，起点 `9093759d`。

## 边界

终端会话和解析后的存储仍然只有一份。桌面继续使用原有的 `TerminalCore::snapshot`，独立读取者持有自己的输出缓冲和滚动位置。新增接口放在 sotty-vt，不扩大跨 crate 的 TerminalCore trait；宿主接入和输入控制权仲裁另做一轮。

```rust
use sotty_core::RenderSnapshot;
use sotty_vt::{ViewRead, ViewRequest, ViewStart};

let request = ViewRequest { start: ViewStart::Live, rows: 24 };
let mut output = RenderSnapshot::default(); // 实际使用时跨次复用
match terminal.read_view(request, &mut output) {
    ViewRead::Ready => { /* 释放终端锁后比较、编码、发送 */ }
    ViewRead::Held => { /* 等同步更新提交或宿主 tick 超时后重新读 */ }
}
```

- `Live` 让视图底部跟随终端最新一行，不跟随桌面的滚动位置。高度小于 PTY 高度时读取最下面的几行，不保证光标在范围内；需要看上方内容时请求指定顶行。
- `Row(u64)` 指定当前屏幕的稳定顶行号。超出保留范围时夹取，实际范围由输出的 `viewport.top` 和 `rows_count` 给出。屏幕切换、reflow 或清空历史后，宿主应重置对应视图锚点；本接口不提供跨布局版本的锚点映射。
- 列宽使用实际终端列宽，高度夹取到 `1..=PTY 行数`。这是读取裁剪，不是另外重排一份终端内容。大段历史分屏读取。
- `viewport.history` 表示这个视图的最大滚动偏移。短视图也能滚动查看活动区上方的行，所以此值可能大于实际 scrollback 行数；始终有 `display_offset <= history`。
- 每次 Ready 输出完整范围并标记 full，`source` 置零，避免误作为桌面的增量基线。这里复用 RenderSnapshot 的内容容器，不复用其单消费者增量协议。消费者在解锁后比较变化行，不应把本地的 full 标记等同于网络必须发送全量。
- 文字、光标、图片摆放使用同一个请求范围。视图外光标不可见，跨越顶部的图片可以有负 row。图片物理像素尺寸仍属于宿主终端的 cell 尺寸，客户端应按自己的渲染比例处理。
- 选区属于各设备自己的视图，输出 selection 为 None；读取不会移动或清除桌面的选区。
- 同步更新期间返回 Held，除 sync_held 外不写输出。此时输出可能是旧范围甚至其他终端的内容，不能把它作为本次请求成功的结果。新读者等待首个完整提交；宿主仍负责调用 tick 推进超时。

## 对现有路径的影响

没有增加 Terminal/State 的字段、写入时的版本维护、事件广播、后台线程或轮询。read_view 使用 `&self`，不清除 DIRTY、不推进桌面快照序号、不移动视口，不把压缩历史解成常驻页。

已有图片位置和光标元数据计算改为接受明确的范围，桌面包装函数传入原有桌面范围。没有改动 VT 解析、存储写入或桌面增量判断；这部分共用代码仍需完整回归和前后性能对照。

远程读取本身有成本：可见格子转换、压缩历史页临时解压、图片摆放扫描及输出缓冲的分配。读取范围上限不等于固定耗时上限：一个压缩页可能超过一屏，图像扫描也受摆放数量影响。调用方应合并过时的读取请求、限制历史请求频率；编码和发送不在终端锁内进行。本轮不实现行版本缓存，也不承诺连接手机后零开销。

## 验证

回归测试位于 `terminal/read_view/tests.rs`，覆盖双读者不干扰桌面增量、历史与活动视图、选区隔离、短视图范围、图片和 placeholder 坐标、同步提交/超时/resize、主副屏、宽字符 reflow，以及压缩历史裁剪。

`examples/read_view_bench.rs` 测读取函数的同步耗时、暖缓冲的 System 堆分配和接入读取者后的桌面增量快照耗时（计数不含 sotty-alloc 的直接 mmap，也不是 RSS 或峰值内存）；`examples/snapshot_bench.rs` 用于基线提交与实现提交对照。测量函数内没有真实宿主锁，所以同步耗时只代表锁内工作的成本，不包含抢锁等待、调度、网络或 UI 帧耗时。计时运行必须按 `scripts/check/README.md` 获取两个共享检查槽，loadavg < 8，至少跑三轮。正确性检查只需一个检查槽和 loadavg < 16。

测试结果和完整测量记录见[验证报告](../research/read-view-validation.md)。未测数据不作为性能结论。
