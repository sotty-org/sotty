# 预编辑宽度和网格宽度

2026-10-21，sotty-b1。对照的版本：main @eacb1c86（sotty-render 的 `grid/preedit.rs`，sotty-vt 的 2027 默认开）。

**结论**：常用的输入法文字已经一致，不一致的都是少见情况。orchestrator 定了：不单独修，按方案 A 排进 Swift 第 2 阶段（macos-shell.md §5、§7 第 13 项）。

## 现状

- 【事实】预编辑的宽度和网格**不是同一套规则**，具体有三处不同：
  - **簇的切分**：预编辑用 sotty-render 自己写的 `clusters()`（`grid/preedit.rs:30-61`）。规则是：零宽字符、ZWJ 以及 ZWJ 后面的字符并进前一个簇，两个 RI 配成一对。它不是 UAX #29，也不看 Emoji_Modifier。
  - **宽度**：每个簇按 `unicode-width 0.2.2` 的 `str::width()` 算宽度，再夹到 1–2。这个库是 Unicode 17.0；sotty-vt 的表是 Unicode 18.0（`unicode/tables.rs:8`），按 uucode 和 Ghostty 的公式生成。
  - **不知道 2027 的状态**：数据流是 app 收到 `Ime::Preedit(text, cursor)` 后，经 `PaneView::set_preedit` 交给 sotty-render（`grid/mod.rs:463`）。这条路上没有模式信息，所以程序发 `?2027l` 以后，网格改成逐码点算，预编辑还是按簇算。
- 两边算得不一样时的后果：组字期间的插入点、下划线长度和候选窗位置会差 1–2 格；上屏以后，后面的文字会跳一下。
- 【实测】对比方法：用一个临时程序（没有提交），把 sotty-render 的 `clusters()` 原样拷过去，和 sotty-vt `Terminal` 比较。网格的真值是先写一个 ASCII 字符，再把文字喂进去、读光标列，这样可以避开第 0 列不做 clustering 的特例。在预编辑的每个簇边界上都比一次，所以插入点也比了。第 2 阶段 sotty-vt 的随机测试就是这个程序的正式版。

| 输入 | 预编辑 | 网格（2027 开） | 网格（2027 关） |
|---|---:|---:|---:|
| 拼音、汉字、假名、全角标点、谚文音节、谚文字母 L+V(+T) | 一致 | 一致 | 一致 |
| e + 组合附加符、越南文叠加附加符、泰文、天城文 कि、क्ष | 一致 | 一致 | 一致 |
| ❤️ ⚠️ ✔️ ✳️（VS16）、1️⃣ #️⃣（keycap） | 2 | 2 | **1** |
| ⌚︎（VS15） | 1 | 1 | **2** |
| 👨‍👩‍👧（ZWJ）、🏳️‍🌈、🇨🇳（国旗） | 2 | 2 | **6、3、4** |
| 👍🏽（肤色） | 4 | **2** | 4 |
| 👩🏽‍💻（肤色 + ZWJ） | 4 | **2** | **6** |
| 单个 RI | 1 | **2** | **2** |
| 中‍文（ZWJ 夹在两个汉字之间） | 2 | **4** | **4** |
| ⸺ U+2E3A | 1 | **2** | **2** |

- 输入法常见的文字（拼音、汉字、假名、谚文、VS16 emoji、ZWJ 家庭、国旗、keycap）在 2027 开时**完全一致**。
- 2027 开时不一致的有四类：
  - 肤色修饰符：`clusters()` 不把它并进簇，因为它在 unicode-width 里宽 2，不是 0；
  - 单个 RI：unicode-width 算 1，sotty-vt 跟 libghostty 算 2；
  - 非 emoji 之间的 ZWJ：`clusters()` 不管前后是什么都并；UAX #29 只在 Extended_Pictographic 之间并；
  - 单码点宽度表不同（见下）。
