//! OSC 分发：标题、cwd、超链接、语义提示符、剪贴板、颜色、通知、程序状态（7501）。

use kelp_core::{Appearance, ClipboardKind, NotifySource, ProgressState, Rgb, TermEvent};

use super::State;
use crate::base64;
use crate::storage::{RowFlags, Semantic};

/// 单条 OSC 8 URI 的长度上限，超过的忽略（链接本身照样关闭）。
const MAX_URI: usize = 8 * 1024;
/// OSC 8 的 id 参数长度上限。
const MAX_LINK_ID: usize = 256;

fn utf8(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// 标题的长度上限（字节）。
const MAX_TITLE: usize = 1024;
/// 通知标题和正文的长度上限（字节）。
const MAX_NOTIFY: usize = 4096;

/// 要交给 app 显示的文本（标题、通知）：去掉控制字符（C0、DEL、C1）和 bidi 控制字符，
/// 截到 `max` 字节以内（按字符边界）。和 OSC 7501 的 msg/title 同样处理：这些文本会出现在
/// tab、窗口标题和系统通知里，bidi 字符能把 `txt.exe` 显示成别的样子。
fn clean_text(b: &[u8], max: usize) -> String {
    let mut out = String::new();
    for c in String::from_utf8_lossy(b).chars() {
        if c.is_control() || super::status::is_bidi_control(c) {
            continue;
        }
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}

/// 通知的文字：`\t`、`\n`、`\r` 先换成空格（不然两行字会粘在一起），再按 [`clean_text`] 清理。
/// OSC 9、777 的原文里到不了这几个字符（解析器在 OSC 字符串里丢掉 C0），OSC 99 base64 解出来的
/// 文字里有。
fn clean_notify(text: &[u8], max: usize) -> String {
    let spaced: Vec<u8> = text
        .iter()
        .map(|&b| {
            if matches!(b, b'\t' | b'\n' | b'\r') {
                b' '
            } else {
                b
            }
        })
        .collect();
    clean_text(&spaced, max)
}

/// 同时挂着的 OSC 52 读取请求最多几个，再多的直接忽略。
const MAX_CLIPBOARD_READS: usize = 4;

/// `params[from..]` 用 `;` 拼回去（解析器按 `;` 切过，但载荷里可能本来就有 `;`）。
fn rest(params: &[&[u8]], from: usize) -> Vec<u8> {
    params
        .get(from..)
        .map(|p| p.join(&b';'))
        .unwrap_or_default()
}

/// `OSC 9;<n>` 的 n 是 1 到 12（写法规范，没有前导 0）：OSC 9 的子命令，不是通知正文。
/// 代价：正文恰好是这些数字、或者以 `1;` 到 `12;` 开头的通知会被吞掉。
fn is_subcommand(p: &[u8]) -> bool {
    std::str::from_utf8(p)
        .ok()
        .and_then(|s| s.parse::<u8>().ok().filter(|n| n.to_string() == s))
        .is_some_and(|n| (1..=12).contains(&n))
}

impl State {
    pub(crate) fn osc(&mut self, params: &[&[u8]], bell: bool) {
        let Some(&cmd) = params.first() else { return };
        let st: &[u8] = if bell { b"\x07" } else { b"\x1b\\" };
        match cmd {
            b"0" | b"1" | b"2" => {
                let text = clean_text(&rest(params, 1), MAX_TITLE);
                if cmd != b"2" {
                    self.icon_title = text.clone();
                    self.events.push(TermEvent::IconTitle(text.clone()));
                }
                if cmd != b"1" {
                    self.title = text.clone();
                    self.events.push(TermEvent::Title(text));
                }
            }
            b"4" => self.osc_palette(params, st),
            b"7" => {
                // 解不出合法路径（不是 file URL、解码后带控制或 bidi 字符、太长）整条忽略：
                // 路径会显示在 UI 上，也会被拿去开新 tab 的工作目录。
                if let Some((host, cwd)) = cwd_path(&utf8(&rest(params, 1))) {
                    // 主机名和路径一起换：裸路径时主机名清掉。
                    self.cwd_host = host;
                    self.cwd = Some(cwd.clone());
                    self.events.push(TermEvent::Cwd(cwd));
                }
            }
            b"8" => self.osc_hyperlink(params),
            b"9" => self.osc_9(params),
            b"10" | b"11" | b"12" => self.osc_dynamic_colors(params, st),
            b"52" => self.osc_clipboard(params, st),
            b"104" => self.osc_reset_palette(params),
            b"110" => self.osc_reset_dynamic(params, 10),
            b"111" => self.osc_reset_dynamic(params, 11),
            b"112" => self.osc_reset_dynamic(params, 12),
            b"99" => self.osc_99(params, st),
            b"133" => self.osc_semantic(params),
            b"777" => {
                if params.get(1) == Some(&&b"notify"[..]) {
                    let title = params
                        .get(2)
                        .map(|t| clean_notify(t, MAX_NOTIFY))
                        .filter(|t| !t.is_empty());
                    let body = clean_notify(&rest(params, 3), MAX_NOTIFY);
                    self.events.push(TermEvent::Notify {
                        title,
                        body,
                        source: NotifySource::Osc777,
                        silent: false,
                    });
                }
            }
            b"7501" => {
                let body = rest(params, 1);
                if body == b"?" {
                    self.reply(b"\x1b]");
                    self.reply(super::status::QUERY_REPLY.as_bytes());
                    self.reply(st);
                } else {
                    let changes = self.status.apply(&body);
                    self.status_seen |= !changes.is_empty();
                    self.events
                        .extend(changes.into_iter().map(TermEvent::ProgramStatus));
                }
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- OSC 8

    fn osc_hyperlink(&mut self, params: &[&[u8]]) {
        let id_param = params.get(1).and_then(|p| {
            utf8(p)
                .split(':')
                .find_map(|kv| kv.strip_prefix("id=").map(str::to_string))
        });
        let uri = rest(params, 2);
        let id_param = id_param.filter(|s| !s.is_empty());
        // id 参数过长整条忽略：它和 URI 一起存在终端级的表里，不计入 scrollback 的字节上限。
        let too_long =
            uri.len() > MAX_URI || id_param.as_ref().is_some_and(|s| s.len() > MAX_LINK_ID);
        let link = if uri.is_empty() || too_long {
            None
        } else {
            let uri = utf8(&uri);
            let incoming = uri.len() + id_param.as_ref().map_or(0, |s| s.len());
            let cells = if self.links.backing_off() {
                self.link_cells()
            } else {
                0
            };
            if self.links.needs_gc(incoming, cells) {
                self.collect_links();
            }
            self.links.intern(id_param.as_deref(), &uri)
        };
        self.screen_mut().cursor.link = link;
    }

    /// 回收没人用的超链接 id。回收完表还是满的（链接都还在用），就放弃 scrollback 里最老的那一半链接
    /// 的可点性再回收一次，给新链接腾地方：屏幕上的链接比翻不到的旧链接重要。每次放弃都让 scrollback 里
    /// 带链接的格子减半，这些格子都是输入写出来的，所以摊下来仍然是常数。
    fn collect_links(&mut self) {
        self.retain_used_links();
        if self.links.backing_off() {
            let old = self.primary.pages.history_link_cells();
            // 用户往回翻着看的时候，视口第一行所在的页及之后都不动。
            let pages = &self.primary.pages;
            let viewport_top = if self.alt_active {
                pages.history()
            } else {
                pages.history() - self.viewport_offset()
            };
            if old > 0
                && self
                    .primary
                    .pages
                    .drop_oldest_links(old.div_ceil(2), viewport_top)
                    > 0
            {
                self.retain_used_links();
            }
        }
    }

    /// 只保留两个屏幕的页和光标里出现过的超链接 id（保存的光标不带链接，见 save_cursor）。
    fn retain_used_links(&mut self) {
        let mut used = crate::storage::FxHashMap::<u32, ()>::default();
        for screen in [&self.primary, &self.alt] {
            screen
                .pages
                .for_each_page(|p| used.extend(p.link_ids().map(|id| (id, ()))));
            used.extend(screen.cursor.link.map(|id| (id, ())));
        }
        let cells = self.link_cells();
        self.links.retain(|id| used.contains_key(&id), cells);
    }

    /// 两个屏幕上带超链接的格子数。
    fn link_cells(&self) -> usize {
        self.primary.pages.link_cells() + self.alt.pages.link_cells()
    }

    // ---------------------------------------------------------------- OSC 133

    fn osc_semantic(&mut self, params: &[&[u8]]) {
        // 命令正好一个字母，后面只能跟 `;` 和选项，L 不带选项；否则整条忽略（libghostty
        // osc/parsers/semantic_prompt.zig）。宽松解析会把 "133;Ax" 这类当成提示符标记，弄乱命令边界。
        let Some(&&[kind]) = params.get(1) else {
            return;
        };
        if kind == b'L' && params.len() > 2 {
            return;
        }
        match kind {
            // 133;N 是"可能先结束上一条命令的 A"；kelp 不跟踪嵌套的命令，和 libghostty 一样当成 A。
            b'A' | b'N' => {
                self.semantic_fresh_line();
                self.semantic_prompt_start(params);
                // kitty 的扩展：shell 声明 resize 后会不会重画提示符。没写或者值不认识就不变。
                let redraw = params
                    .get(2..)
                    .unwrap_or_default()
                    .iter()
                    .find_map(|p| p.strip_prefix(b"redraw="));
                match redraw {
                    Some(b"1") => self.prompt_redraw = super::PromptRedraw::All,
                    Some(b"last") => self.prompt_redraw = super::PromptRedraw::Last,
                    Some(b"0") => self.prompt_redraw = super::PromptRedraw::Off,
                    _ => {}
                }
                self.events.push(TermEvent::PromptStart);
                // 回到提示符说明前一个程序已经结束（OSC 7501 规范的生命周期规则）。
                for change in self.status.end_of_program() {
                    self.events.push(TermEvent::ProgramStatus(change));
                }
            }
            b'L' => self.semantic_fresh_line(),
            // 显式的提示符开始，可以跟在 A 后面，也可以单独出现（比如续行提示符 P;k=s）。不发
            // PromptStart：它不表示上一个程序结束了。
            b'P' => self.semantic_prompt_start(params),
            b'B' => self.screen_mut().cursor.set_semantic(Semantic::Input),
            // 输入区，到行尾就结束：不发 133;C 的 shell 用它，回车换行后光标回到输出区（libghostty 的
            // end_prompt_start_input_terminate_eol）。不认的话，命令运行时 ⌘K 会当成在提示符上，宿主往
            // 正在跑的命令里写 ^L。
            b'I' => {
                let cursor = &mut self.screen_mut().cursor;
                cursor.set_semantic(Semantic::Input);
                cursor.input_ends_at_eol = true;
            }
            b'C' => {
                let screen = self.screen_mut();
                screen.cursor.set_semantic(Semantic::Output);
                // 133;C 落在第 0 列：这一行是命令输出的开头，不再算提示符。fish 没有 PS2，换行后才
                // 发 133;C，那一行先被 index 标成了续行（libghostty 的同一个启发式）。不清的话光标停在
                // 这一行时 ⌘K 会当成在提示符上，宿主往正在跑的命令里写 ^L。
                let y = screen.cursor.y;
                let flags = screen.pages.tail().rows[screen.row_index(y)].flags;
                if screen.cursor.x == 0 && flags.intersects(RowFlags::PROMPT_ROWS) {
                    screen.row_mut(y).row.flags.remove(RowFlags::PROMPT_ROWS);
                }
                self.events.push(TermEvent::CommandStart);
            }
            b'D' => {
                self.screen_mut().cursor.set_semantic(Semantic::Output);
                let exit_code = params
                    .get(2)
                    .and_then(|p| std::str::from_utf8(p).ok()?.parse().ok());
                self.events.push(TermEvent::CommandFinished { exit_code });
                self.reset_keyboard_modes();
            }
            // 不认识的字母，libghostty 整条判为 invalid：不算用过 OSC 133，快照不报语义区。
            _ => return,
        }
        self.semantic_seen = true;
    }

    /// 133;L，A 和 N 也先做一次：光标不在第 0 列就回车换行，提示符从新的一行开始（规范原文 "First
    /// do a fresh-line"，libghostty 的 semanticPromptFreshLine）。pending wrap 时光标在最后一列，也
    /// 换行，而且是硬换行，上一行不标软换行。
    fn semantic_fresh_line(&mut self) {
        if self.screen().cursor.x != 0 {
            self.carriage_return();
            self.index();
        }
    }

    /// 光标进入提示符，光标行按 `k=` 标成提示符（i、r 和缺省）或续行（c、s），和 libghostty 的
    /// cursorSetSemanticContent 一样。续行不算提示符的开头，跳转提示符时不停在那里。
    fn semantic_prompt_start(&mut self, params: &[&[u8]]) {
        let kind = params
            .get(2..)
            .unwrap_or_default()
            .iter()
            .find_map(|p| p.strip_prefix(b"k="));
        let mark = match kind {
            Some(b"c" | b"s") => RowFlags::PROMPT_CONT,
            _ => RowFlags::PROMPT,
        };
        let screen = self.screen_mut();
        let y = screen.cursor.y;
        screen.cursor.set_semantic(Semantic::Prompt);
        let flags = &mut screen.row_mut(y).row.flags;
        flags.remove(RowFlags::PROMPT_ROWS);
        flags.insert(mark);
    }

    // ---------------------------------------------------------------- OSC 52

    fn osc_clipboard(&mut self, params: &[&[u8]], st: &[u8]) {
        let (Some(sel), Some(data)) = (params.get(1), params.get(2)) else {
            return;
        };
        let kind = if sel.iter().any(|&c| c == b'p' || c == b's') && !sel.contains(&b'c') {
            ClipboardKind::Primary
        } else {
            ClipboardKind::Clipboard
        };
        if *data == b"?" {
            // 同时挂着的读取请求有上限：app 那边每个请求都要用户授权，堆太多没有意义。
            if self.clipboard.allow_read && self.clipboard_reads.len() < MAX_CLIPBOARD_READS {
                let st: &'static [u8] = if st == b"\x07" { b"\x07" } else { b"\x1b\\" };
                self.clipboard_reads.push((kind, st));
                self.events.push(TermEvent::ClipboardLoad { kind });
            }
            return;
        }
        if !self.clipboard.allow_write {
            return;
        }
        let Some(bytes) = base64::decode(data) else {
            return;
        };
        if bytes.len() > self.clipboard.max_bytes {
            return;
        }
        self.events
            .push(TermEvent::ClipboardStore { kind, data: bytes });
    }

    /// 应答最早一个还没应答的同种读取请求；没有就什么也不发。
    pub(crate) fn clipboard_reply(&mut self, kind: ClipboardKind, data: &[u8]) {
        let Some(i) = self.clipboard_reads.iter().position(|(k, _)| *k == kind) else {
            return;
        };
        let (_, st) = self.clipboard_reads.remove(i);
        let sel = match kind {
            ClipboardKind::Clipboard => "c",
            ClipboardKind::Primary => "p",
        };
        let reply = format!("\x1b]52;{sel};{}", base64::encode(data));
        self.reply(reply.as_bytes());
        self.reply(st);
    }

    // ---------------------------------------------------------------- OSC 9

    fn osc_9(&mut self, params: &[&[u8]]) {
        if params.get(1) == Some(&&b"4"[..]) {
            // ConEmu 进度。收到过 OSC 7501 之后忽略（规范：7501 优先）。
            if self.status_seen {
                return;
            }
            let num = |i: usize| {
                params
                    .get(i)
                    .and_then(|p| std::str::from_utf8(p).ok()?.parse::<u8>().ok())
            };
            let pr = num(3).map(|p| p.min(100));
            let state = match num(2).unwrap_or(0) {
                0 => ProgressState::Clear,
                // 没带百分比或者解不出（有的程序发 `1;-1`）：只知道在忙。
                1 => pr.map_or(ProgressState::Indeterminate, ProgressState::Set),
                2 => ProgressState::Error(pr),
                3 => ProgressState::Indeterminate,
                4 => ProgressState::Paused(pr),
                _ => return,
            };
            self.progress_shown = state != ProgressState::Clear;
            self.events.push(TermEvent::Progress(state));
        } else if params.get(1).is_some_and(|p| is_subcommand(p)) {
            // 9;1 到 9;12 是 OSC 9 的子命令（设目录、跳转之类），不是通知。不认，也不弹。
        } else {
            let body = clean_notify(&rest(params, 1), MAX_NOTIFY);
            self.events.push(TermEvent::Notify {
                title: None,
                body,
                source: NotifySource::Osc9,
                silent: false,
            });
        }
    }

    // ---------------------------------------------------------------- OSC 99

    fn osc_99(&mut self, params: &[&[u8]], st: &[u8]) {
        let Some(meta) = params.get(1) else { return };
        match self.notifications.apply(meta, &rest(params, 2)) {
            super::notify::Action::Nothing => {}
            super::notify::Action::Reply(reply) => {
                self.reply(b"\x1b]");
                self.reply(reply.as_bytes());
                self.reply(st);
            }
            super::notify::Action::Notify {
                title,
                body,
                silent,
            } => {
                let title = clean_notify(title.as_bytes(), MAX_NOTIFY);
                let body = clean_notify(body.as_bytes(), MAX_NOTIFY);
                if title.is_empty() && body.is_empty() {
                    return;
                }
                self.events.push(TermEvent::Notify {
                    title: (!title.is_empty()).then_some(title),
                    body,
                    source: NotifySource::Osc99,
                    silent,
                });
            }
        }
    }

    // ---------------------------------------------------------------- 颜色

    /// OSC 10/11/12：一条序列可以依次设置或查询 10、11、12（`OSC 10;fg;bg;cursor`）。颜色解析失败时
    /// 后面的都不处理。
    fn osc_dynamic_colors(&mut self, params: &[&[u8]], st: &[u8]) {
        let first = match params[0] {
            b"10" => 10,
            b"11" => 11,
            _ => 12,
        };
        let body = rest(params, 1);
        for (which, spec) in (first..=12).zip(color_fields(&body)) {
            if spec == b"?" {
                let c = self.dynamic(which);
                self.reply(format!("\x1b]{which};{}", color_spec(c)).as_bytes());
                self.reply(st);
            } else if let Some(c) = parse_color(spec) {
                self.set_dynamic(which, Some(c));
            } else {
                return;
            }
        }
    }

    fn dynamic(&self, which: u16) -> Rgb {
        match which {
            10 => self.palette.fg,
            11 => self.palette.bg,
            _ => self.palette.cursor.unwrap_or(self.palette.fg),
        }
    }

    /// 设置 10/11/12，`None` 表示恢复默认。
    fn set_dynamic(&mut self, which: u16, color: Option<Rgb>) {
        let d = &self.default_palette;
        match which {
            10 => self.palette.fg = color.unwrap_or(d.fg),
            11 => self.palette.bg = color.unwrap_or(d.bg),
            _ => self.palette.cursor = color.or(d.cursor),
        }
        self.full_damage = true;
    }

    /// OSC 110/111/112：恢复 10/11/12 的默认值。带了参数时整条忽略。
    fn osc_reset_dynamic(&mut self, params: &[&[u8]], which: u16) {
        if color_fields(&rest(params, 1)).next().is_none() {
            self.set_dynamic(which, None);
        }
    }

    /// OSC 4;n;spec[;n;spec...]，spec 为 `?` 时查询。序号或颜色解析失败时后面的都不处理。
    /// 一条最多应答 [`MAX_PALETTE_QUERIES`] 项。
    fn osc_palette(&mut self, params: &[&[u8]], st: &[u8]) {
        let body = rest(params, 1);
        let mut fields = color_fields(&body);
        let mut queries = 0;
        while let (Some(idx), Some(spec)) = (fields.next(), fields.next()) {
            let Some(i) = color_index(idx).filter(|&i| i <= MAX_SPECIAL) else {
                return;
            };
            let i = u8::try_from(i).ok();
            if spec == b"?" {
                if let Some(i) = i
                    && queries < MAX_PALETTE_QUERIES
                {
                    queries += 1;
                    let c = self.palette.indexed[i as usize];
                    self.reply(format!("\x1b]4;{i};{}", color_spec(c)).as_bytes());
                    self.reply(st);
                }
                continue;
            }
            let Some(c) = parse_color(spec) else { return };
            if let Some(i) = i {
                self.palette.indexed[i as usize] = c;
                self.full_damage = true;
            }
        }
    }

    /// OSC 104[;n...]：恢复调色板项。一个有效序号都没有时（包括不带参数）全部恢复。
    fn osc_reset_palette(&mut self, params: &[&[u8]]) {
        let body = rest(params, 1);
        let mut any = false;
        for i in color_fields(&body).filter_map(color_index) {
            if let Ok(i) = u8::try_from(i) {
                self.palette.indexed[i as usize] = self.default_palette.indexed[i as usize];
                any = true;
            } else if i <= MAX_SPECIAL {
                any = true;
            }
        }
        if !any {
            self.palette.indexed = self.default_palette.indexed;
        }
        self.full_damage = true;
    }

    /// `CSI ? 996 n` 的应答和 mode 2031 的通知：报主题（`set_palette` 给的）的明暗，不看系统外观，
    /// 也不看程序用 OSC 11 改过的背景。
    pub(crate) fn color_scheme_report(&self) -> &'static [u8] {
        match self.default_palette.appearance {
            Appearance::Dark => b"\x1b[?997;1n",
            Appearance::Light => b"\x1b[?997;2n",
        }
    }
}

/// 一条 OSC 4 最多应答几项查询：够把整个调色板查一遍。不设上限时，一条接近 OSC 长度上限的
/// `OSC 4;0;?;0;?…` 一次要写出 8 MiB 应答（M2 复查，差异清单 palette-query-cap）。
const MAX_PALETTE_QUERIES: usize = 256;

/// OSC 4/104 里 xterm 的特殊颜色（粗体、下划线、闪烁、反显、斜体）占 256–260。kelp 不支持这些颜色，
/// 但和 libghostty 一样把它们当成合法序号：跳过这一项，接着处理后面的。
const MAX_SPECIAL: u16 = 260;

/// 颜色命令的字段：按 `;` 切开，空字段跳过（和 libghostty 一样）。
fn color_fields(body: &[u8]) -> impl Iterator<Item = &[u8]> {
    body.split(|&b| b == b';').filter(|f| !f.is_empty())
}

/// 调色板序号：只认十进制数字（不认 `+`），不超过 511（xterm 的 9 位序号空间）。
fn color_index(s: &[u8]) -> Option<u16> {
    if s.is_empty() {
        return None;
    }
    s.iter()
        .try_fold(0u16, |n, &d| {
            d.is_ascii_digit()
                .then(|| n.checked_mul(10)?.checked_add(u16::from(d - b'0')))?
        })
        .filter(|&n| n <= 511)
}

/// xterm 风格的颜色应答：`rgb:rrrr/gggg/bbbb`。
fn color_spec(c: Rgb) -> String {
    format!(
        "rgb:{:02x}{:02x}/{:02x}{:02x}/{:02x}{:02x}",
        c.r, c.r, c.g, c.g, c.b, c.b
    )
}

/// 解析 `rgb:R/G/B`、`#RGB`、`#RRGGBB`、`#RRRGGGBBB`、`#RRRRGGGGBBBB` 和不带 `#` 的 `RGB`、`RRGGBB`，
/// 首尾的空格和 tab 忽略。每个分量 1–4 位十六进制，按位数等比放大到 8 位（`#fff` 是白色），这一点和
/// libghostty 一样，和 X11 取高位的做法不同。X11 颜色名和 `rgbi:` 不支持。
pub(crate) fn parse_color(spec: &[u8]) -> Option<Rgb> {
    let blank = |b: &u8| matches!(b, b' ' | b'\t');
    let start = spec.iter().position(|b| !blank(b)).unwrap_or(spec.len());
    let end = spec
        .iter()
        .rposition(|b| !blank(b))
        .map_or(start, |e| e + 1);
    let s = &spec[start..end];
    let scale = |h: &[u8]| -> Option<u8> {
        if h.is_empty() || h.len() > 4 || !h.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let v = u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()?;
        let max = (1u32 << (4 * h.len())) - 1;
        Some((v * 255 / max) as u8)
    };
    let three = |h: &[u8]| -> Option<Rgb> {
        if h.is_empty() || !h.len().is_multiple_of(3) {
            return None;
        }
        let n = h.len() / 3;
        Some(Rgb::new(
            scale(&h[..n])?,
            scale(&h[n..2 * n])?,
            scale(&h[2 * n..])?,
        ))
    };
    if let Some(hex) = s.strip_prefix(b"#") {
        return three(hex);
    }
    if s.len() == 3 || s.len() == 6 {
        return three(s);
    }
    let mut it = s.strip_prefix(b"rgb:")?.split(|&b| b == b'/');
    let (r, g, b) = (scale(it.next()?)?, scale(it.next()?)?, scale(it.next()?)?);
    it.next().is_none().then_some(Rgb::new(r, g, b))
}

/// 路径最长多少字节（macOS 的 PATH_MAX 是 1024，Linux 是 4096）。
const MAX_CWD: usize = 4096;

/// 主机名最长多少字节（DNS 名字的上限）。
const MAX_CWD_HOST: usize = 255;

/// OSC 7 的载荷换成（主机名，工作目录）：`file://host/path`、`kitty-shell-cwd://host/path`，或者直接
/// 给的绝对路径（没有主机名）。空主机名（`file:///path`）也是 None；主机名的百分号编码原样保留。
/// 路径解码后、或者主机名带控制字符（包括 `%00`）或 bidi 字符，路径超过 [`MAX_CWD`]、主机名超过
/// [`MAX_CWD_HOST`] 时，整条返回 None。
fn cwd_path(url: &str) -> Option<(Option<String>, String)> {
    let (host, path) = if url.starts_with('/') {
        (None, url.to_string())
    } else {
        let (host, path) = file_url_path(url)?;
        (Some(host).filter(|h| !h.is_empty()), path)
    };
    let bad = |s: &str| {
        s.chars()
            .any(|c| c.is_control() || super::status::is_bidi_control(c))
    };
    if bad(&path) || path.len() > MAX_CWD {
        return None;
    }
    if let Some(h) = &host
        && (bad(h) || h.len() > MAX_CWD_HOST)
    {
        return None;
    }
    Some((host.map(str::to_string), path))
}

/// `file://host/path` 拆成主机名（原样）和路径（百分号解码）。不是 file URL 时返回 None。
fn file_url_path(url: &str) -> Option<(&str, String)> {
    let rest = url
        .strip_prefix("file://")
        .or_else(|| url.strip_prefix("kitty-shell-cwd://"))?;
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    let mut out = Vec::with_capacity(path.len());
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).ok()?, 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some((host, String::from_utf8(out).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        assert_eq!(parse_color(b"rgb:ff/80/00"), Some(Rgb::new(255, 128, 0)));
        assert_eq!(
            parse_color(b"rgb:ffff/0000/8080"),
            Some(Rgb::new(255, 0, 128))
        );
        assert_eq!(parse_color(b"rgb:f/0/8"), Some(Rgb::new(255, 0, 136)));
        assert_eq!(parse_color(b"#1e1e2e"), Some(Rgb::new(0x1e, 0x1e, 0x2e)));
        assert_eq!(parse_color(b"#fff"), Some(Rgb::new(0xff, 0xff, 0xff)));
        assert_eq!(parse_color(b"#800"), Some(Rgb::new(0x88, 0, 0)));
        assert_eq!(parse_color(b" 0f0\t"), Some(Rgb::new(0, 0xff, 0)));
        assert_eq!(parse_color(b"rgb:+f/0/0"), None);
        assert_eq!(parse_color(b""), None);
        assert_eq!(parse_color(b"red"), None);
        assert_eq!(color_spec(Rgb::new(0x1e, 0, 0xff)), "rgb:1e1e/0000/ffff");
    }

    #[test]
    fn file_urls() {
        let parts = |url| file_url_path(url).map(|(h, p)| (h.to_string(), p));
        assert_eq!(
            parts("file://mac.local/Users/a/my%20dir"),
            Some(("mac.local".into(), "/Users/a/my dir".into()))
        );
        assert_eq!(parts("file:///tmp"), Some(("".into(), "/tmp".into())));
        assert_eq!(parts("https://x/y"), None);
        assert_eq!(
            parts("kitty-shell-cwd://h/a"),
            Some(("h".into(), "/a".into()))
        );
    }

    /// 主机名和路径一起返回：空主机名、裸路径没有主机名；主机名的百分号编码不解码；主机名带控制字符、
    /// bidi 字符或太长时整条拒收。
    #[test]
    fn cwd_hosts() {
        let host = |url: &str| cwd_path(url).map(|(h, _)| h);
        assert_eq!(host("file://mac.local/x"), Some(Some("mac.local".into())));
        assert_eq!(host("kitty-shell-cwd://box/x"), Some(Some("box".into())));
        assert_eq!(host("file:///x"), Some(None));
        assert_eq!(host("/x"), Some(None));
        assert_eq!(host("file://my%20host/x"), Some(Some("my%20host".into())));
        for bad in [
            "file://a\x1bb/x",
            "file://a\u{202e}b/x",
            "file://a\u{85}b/x",
        ] {
            assert_eq!(cwd_path(bad), None, "{bad:?}");
        }
        let long = format!("file://{}/x", "h".repeat(MAX_CWD_HOST + 1));
        assert_eq!(cwd_path(&long), None);
        let ok = format!("file://{}/x", "h".repeat(MAX_CWD_HOST));
        assert!(cwd_path(&ok).is_some());
    }

    /// 回归（M2 审查问题 4）：解码后带控制字符、bidi 字符的路径整条拒收。
    #[test]
    fn cwd_rejects_control_characters() {
        let path = |url| cwd_path(url).map(|(_, p)| p);
        assert_eq!(path("file://h/tmp/a%20b").as_deref(), Some("/tmp/a b"));
        assert_eq!(path("/plain/path").as_deref(), Some("/plain/path"));
        for bad in [
            "file://h/tmp/a%00b",
            "file://h/tmp/%0a",
            "file://h/tmp/%1b[31m",
            "file://h/tmp/%c2%85",
            "file://h/tmp/%e2%80%ae",
            "file://h/tmp/%ff",
            "relative/path",
            "https://x/y",
        ] {
            assert_eq!(cwd_path(bad), None, "{bad}");
        }
        assert_eq!(cwd_path(&format!("/{}", "a".repeat(MAX_CWD))), None);
    }
}
