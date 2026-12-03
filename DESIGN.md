# Sotty design record

Max's verdicts on what Sotty looks like, newest last. Each entry: what was shown, what he chose or
rejected, his words, the date. Read before proposing anything visual, so a rejected element does
not come back.

## Sidebar

- 2026-11-12. Sidebar a shade lighter than the terminal (the theme's derived `chrome_background`)
  next to the same color as the terminal: "我还是觉得两边一样颜色好看". Applied in his own config
  (`[colors.ui] chrome_background`); whether it becomes the default for every theme is open.
- 2026-11-12. Tab titled `max@MacBook-Pro:~/AI` (oh-my-zsh's default title): "前面的名称没必要，
  可以学一下 otty 的侧边栏". Sotty now drops the local `user@host:` prefix. Otty's sidebar, which he
  pointed to: tabs grouped under project folders, short session names, the program (`zsh`) or a
  status mark at the right end of each row.
- 2026-11-12. Codex tab titled `AI | Respond to greeting | main | Context 5% used`: chose to show
  only the session name. Done in his Codex config (`tui.terminal_title = ["activity",
  "thread-title"]`), not by parsing the title in Sotty.
- 2026-11-12. Status dot filling the whole 12 pt icon cell: "这个右边的点也太丑了", then "颜色也不
  太好". Shown five mock-ups (current; 6 pt white for Done with amber for Blocked, recommended;
  6 pt in the current colors; 7 pt system blue; 7 pt hollow ring): "2 吧", an explicit pick of the
  6 pt dot in the theme's own colors. Mock-ups in `~/AI/Artifacts/1112-Sotty状态点/`.
- 2026-11-12. Tab count on each group header in the sidebar: "这个数字就没必要了吧". Removed from
  sidebar headers; the top tab bar's collapsed group labels still show it.
- 2026-11-12. Status icons 12 pt from the sidebar divider: "loading 之类的符号有点太靠近侧边栏的线了".
  Shown the current spacing, the icon moved in 4 pt (recommended) and both sides moved in: "1".
- 2026-11-12. Working spinner: "agent 运行中换成这样吧" with a screenshot of a faint full ring
  under a brighter quarter arc. This replaces the eight spokes chosen on 10-26, which were picked
  because a 3/4 arc stepping at 8 fps looked choppy, so the ring turns continuously: "可以改成跟
  屏幕刷新率走".
- 2026-11-12. Check mark on an agent tab after its Done was seen: "那个勾，有什么意义吗". Recommended
  removing it (no action left for him, same as an idle shell): "去掉吧". The status still drives
  the tooltip and VoiceOver.
- 2026-11-12. Sidebar text at 12 pt titles and 11 pt group headers: "感觉字体有点小". Shown 12/11,
  13/12 (recommended, the macOS sidebar default) and 14/12: "13 pt 吧". The top tab bar uses the
  same sizes.
- 2026-11-12. With 13 pt titles he asked whether the dot should grow 1–2 pt. Recommended 7 pt, about
  the x-height of 13 pt text (8 pt starts to look like the big dot he disliked): "好".
- 2026-11-13. Sidebar next to Otty's: "感觉 sotty 的侧边栏没有 otty 那么和谐", then "能不能做到和 otty
  一模一样". Diagnosis shown: group headers semibold in the same gray as the tabs (heavier than the
  content), titles indented 16 pt inside a highlight that starts at the edge, tight mixed row
  heights, hover fill close to the selected fill. Decided: match Otty's sidebar as measured from
  its screenshots, and where a measured value differs from the 11-12 verdicts above (13/12 pt
  text, 7 pt dot, status icon spacing) Otty's wins: "没问题". Exception: the section title keeps
  "Tabs" in title case, not Otty's "TABS". Otty's status marks are matched too, from its own
  screenshots: "截图没有不代表真的没有".
- 2026-11-13. Status icons after the first pass: the hand and the dot were approved; the warning
  triangle, the spinner and the bell speaker were marked ugly. The triangle and spinner were redrawn
  to the measured shapes (rounded triangle with a thin mark; thicker ring, brighter arc, flat ends).
  For the bell, Otty has no such state ("为什么不直接用 otty 那个 icon"; its check means a
  successful finish, its dot the same unseen-finish as ours), and the decision was to drop the bell
  mark altogether: "那没有这个状态我们就不需要 icon 了". This reverses the 10-26 "可以加响铃提醒，
  用个喇叭图标".
- 2026-11-13. Default sidebar width 228 pt (was 220): "默认宽度也改成 228". Users who never set
  `sidebar_width` get their dragged width reset to 228 once, since the saved width only applies
  while the config width is unchanged. The settings window keeps its own 220 pt sidebar.
- 2026-11-13. The foreground process name in the empty status slot (Otty shows "zsh" there) was
  listed as a question; Max: "为什么你不能定". It is part of matching the sidebar, so it was built:
  10 pt monospace in the faint color, right-aligned to the status column, sidebar only. Pane now
  queries its foreground process on activity even when a program sets the title.
  Then: "但我感觉没必要显示 zsh". The idle shell shows nothing; only a program other than the
  shell (vim, claude, sleep) is named.
  Then removed altogether: "我是说都不显示进程名，没意义，大家电脑都只会有一个 shell 吧". The slot
  shows status icons only, and the pane is back to querying processes only for the fallback
  title.