- 单码点（U+00A0 起，每个码点单独当成一整段预编辑）：
  - 预编辑算 1、网格算 2 的有 1018 个：U+18CD6–U+191D2 一带 972 个，RI 26 个，U+2E3A/2E3B，以及十几个 emoji 区的码点（U+1FA8B–1FAFA 等）。【推断】U+18CD6 一带和那十几个 emoji 区码点是 Unicode 18 新增的（unicode-width 是 17.0，把未分配码点算 1），块名没有逐个核对。
  - 预编辑算 2、网格算 1 或 0 的有 3 个：U+17A4、U+17D8、U+115F。
  - 另有 6250 个零宽码点：预编辑夹到 1 格，网格把它们挂到前一格（或者丢掉）。只有预编辑以组合字符开头时才会遇到。
- 随机序列：从 38 个容易出错的码点里随机拼 1–5 个，共 20000 个序列，总宽不同的有 7999 个。这个码点池是故意挑的，比例不代表实际输入。
- 【待验证】macOS 的输入法在组字状态下会不会给出带肤色的 emoji 或单个 RI（例如日文输入法的 emoji 候选）。第 2 阶段由用户手动验证（macos-shell.md §5 第 2 阶段的验收）。按 macos-shell.md 的 ime-fix 经验，字符检视器和听写走的是不经组字的 insertText，不经过预编辑。

## 改法和代价

**A. 由内核切分并计算预编辑的宽度（采用，Swift 第 2 阶段做；接口原则上批准，签名到时再定）**

- 改动：
  - sotty-core 的 `TerminalCore` 加一个方法，例如 `fn measure_text(&self, text: &str, out: &mut Vec<(u32, u8)>)`，输出每个簇的结束字节和宽度，按当前的 2027 状态算。
  - sotty-vt 把 `extend_cluster` 里决定宽度的那部分抽成纯函数，`print` 和 `measure_text` 共用；再加一个随机测试，断言 `measure_text` 和"喂进 Terminal 读光标列"的结果一致（就是这次的对比程序）。
  - alacritty 后端按它自己的逐字符宽度实现。
  - app 收到预编辑时调一次（要短暂拿内核锁；预编辑事件很少，代价可以忽略），结果放进 `Preedit`（新字段）。
  - sotty-render 的 `compose()` 直接用给定的簇；没给时退回现在的 `clusters()`。
- 效果：上面所有不一致都消失；2027 关时也对；换后端也对；以后 sotty-vt 改宽度也不会再漂移。
- 代价【推断】：
  - sotty-vt 约 1 天（sotty-7e），sotty-core 约 0.5 小时，sotty-app 约 0.5 天（sotty-99），sotty-render 约 0.5 天（我）。合计约 2.5 人天。
  - 是跨 crate 的接口改动，要 orchestrator 批准。
  - sotty-render 可以去掉 unicode-width 依赖：它只在 preedit.rs 用到。
- 时机：Swift 外壳第 2 阶段本来就要重写输入法，`ImeInput` 会经过 appcore，可以一起做。

**B. sotty-render 直接依赖 sotty-vt，快照里带上 2027 的状态**

- 改动：sotty-core 的 `RenderSnapshot` 加一个 bool；sotty-render 调 sotty-vt 的纯函数（仍然要像 A 那样从 sotty-vt 抽出来）。
- 代价【推断】：约 1.5 人天。
- 缺点：渲染端绑死在 sotty-vt 上，alacritty 后端的网格和预编辑对不上；渲染端多了一层依赖，方向也不好。不推荐。

**C. 只修 sotty-render 的 `clusters()`**

- 改动：肤色修饰符跟在 Emoji_Modifier_Base 后面时并进簇；ZWJ 只在 Extended_Pictographic 之间并；单个 RI 算 2。
- 代价【推断】：约 0.5 天，只动 sotty-render。
- 剩下的问题：Unicode 17 和 18 的表不同（约 1000 个码点，多是【推断】Unicode 18 新增的字符）、2027 关时不对、以后还会漂移。做了 A 以后，C 的改动就要扔掉。

**决定**（orchestrator，2026-10-21）：不做 C；A 排进 Swift 第 2 阶段，和输入法重写一起做。
