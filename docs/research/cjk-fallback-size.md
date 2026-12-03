# 中文回退字体的大小

2026-10-21，sotty-e2。对照的版本：main @2aa60e07。只量现状、列选项，不改代码。用户的决定见文末。

**结论**【推断】：默认配置（Menlo 13pt）下，苹方的汉字和 Menlo 用同一个字号。汉字字形的高度是 Menlo 大写字母的 1.27 倍，横向只占两格的 81%。和专门为中英混排设计的 Maple Mono NF CN 比，它的汉字也是大写字母的 1.26 倍。所以看起来"偏大"，主要是汉字本来就比拉丁大写字母高，不是 Sotty 把字号算错了。要缩小的话，最直接的是加一个配置项，让用户自己调回退字体的缩放比例；按 cap height 自动归一会让汉字明显变小、字距变稀。

## 现状

- 【事实】回退字体用的是主字体的字号：
  - 主字体和配置里的回退字体都用 `font_px = size_pt × scale_factor` 加载（`font/coretext.rs:206-233`）；
  - 系统回退用 `CTFontCreateForStringWithLanguage`（`coretext.rs:442`），它返回的字体和传进去的主字体同一个字号；
  - 没有任何按度量缩放的步骤。`docs/design/sotty-render.md` §3.3 写的"按 cap height / 汉字 ic 宽度做归一"是 P1，还没做。
- 【事实】排版规则：所有字体共用主字体的基线（`font/metrics.rs:7`）。回退字形的 advance 和 span 宽度差超过 0.5 px 时，在 span 里水平居中（`coretext.rs:544-550`）。汉字的 span 是两格。

## 测量

【实测】用 CoreText 离屏量（不开窗口）。主字体用本机能按名字找到的等宽字体：Menlo、Monaco、Maple Mono NF CN；SF Mono、JetBrains Mono 等本机没有装。格子尺寸按 Sotty 的公式算（`metrics.rs:32-34`）：格宽 = `M` 的 advance 取整，格高 = ascent + descent + leading 向上取整。回退字体用 `CTFontCreateForStringWithLanguage(主字体, "水", "zh-Hans")` 取，和 Sotty 的做法一样。

26 px（13pt，Retina 2×，默认配置）：

| 主字体 | 格子 | 大写高 | 回退字体 | 水的 advance | 两格宽 | 中的字形高 | 中 / 大写高 | 字形顶到格子顶 |
|---|---|---|---|---|---|---|---|---|
| Menlo | 16×31 | 19.0 | PingFangSC-Regular | 26.0 | 32 | 24.2 | 1.27 | 还差 2.6 |
| Monaco | 16×35 | 19.7 | PingFangSC-Regular | 26.0 | 32 | 24.2 | 1.23 | 还差 5.6 |
| Maple Mono NF CN | 16×35 | 19.0 | 自带汉字 | 31.2 | 32 | 24.0 | 1.26 | 还差 5.1 |

- 单位是 px。"中的字形高"是 `CTFontGetBoundingRectsForGlyphs` 的墨迹高度；"字形顶到格子顶"是格子顶边减去字形顶边，正数表示没有出界。
- 13、24、28、32 px 下比例一样：Menlo 配苹方都是 1.27，Maple 都是 1.26。横向苹方都是 1em，比两格窄约 19%（Menlo 的格宽约 0.6em）。
- 语言换成 `ja` 时回退到 HiraginoSans-W3：中的字形高 23.6，比例 1.24，差不多。
- 汉字在 Menlo 下不会超出格子，上下都还有余量。

## 几种归一方法会把苹方缩放多少

k 是回退字体字号相对主字体字号的倍数。

| 方法 | Menlo 配苹方 | 结果 |
|---|---|---|
| 不缩放（现在） | 1.00 | 中 24.2 px 高、26 px 宽 |
| Ghostty 默认（`ic_width`） | 1.05 | 稍微变大：中约 25.4 px 高、27.3 px 宽 |
| ex height 对齐 | 0.91 | 中约 22.0 px 高、23.7 px 宽 |
| cap height 对齐 | 0.85 | 中约 20.6 px 高、22.1 px 宽，两格里左右各空约 5 px |

- 【事实】Ghostty 的做法（765ea37，`src/font/main.zig` 的 `default_fallback_adjustment = .ic_width`，`Collection.zig` 的 `scaleFactor`，`Metrics.zig` 的 `icWidth`）：
  - 回退字体按 `ic_width` 缩放：让回退字体里"水"的宽度，和主字体的"汉字宽度"折算成 em 后相等。
  - 主字体没有"水"时，主字体的汉字宽度估成 `min(ASCII 高度, 2 × 格宽)`。ASCII 高度是全部可打印 ASCII 字形的包围盒高度，格宽是 ASCII 里最大的 advance。
  - 某个度量缺失时依次退到 ex height、cap height、行高。思路和 CSS 的 `font-size-adjust` 一样。
  - 【推断】所以 Ghostty 配 Menlo 时，苹方会比现在的 Sotty **大** 5%，不是更小。
- 对比图：`render.swift` 按 Sotty 的规则（共用基线、两格里居中）离屏画了上面四种 k，再加 Maple Mono NF CN 作参照。图和测量程序都在 sotty-e2 的 scratchpad 里，没有进仓库，要的话可以整理进来。【推断】从图上看，k=1.00 和 Maple 参照行最接近；k=0.85 时汉字明显比英文小，字距也稀。

## 选项

| 选项 | 做法 | 好处 | 代价 |
|---|---|---|---|
| A 不改 | 保持同字号 | 和 Maple 这类混排字体的比例一致；不用改代码 | 觉得偏大的人没有办法调 |
| B 配置项 | `[font] fallback_scale = 1.0`（比如允许 0.7–1.3），乘在回退字体的字号上，只作用于回退字体，不影响主字体和 Nerd Font 图标 | 用户按自己的眼睛调；默认行为不变 | 加一个配置项、Settings 里加一个控件、文档和热重载要跟着改 |
| C 自动归一 | 按 ex height 或 cap height 对齐 | 不用配置 | 汉字变小 9–15%、两格里留白变多；一刀切，用户在 `fallback` 里专门配的字体也会被缩放 |
| D 照 Ghostty | `ic_width` | 和 Ghostty 一致 | 配 Menlo 时汉字反而变大 5%，和"偏大"的方向相反 |

- 【推断】B 和 C 可以组合：先做 B，默认 1.0。
- 【待验证】Terminal.app 和 iTerm2 配 Menlo 时汉字多大，要开窗口截图对比，交给用户手动看。
- 【待验证】积压里"偏大"最初是在哪个字体、哪个字号下看到的，没有记录。如果用户用的不是 Menlo，上面的数字要按那个字体重量一次。

## 要用户定的

1. 现在的大小要不要改（A 还是 B、C、D）。
2. 要是选 B，默认值和允许的范围。

## 决定

2026-10-21 用户选 A：回退字体和主字体同字号，不改。

- "偏大"从来不是有人实际看到的问题。来源是 `docs/design/sotty-render.md` §3.3 里的一条预防性备注，在积压里转述时走了样。上面的测量也说明现在的比例没问题：Menlo 配苹方是 1.27，Maple Mono NF CN 是 1.26。
- 以后有人反馈汉字偏大或偏小，再做 B：`[font] fallback_scale`，默认 1.0。
