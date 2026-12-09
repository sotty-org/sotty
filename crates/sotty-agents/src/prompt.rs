//! 终端画面上 agent 等人选的菜单（权限确认、提问、计划批准、信任文件夹）→ 选项，给手机做成按钮。
//!
//! 只看画面：Claude Code 和 Codex 的菜单都是一列选项，当前选中的那项前面有 `❯` 或 `›`，多数带
//! `1.` 这样的编号，下面有一行操作提示。认不出就是 None，手机退回显示画面。

/// 画面上的一个菜单。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    /// 菜单所在框的第一行，比如 `Bash command`。
    pub title: Option<String>,
    /// 紧挨着选项上面的那行，比如 `Do you want to proceed?`。
    pub question: Option<String>,
    /// 标题和问题之间的几行（命令、说明）。
    pub body: Vec<String>,
    pub options: Vec<Choice>,
    /// 现在选中第几项（从 0 数）。
    pub selected: usize,
    /// 选项带编号：按数字直接选中。
    pub numbered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    /// 选项下面缩进的说明。
    pub hint: String,
}

/// 选中一项要按的键。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Press {
    Text(String),
    Key(&'static str),
}

const BODY_MAX: usize = 30;
/// 两个相邻选项之间最多隔几行（说明、分隔线）。
const GAP_MAX: usize = 8;

impl Prompt {
    /// 同一个菜单在两次读画面之间不变的标识：手机按的是它看到的那个菜单，换了就不按。连标题和正文
    /// 一起算：两条 Bash 权限的问题和选项可以一字不差，只有命令不同。
    pub fn key(&self) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let parts = (self.title.iter().chain(&self.body).chain(&self.question))
            .chain(self.options.iter().map(|c| &c.label));
        for byte in parts.flat_map(|p| p.bytes().chain([0])) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        format!("{hash:016x}")
    }

    /// 选中第 `option` 项（从 0 数）要按的键：有编号按数字，否则用方向键挪过去再回车。
    pub fn presses(&self, option: usize) -> Vec<Press> {
        if self.numbered && option < 9 {
            return vec![Press::Text((option + 1).to_string())];
        }
        let (key, steps) = if option >= self.selected {
            ("ArrowDown", option - self.selected)
        } else {
            ("ArrowUp", self.selected - option)
        };
        let mut presses = vec![Press::Key(key); steps];
        presses.push(Press::Key("Enter"));
        presses
    }
}

/// 画面文字里最下面那个菜单。
pub fn parse(screen: &str) -> Option<Prompt> {
    let lines: Vec<&str> = screen.lines().map(unboxed).collect();
    // Claude Code 按画面宽度自己插换行：最长的分隔线就是画面宽，文字最多写到它前一列。
    let limit = lines.iter().filter(|l| is_rule(l)).map(|l| chars(l)).max().map(|w| w - 1);
    numbered(&lines, limit).or_else(|| unnumbered(&lines, limit))
}

/// 去掉框线：行首行尾的 `│`。
fn unboxed(line: &str) -> &str {
    let line = line.trim_end();
    let line = line.strip_suffix('│').unwrap_or(line).trim_end();
    match line.trim_start().strip_prefix('│') {
        Some(rest) => rest,
        None => line,
    }
}

struct OptionLine<'a> {
    index: usize,
    marked: bool,
    number: usize,
    /// 选项文字从第几列开始。
    column: usize,
    label: &'a str,
}

fn option_line(index: usize, line: &str) -> Option<OptionLine<'_>> {
    let (marked, rest) = marker(line);
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let number = rest.get(..digits)?.parse().ok()?;
    let label = rest[digits..].strip_prefix(". ")?.trim_start();
    if label.is_empty() {
        return None;
    }
    Some(OptionLine {
        index,
        marked,
        number,
        column: chars(line) - chars(label),
        label: label.trim_end(),
    })
}

