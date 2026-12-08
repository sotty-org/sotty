# Sotty iPhone design record

Max's verdicts on what the iPhone app looks like, newest last. Each entry: what was shown, what he
chose or rejected, his words, the date. Read before proposing anything visual, so a rejected
element does not come back. The Mac app's record is `DESIGN.md` in the sotty repository; its
sidebar verdict (amber only for an agent waiting on you, everything else in the theme's neutral
colors) is the starting point here.

## Colors

- 2026-12-07. Slice 1 screens in iOS default colors (system-blue user bubbles and buttons, an
  orange hand on the menu card, gray cards, green and red diff tints, blue/orange/green/red status
  dots): "感觉没有一家的手机 app 会用这样的配色". Rejected. Shown three directions rendered in the
  app from a real session (`~/AI/Artifacts/2026-12-07 Sotty Phone Colors/`): A Ink (monochrome,
  light-gray user bubbles, black primary choice, amber only for "needs you"; recommended), B Slate
  (the app icon's #262934 for user bubbles and the primary choice), C Terminal (his Lovelace theme,
  dark only, user messages as `❯` lines, pink primary). "按你建议来": an explicit pick of A
  Ink. Now the app's only palette (`App/Palette.swift`). The menu card's choices became flat
  rounded fills (black first choice, gray others) instead of iOS bordered buttons.
- 2026-12-07. The solid black first choice on the menu card: "视觉冲击太强了，不太优雅". Rejected.
  Shown three quieter ways to mark the first choice (`06-first-choice-options.png`): A a 1.5 pt
  ring on the gray fill, B the first filled light gray and the rest outlined (recommended), C all
  outlined with a return-key glyph on the first. "按你建议来吧": an explicit pick of B.

## Question form and Screen panel

- 2026-12-08. Answering a multi-question Claude Code question form from the phone meant opening
  Screen: clipped lines, keys off-screen, typing an answer through the raw terminal. "感觉这个体验
  还是不够好". Shown a mockup (`~/AI/Artifacts/2026-12-08 Sotty Phone Question Card/`): the card
  shows the question's header and "N of M", the full question, each option with its description,
  a "Write Your Own Answer…" row that opens a text field, earlier answers as chips, and the form's
  own review page as a card (Submit answers / Cancel); Screen wraps lines, keeps two fixed key rows
  and fills the screen with a Done button. "不错；改吧": approved.
  - The mockup's "‹ Change" (go back to an earlier question) was dropped. Claude Code writes the
    question to its session log only after the form is submitted, so the card reads the form from
    the screen alone, and once you step back the screen no longer says which question is current;
    stepping back also turns an earlier written answer into a note. Change answers from Screen.
  - Answer chips show only answers given from the phone; an answer typed on the Mac shows on the
    review card but not as a chip on later pages.
  - Where Screen opens: at the bottom of the terminal (the menu and cursor in view, older output
    above) or at the top. Shown the bottom-anchored sheet: "底部咯", 2026-12-08. Keep the bottom.