- 2026-11-13. Header buttons: Otty has four (+, a dropdown, a bell, the sidebar toggle last); Sotty
  has no counterpart for the middle two. Max: "感觉我们现在干净一点就挺好的，就是 + 和 那个
  "显示/隐藏侧栏" 可以左右互换一下". Now "+" then the toggle, in every state (open, sliding,
  parked), so the buttons never cross while the sidebar slides; the plus still hides first.
- 2026-11-23. Shell tabs titled with the full path oh-my-zsh reports (`~/Projects/About-Intelligence/
  nex-studio` under the `nex-studio` group): "那显示完整的目录感觉也不太对". A local shell's
  `user@host:dir` title now shows only the last directory (`~` for home), the same as the title
  Sotty falls back to when no program sets one; the group header already carries the path.

## App icon

- 2026-10-21. The pixel-K icon on white was picked (commit bb421dfc).
- 2026-11-12. Same icon: "sotty 的图标好丑啊".
- 2026-11-12. Round 1, four generated directions (one sotty frond on black, sotty-forest bars with an
  amber status dot, glass sotty blades, a K drawn from sotty on paper): set aside, not judged one by
  one. "放弃 k 这个元素吧，sotty 名字我可能也要改，做好看的终端logo 就好了": no K, no sotty, the icon
  must not depend on the name.
- 2026-11-12. Round 2, four terminal directions (a glowing green block cursor on black, a black
  chevron on lime, a frosted glass screen with a cursor, ink output lines on paper): "都不好看",
  all rejected. Next step: he picks the icons he finds beautiful from a reference board of real
  terminal and developer-tool icons, and the next round starts from those.
- 2026-11-12. Reference board of 18 real icons (Ghostty, iTerm2, Warp, Tabby, Termius, Terminal,
  Otty, Zed, Cursor, Raycast, Linear, Arc, OrbStack, Tailscale, Obsidian, Notion, Figma,
  1Password): "你参考的这些都还不错", no single pick. What they share and rounds 1–2 lacked: real
  material and lighting, mostly a dark ground, one terminal idea made into an object. Round 3 takes
  that.
- 2026-11-12. Round 3, five rendered objects on near-black (glass cursor, engraved sphere, gem
  chevron, metal screen, white slabs): "你从视觉上，你和大家都不一样", confirmed as "不协调，太突兀"
  next to his other icons (too dark, too heavy, a rendered look). Round 4 follows Apple's own
  system icons instead: soft gradient ground, a white or light shape, gentle depth, no glow.
- 2026-11-12. Round 4, four Apple-system-style icons (white cursor on green, white `>_` on teal,
  dark screen with a green cursor on light gray, white cursor and underscore on graphite): they
  sat well among his icons, but "还是感觉不够好". Four rounds, 17 generated icons, none accepted:
  more generated directions are not converging. Asked to choose a different method, he said
  "你加油，多做一些，好好思考".
- 2026-11-12. Round 5, eight variants, three shown (a friendly face made of cursors on lavender,
  a glossy `>│` on violet, a Lovelace-gradient cursor on dark): "还是感觉不行". Method changed to
  wide concept sheets (27 small concepts) to find any anchor he responds to before polishing.
- 2026-11-12. The 27 concepts (seashells, paper boat, lantern, robot, hermit crab, dot grids,
  nested panes, spirals, glass, sunrise and aurora windows, ceramic, clay, neon, metal, night sky):
  "不好", none singled out. Six rounds, 44 Codex-generated images, all rejected. Every one shared
  the image model's look (glossy clay-like renders, generic gradients), which is the one constant
  across rounds; next, look at icons drawn by human designers instead of generating more.
- 2026-11-12. Board of 36 designer-made terminal icons from macosicons.com (sources in
  `~/Pictures/Sotty App Icon/16-sources.tsv`): picked 27 (a lone dusty-pink `›` on dark slate),
  28 (a heavy black `>_` on white) and 29 (white `>_` in a dark disc on white): "27 28 29 试试".
  His first positive pick: flat, typographic, one glyph, no rendered material. Round 7 draws
  eight variants of these in code (`Round 7 Source/glyph.swift`), using Lovelace's pink as the
  one accent.
- 2026-11-12. Of the eight, picked the white `>_` in a dark slate disc (#262934) on a light tile,
  no pink: "试试". Now the app icon on branch `max/app-icon`, drawn by
  `cargo run -p sotty-render --example make_icon -- assets/icon`.

## Settings window

- 2026-11-12. Content pane in the active-tab color, a shade lighter than the Settings sidebar:
  "这里怎么颜色也不一样了", asked twice. Shown before/after renders (his config, dark Lovelace) with
  the whole window in the sidebar color, fields and buttons one step lighter, selected or hovered
  two: "cool". Not yet judged: the open picker menu, which is now the page's color with only a
  border and shadow, and light themes.

## Restart-to-update reminder

- 2026-11-16. The corner restart button (clockwise arrow in a small square at the bottom of the
  sidebar, tooltip "A new build of Sotty is installed. Restart to use it.") seen in the release app
  after a new build was installed: "也太不起眼了，学一下 dia 的 更新提醒". Rejected as too quiet;
  Dia's update reminder is the reference. Dia ships an `UpdateBanner` component (found in its
  binary); its look is not yet captured.