/// 行首的选中标记；返回去掉缩进和标记后的部分。
fn marker(line: &str) -> (bool, &str) {
    let rest = line.trim_start();
    match ['❯', '›', '>'].iter().find_map(|m| rest.strip_prefix(*m)?.strip_prefix(' ')) {
        Some(after) => (true, after.trim_start()),
        None => (false, rest),
    }
}

fn numbered(lines: &[&str], limit: Option<usize>) -> Option<Prompt> {
    // 编号从 1 连着往下的最后一串，相邻两项隔得不远。
    let mut best: Vec<OptionLine> = Vec::new();
    let mut run: Vec<OptionLine> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(option) = option_line(i, line) else {
            continue;
        };
        let follows = run
            .last()
            .is_some_and(|last| option.number == last.number + 1 && i - last.index <= GAP_MAX);
        if option.number == 1 {
            if run.len() >= 2 {
                best = std::mem::take(&mut run);
            }
            run = vec![option];
        } else if follows {
            run.push(option);
        } else if run.len() >= 2 {
            best = std::mem::take(&mut run);
        } else {
            run.clear();
        }
    }
    if run.len() >= 2 {
        best = run;
    }
    // 真的菜单总有一项带着选中标记；agent 回复里的编号列表没有。
    if best.len() < 2 || !best.iter().any(|o| o.marked) {
        return None;
    }
    let options = best
        .iter()
        .enumerate()
        .map(|(n, o)| {
            let end = best.get(n + 1).map_or(lines.len(), |next| next.index);
            let below = &lines[o.index + 1..end];
            // 选项文字折下来的后半句先接回去，剩下缩进的才是说明。
            let mut label = o.label.to_owned();
            let mut last = lines[o.index];
            let mut wrapped = 0;
            for line in below {
                if !wraps(last, line, limit) {
                    break;
                }
                label = joined(&label, last, line, limit);
                last = line;
                wrapped += 1;
            }
            Choice {
                label,
                hint: hint(&below[wrapped..], o.column),
            }
        })
        .collect();
    let selected = best.iter().position(|o| o.marked).unwrap_or(0);
    Some(framed(lines, best[0].index, options, selected, true, limit))
}

/// 没有编号的菜单（比如信任文件夹）：下面要有 `Enter to …` 的提示，选中标记那行和上下连着、
/// 同样缩进的几行是选项。
fn unnumbered(lines: &[&str], limit: Option<usize>) -> Option<Prompt> {
    let footer = lines
        .iter()
        .rposition(|l| l.contains("Enter to confirm") || l.contains("Enter to select"))?;
    let marked = (footer.saturating_sub(GAP_MAX * 2)..footer)
        .rev()
        .find(|&i| marker(lines[i]).0)?;
    let column = chars(lines[marked]) - chars(marker(lines[marked]).1);
    // 和选中那行的文字同一列开始的行。
    let sibling = |i: usize| indent(lines[i]) == column && !lines[i].trim().is_empty();
    let first = (0..marked).rev().take_while(|&i| sibling(i)).last().unwrap_or(marked);
    let last = (marked + 1..footer).take_while(|&i| sibling(i)).last().unwrap_or(marked);
    if last == first {
        return None;
    }
    let options = (first..=last)
        .map(|i| Choice {
            label: marker(lines[i]).1.trim().to_owned(),
            hint: String::new(),
        })
        .collect();
    Some(framed(lines, first, options, marked - first, false, limit))
}

