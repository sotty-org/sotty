# 整实例接管与手机适配

2026-10-27，按真机试用反馈调整。一次Take Control覆盖一个Sotty进程的全部窗口和pane；Mac任一窗口收回时全部恢复本地输入。订阅负责看哪里，实例租约负责谁能输入，二者分离。

## 行为

- 接管不改变任何pane尺寸。手机在watch确认后，仅调整当前显示pane；切换pane不释放租约，输入/resize使用跨pane连续序号。
- 新建pane继承实例权限，不能绕过手机控制；关闭未订阅pane也清理网络线程持有的取消句柄。
- 网络线程撤销全部pane的旧权限，包括接管中新建的pane；主线程暂停不延迟撤权。断线/超时仍不会隐式恢复本地输入。
- Mac每窗口只展示一处控制提示与无障碍接管入口。
- 协议升级v2，acquire/renew/release不再指定pane；catalog.control带当前实例控制者和面向接收者的mine。旧v1配对需要在更新Mac后重新导出。

## 手机界面与绘制

全局控制入口放在顶部，pane条只切换内容。移除每pane控制行和固定42pt空输入栏；点击终端显示键盘，键盘可手动收起，只有组字时显示composition条。切pane/隐藏键盘/释放时取消未提交组字，输入闭包同时核验pane ID，避免迟到输入落入新pane。

绘制使用真实小数advance、统一基线、8pt内边距；背景先画、字形后画，不逐格裁剪fallback/斜体。CJK与全角符号匹配两列em，实际ink范围决定行高。13pt字体当前列宽约7.827pt、行高19pt。常见Powerline、方框、块字符和状态图标用几何绘制；没有声称覆盖全部私用字体图标。

## 验证基线

Mac feature bfddd79dd14bef84aa716fe23974836079997dbc，main 39827febf1a859af48e9cca3f1dcc467826d3001；无冲突合并树0a406b4acb4998128da5696c92c129b718b800d9。

iOS Backend/Wire提交4ea3bb3的12项Core测试通过；真实Swift TLS probe与v2测试宿主完成目录/首帧、实例接管、resize、输入回显及release确认（`/tmp/sotty-instance-interop.log`）。首轮互通启动脚本指向不存在的probe路径，宿主正常退出，修正产物路径后完整通过；原脚本失败记录在`/tmp/sotty-instance-interop-missing-probe.log`。

作者定向24项remote测试、11项transport测试和Clippy通过。首轮Host借用检查报错已修；绘制测试首轮颜色空间断言失败后统一sRGB修复，原失败不算通过。

独立完整复查通过：Rust 2,571 passed / 0 failed；locked、fmt、全features Clippy -D warnings、release ffi/CLI、licenses、snapshot_bench均通过，`VERDICT ok`（`/tmp/sotty-instance-review-bfddd79-rust.log`）。保护macOS Swift测试330 passed / 0 failed / 2 skipped，exit0（`/tmp/sotty-instance-review-bfddd79-swift.log`）。

iOS整合代码73ffc8e：15项Core/绘制测试全部通过，generic iOS Simulator SDK build成功。日志`/tmp/sotty-ios-instance-final-tests.log`和`/tmp/sotty-ios-instance-final-build.log`。原有用户签名/Info.plist工程修改保留，未纳入提交；没有启动模拟器或真实窗口。最终绘制样图保存在独立iOS仓库`docs/terminal-rendering.png`，验证了中文/全角/emoji/斜体重音、内边距、连续线框与常用图标，非整屏UI截图。

新版本尚未替换正在运行的Mac/iPhone App。真机仍需复测：切pane保持接管、Mac一处收回、中文候选与组字取消、键盘切换/旋转后的尺寸、实际字体fallback与视觉密度。
