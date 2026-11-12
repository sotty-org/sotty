# Kelp design record

Max's verdicts on what Kelp looks like, newest last. Each entry: what was shown, what he chose or
rejected, his words, the date. Read before proposing anything visual, so a rejected element does
not come back.

## Sidebar

- 2026-11-12. Sidebar a shade lighter than the terminal (the theme's derived `chrome_background`)
  next to the same color as the terminal: "我还是觉得两边一样颜色好看". Applied in his own config
  (`[colors.ui] chrome_background`); whether it becomes the default for every theme is open.
- 2026-11-12. Tab titled `max@MacBook-Pro:~/AI` (oh-my-zsh's default title): "前面的名称没必要，
  可以学一下 otty 的侧边栏". Kelp now drops the local `user@host:` prefix. Otty's sidebar, which he
  pointed to: tabs grouped under project folders, short session names, the program (`zsh`) or a
  status mark at the right end of each row.
- 2026-11-12. Codex tab titled `AI | Respond to greeting | main | Context 5% used`: chose to show
  only the session name. Done in his Codex config (`tui.terminal_title = ["activity",
  "thread-title"]`), not by parsing the title in Kelp.

## App icon

- 2026-10-21. The pixel-K icon on white was picked (commit bb421dfc).
- 2026-11-12. Same icon: "kelp 的图标好丑啊".
- 2026-11-12. Round 1, four generated directions (one kelp frond on black, kelp-forest bars with an
  amber status dot, glass kelp blades, a K drawn from kelp on paper): set aside, not judged one by
  one. "放弃 k 这个元素吧，kelp 名字我可能也要改，做好看的终端logo 就好了": no K, no kelp, the icon
  must not depend on the name.
- 2026-11-12. Round 2, four terminal directions (a glowing green block cursor on black, a black
  chevron on lime, a frosted glass screen with a cursor, ink output lines on paper): "都不好看",
  all rejected. Next step: he picks the icons he finds beautiful from a reference board of real
  terminal and developer-tool icons, and the next round starts from those.