/// 选项下面缩进得比选项文字还深的几行，连成一句。
fn hint(lines: &[&str], column: usize) -> String {
    lines
        .iter()
        .take_while(|l| !l.trim().is_empty() && indent(l) >= column && !is_rule(l))
        .map(|l| l.trim())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 第一个选项上面：问题、说明和框的标题，往上读到整行的分隔线为止。
fn framed(
    lines: &[&str],
    top: usize,
    options: Vec<Choice>,
    selected: usize,
    numbered: bool,
    limit: Option<usize>,
) -> Prompt {
    let mut above: Vec<&str> = Vec::new();
    // 读到了框的上沿；框比画面高时上沿已经滚出画面，读不到标题。
    let mut bounded = false;
    for line in lines[..top].iter().rev().take(BODY_MAX + 10) {
        if is_rule(line) && !line.contains('╌') {
            bounded = true;
            break;
        }
        above.push(line);
    }
    above.reverse();
    if !bounded && above.iter().any(|l| gutter(l).is_some()) {
        // 画面顶上是代码某一行折下来的后半截，没头没尾，丢掉。
        let orphans = above.iter().take_while(|l| gutter(l).is_none()).count();
        above.drain(..orphans);
    }
    let mut text: Vec<String> = unwrapped(&above, limit)
        .into_iter()
        .filter(|l| !is_rule(l))
        .map(|l| l.trim().to_owned())
        .collect();
    while text.last().is_some_and(String::is_empty) {
        text.pop();
    }
    let question = text.pop();
    let start = text.iter().position(|l| !l.is_empty()).unwrap_or(text.len());
    let mut text = text.split_off(start).into_iter();
    let title = if bounded { text.next() } else { None };
    let mut body: Vec<String> = text.collect();
    while body.last().is_some_and(String::is_empty) {
        body.pop();
    }
    let blank = body.iter().take_while(|l| l.is_empty()).count();
    body.drain(..blank);
    body.truncate(BODY_MAX);
    Prompt {
        title,
        question,
        body,
        options,
        selected,
        numbered,
    }
}

/// 把画面上折开的行接回原来的一行。带行号的代码按字符折，续行空出行号那几列；
/// 其余按词折。
fn unwrapped(lines: &[&str], limit: Option<usize>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // 正在接的那行的行号有多宽（不是代码行就是 None）。
    let mut numbered: Option<usize> = None;
    // 那行是 diff 的一行时行号后面的 `+`/`-`：续行在同一列重复它。
    let mut sign: Option<char> = None;
    let mut prev = "";
    for &line in lines {
        let full = limit.is_some_and(|w| chars(prev) + 1 >= w);
        let code = numbered.filter(|&g| {
            full && gutter(line).is_none() && line.get(..g).is_some_and(|lead| lead.trim().is_empty())
        });
        match (code, out.last_mut()) {
            (Some(g), Some(last)) => {
                // 行尾被裁掉的空格补回来。
                let pad = limit.unwrap_or(0).saturating_sub(chars(prev));
                last.push_str(&" ".repeat(pad));
                let rest = &line[g..];
                last.push_str(sign.and_then(|m| rest.strip_prefix(m)).unwrap_or(rest));
            }
            (None, Some(last)) if wraps(prev, line, limit) => *last = joined(last, prev, line, limit),
            _ => {
                out.push(line.to_owned());
                numbered = gutter(line);
                sign = numbered
                    .and_then(|g| line[g..].chars().next())
                    .filter(|c| matches!(c, '+' | '-'));
            }
        }
        prev = line;
    }
    out
}

/// `next` 是不是 `prev` 按词折下来的后半句：`prev` 写得够长、没在句末停，放不下 `next` 的
/// 第一个词。
fn wraps(prev: &str, next: &str, limit: Option<usize>) -> bool {
    let (Some(limit), Some(word)) = (limit, next.split_whitespace().next()) else {
        return false;
    };
    let prev = prev.trim_end();
    !is_rule(prev)
        && !is_rule(next)
        && chars(prev) > limit / 2
        && chars(prev) + 1 + chars(word) > limit
        && !prev.ends_with(['.', '?', '!', ':', '。', '？', '！', '：'])
}

/// 把 `tail`（`prev` 那行折下来的后半句）接到 `head` 上。不加空格的：断在连字符前后的；比一整行还
/// 长的词（路径、网址）被硬折开的，按词折行只有这种词会断在中间，两半加起来就比一行长。
fn joined(head: &str, prev: &str, tail: &str, limit: Option<usize>) -> String {
    let tail = tail.trim();
    let width = limit.unwrap_or(usize::MAX).saturating_sub(indent(prev));
    let split = |a: &str, b: &str| chars(a) + chars(b) > width;
    let first = tail.split(' ').next().unwrap_or("");
    // 中日韩文字之间本来就没有空格，折行处也不加；和英文交界处原文常有空格，按词的规则走。
    let wide = |c: Option<char>| c.is_some_and(|c| sotty_vt::unicode::width(c) == 2);
    if head.ends_with('-')
        || (wide(head.chars().last()) && wide(tail.chars().next()))
        || (tail.starts_with('-') && !tail.starts_with("- "))
        || split(head.rsplit(' ').next().unwrap_or(""), first)
    {
        format!("{head}{tail}")
    } else {
        format!("{head} {tail}")
    }
}

/// 带行号的一行（`  3 text`）：行号连同前后空格占几列。
fn gutter(line: &str) -> Option<usize> {
    let rest = line.trim_start_matches(' ');
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    (digits > 0 && rest[digits..].starts_with(' ')).then(|| line.len() - rest.len() + digits + 1)
}

/// 在终端里占几列：中日韩文字一个占两列，按终端自己的字宽表算，不然折过的中文问题接不回来。
fn chars(text: &str) -> usize {
    text.chars().map(|c| usize::from(sotty_vt::unicode::width(c))).sum()
}

/// 开头有几个空格。
fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// 只由横线组成的一行（框的上沿、分隔线）。
fn is_rule(line: &str) -> bool {
    let line = line.trim();
    line.chars().count() >= 3 && line.chars().all(|c| "─━═╌▔▁-".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Claude Code 2.1.337 的 AskUserQuestion，按 Sotty 读出来的画面原样。
    const QUESTION: &str = "
❯ Use the AskUserQuestion tool to ask me which color I prefer
  for the app icon, with three options (Teal, Orange,
  Graphite) each with a one-line description. Do nothing else.
───────────────────────────────────────────────────────────────
 ☐ Icon color

Which color do you prefer for the app icon?

❯ 1. Teal
     A cool, calm blue-green tone that reads as fresh and
     modern.
  2. Orange
     A warm, energetic tone that stands out clearly on the home
     screen.
  3. Graphite
     A neutral dark gray tone that looks restrained and
     professional.
  4. Type something.
───────────────────────────────────────────────────────────────
  5. Chat about this

Enter to select · ↑/↓ to navigate · Esc to cancel
";

    /// 中文问题折成两行：一个字占两列，按字数算会以为第一行没写满，问题被拆开。
    #[test]
    fn a_wrapped_chinese_question_is_one_question() {
        let screen = "
────────────────────────────────────────
 ☐ 仓库

你想把手机端和电脑端的代码放在同一个仓
库里还是分成两个仓库？

❯ 1. 一个仓库
  2. 两个仓库
────────────────────────────────────────
Enter to select · ↑/↓ to navigate · Esc to cancel
";
        let prompt = parse(screen).unwrap();
        assert_eq!(
            prompt.question.as_deref(),
            Some("你想把手机端和电脑端的代码放在同一个仓库里还是分成两个仓库？")
        );
        assert!(prompt.body.is_empty(), "{:?}", prompt.body);
    }

    /// 中英混排：折在两个汉字之间不加空格，折在英文词和汉字之间的空格上要补回来。
    #[test]
    fn a_wrapped_mixed_question_keeps_its_spaces() {
        let screen = "
────────────────────────────────────────
 ☐ 仓库

要不要把 iOS 的代码和电脑端代码放在同一
个仓库里，这样对 Henry 和 William
来说会不会更方便？

❯ 1. 合并
  2. 分开
────────────────────────────────────────
Enter to select · ↑/↓ to navigate · Esc to cancel
";
        assert_eq!(
            parse(screen).unwrap().question.as_deref(),
            Some("要不要把 iOS 的代码和电脑端代码放在同一个仓库里，这样对 Henry 和 William 来说会不会更方便？")
        );
    }

    #[test]
    fn question_menu() {
        let prompt = parse(QUESTION).unwrap();
        assert_eq!(prompt.title.as_deref(), Some("☐ Icon color"));
        assert_eq!(
            prompt.question.as_deref(),
            Some("Which color do you prefer for the app icon?")
        );
        let labels: Vec<&str> = prompt.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Teal", "Orange", "Graphite", "Type something.", "Chat about this"]
        );
        assert_eq!(
            prompt.options[0].hint,
            "A cool, calm blue-green tone that reads as fresh and modern."
        );
        assert_eq!(prompt.selected, 0);
        assert_eq!(prompt.presses(1), [Press::Text("2".into())]);
    }

    #[test]
    fn permission_menu() {
        let screen = "
───────────────────────────────────────────────────────────────
 Bash command
 Create empty file made-by-bash.txt in working directory
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 touch made-by-bash.txt
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 Rule Bash(touch *) from shared project settings says to ask.
 /permissions to update rules

 Do you want to proceed?
 ❯ 1. Yes
   2. No

 Esc to cancel · Tab to amend
";
        let prompt = parse(screen).unwrap();
        assert_eq!(prompt.title.as_deref(), Some("Bash command"));
        assert_eq!(prompt.question.as_deref(), Some("Do you want to proceed?"));
        assert_eq!(
            prompt.body,
            [
                "Create empty file made-by-bash.txt in working directory",
                "touch made-by-bash.txt",
                "Rule Bash(touch *) from shared project settings says to ask.",
                "/permissions to update rules",
            ]
        );
        assert_eq!(prompt.options.len(), 2);
        assert_eq!(prompt.options[1].hint, "");
    }

    #[test]
    fn a_wrapped_label_stays_one_label() {
        let screen = "
───────────────────────────────────────────────────────────────
 Do you want to make this edit to hello.txt?
 ❯ 1. Yes
   2. Yes, and switch to accept edits (auto-approve file edits
      and common file commands) for this session (shift+tab)
   3. No

 Esc to cancel · Tab to amend
";
        let prompt = parse(screen).unwrap();
        assert_eq!(
            prompt.options[1].label,
            "Yes, and switch to accept edits (auto-approve file edits and common file commands) for this session (shift+tab)"
        );
        assert_eq!(prompt.options[1].hint, "");
    }

    #[test]
    fn a_path_broken_mid_word_is_joined_without_a_space() {
        let screen = "
───────────────────────────────────────────────────────────────
 Bash command
 ls /private/tmp/claude-501/s/136000542772/scratchpad/cards/wor
 k/a-folder-with-a-long-name
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 Do you want to proceed?
 ❯ 1. Yes
   2. No
";
        assert_eq!(
            parse(screen).unwrap().body,
            ["ls /private/tmp/claude-501/s/136000542772/scratchpad/cards/work/a-folder-with-a-long-name"]
        );
    }

    #[test]
    fn a_numbered_list_in_a_reply_is_not_a_menu() {
        let screen = "
⏺ Two options:
  1. Keep the file
  2. Delete it
───────────────────────────────────────────────────────────────
❯
───────────────────────────────────────────────────────────────
";
        assert_eq!(parse(screen), None);
    }

    /// 计划文件的创建确认：问题、代码行和第二个选项都被画面宽度折开了。
    #[test]
    fn wrapped_lines_are_joined() {
        let screen = "
───────────────────────────────────────────────────────────────
 Create file
 …-strolling-sketch-of-869da9f4-91a1-408d-8a62-51b964ae2023.md
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
  1 # Plan: Add README.md describing this folder
  2
  3 1. Inspect the folder's contents (`codex.txt`, `hello.txt`
    , `notes.txt`, `made-by-bash.txt`, `.claude/`) to see what
     each file is for.
  4 2. Draft `README.md` with a title, a one-line purpose stat
    ement, and a short list.
  5 3. Create `README.md` in the folder root and read it back
    to confirm it matches the actual contents.
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 Do you want to create wise-strolling-sketch-of-869da9f4-91a1-
 408d-8a62-51b964ae2023.md?
 ❯ 1. Yes
   2. Yes, and allow Claude to edit files in its ~/.claude
      folder for this session
   3. No
 Esc to cancel · Tab to amend
";
        let prompt = parse(screen).unwrap();
        assert_eq!(
            prompt.question.as_deref(),
            Some("Do you want to create wise-strolling-sketch-of-869da9f4-91a1-408d-8a62-51b964ae2023.md?")
        );
        assert_eq!(
            prompt.body,
            [
                "…-strolling-sketch-of-869da9f4-91a1-408d-8a62-51b964ae2023.md",
                "1 # Plan: Add README.md describing this folder",
                "2",
                "3 1. Inspect the folder's contents (`codex.txt`, `hello.txt`, `notes.txt`, `made-by-bash.txt`, `.claude/`) to see what each file is for.",
                "4 2. Draft `README.md` with a title, a one-line purpose statement, and a short list.",
                "5 3. Create `README.md` in the folder root and read it back to confirm it matches the actual contents.",
            ]
        );
        assert_eq!(
            prompt.options[1].label,
            "Yes, and allow Claude to edit files in its ~/.claude folder for this session"
        );
        assert_eq!(prompt.options[1].hint, "");
    }

    /// 框比画面高、上沿滚出了画面的覆盖确认：没有标题，diff 的续行重复 `+` 号。
    #[test]
    fn a_menu_taller_than_the_screen() {
        let screen = "
    -ns included and tone. Leave every other file untouched.
  3 +1. Inspect the folder for existing version markers, relea
    +se notes, or history.
  4 +2. Choose the Keep a Changelog layout with an `Unreleased
    +` section at the top. List entries under Added, Changed,
    +and Fixed headings.
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 Do you want to overwrite wise-cuddling-koala-of-b5e4f5cd-b32f
 -4414-9ca4-7a25002648b5.md?
 ❯ 1. Yes
   2. No
 ↑ 22 more lines
 Esc to cancel · Tab to amend
";
        let prompt = parse(screen).unwrap();
        assert_eq!(prompt.title, None);
        assert_eq!(
            prompt.question.as_deref(),
            Some("Do you want to overwrite wise-cuddling-koala-of-b5e4f5cd-b32f-4414-9ca4-7a25002648b5.md?")
        );
        assert_eq!(
            prompt.body,
            [
                "3 +1. Inspect the folder for existing version markers, release notes, or history.",
                "4 +2. Choose the Keep a Changelog layout with an `Unreleased` section at the top. List entries under Added, Changed, and Fixed headings.",
            ]
        );
    }

    #[test]
    fn trust_menu_without_numbers() {
        let screen = "
───────────────────────────────────────────────────────────────
 Accessing workspace:

 /tmp/work

 Security guide

 ❯ No, exit
   Yes, I trust this folder

 Enter to confirm · Esc to cancel
";
        let prompt = parse(screen).unwrap();
        assert!(!prompt.numbered);
        assert_eq!(prompt.question.as_deref(), Some("Security guide"));
        assert_eq!(prompt.options[1].label, "Yes, I trust this folder");
        assert_eq!(
            prompt.presses(1),
            [Press::Key("ArrowDown"), Press::Key("Enter")]
        );
    }

    #[test]
    fn the_input_box_is_not_a_menu() {
        let screen = "
⏺ Done.
───────────────────────────────────────────────────────────────
❯ Try \"refactor <filepath>\"
───────────────────────────────────────────────────────────────
  ⏸ manual mode on
";
        assert_eq!(parse(screen), None);
    }

    #[test]
    fn the_key_follows_the_menu() {
        let a = parse(QUESTION).unwrap();
        let b = parse(&QUESTION.replace("Graphite\n", "Slate\n")).unwrap();
        assert_eq!(a.key(), parse(QUESTION).unwrap().key());
        assert_ne!(a.key(), b.key());
    }
}
