//! OSC 分发：标题、cwd、超链接、语义提示符、剪贴板、颜色、通知、程序状态（7501）。

use kelp_core::{ClipboardKind, NotifySource, ProgressState, Rgb, TermEvent};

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

/// 同时挂着的 OSC 52 读取请求最多几个，再多的直接忽略。
const MAX_CLIPBOARD_READS: usize = 4;

/// `params[from..]` 用 `;` 拼回去（解析器按 `;` 切过，但载荷里可能本来就有 `;`）。
fn rest(params: &[&[u8]], from: usize) -> Vec<u8> {
    params
        .get(from..)
        .map(|p| p.join(&b';'))
        .unwrap_or_default()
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
                if let Some(cwd) = cwd_path(&utf8(&rest(params, 1))) {
                    self.cwd = Some(cwd.clone());
                    self.events.push(TermEvent::Cwd(cwd));
                }
            }
            b"8" => self.osc_hyperlink(params),
            b"9" => self.osc_9(params),
            b"10" | b"11" | b"12" => self.osc_dynamic_colors(params, st),
            b"52" => self.osc_clipboard(params, st),
            b"104" => self.osc_reset_palette(params),
            b"110" => self.set_dynamic(10, None),
            b"111" => self.set_dynamic(11, None),
            b"112" => self.set_dynamic(12, None),
            b"133" => self.osc_semantic(params),
            b"777" => {
                if params.get(1) == Some(&&b"notify"[..]) {
                    let title = params
                        .get(2)
                        .map(|t| clean_text(t, MAX_NOTIFY))
                        .filter(|t| !t.is_empty());
                    let body = clean_text(&rest(params, 3), MAX_NOTIFY);
                    self.events.push(TermEvent::Notify {
                        title,
                        body,
                        source: NotifySource::Osc777,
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
                pages.history() - self.viewport_offset.min(pages.history())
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

    /// 只保留两个屏幕的页、光标和保存的光标里出现过的超链接 id。
    fn retain_used_links(&mut self) {
        let mut used = crate::storage::FxHashMap::<u32, ()>::default();
        for screen in [&self.primary, &self.alt] {
            screen
                .pages
                .for_each_page(|p| used.extend(p.link_ids().map(|id| (id, ()))));
            used.extend(screen.cursor.link.map(|id| (id, ())));
            used.extend(screen.saved.and_then(|s| s.cursor.link).map(|id| (id, ())));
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
        let Some(kind) = params.get(1).and_then(|p| p.first()) else {
            return;
        };
        self.semantic_seen = true;
        match kind {
            b'A' => {
                let screen = self.screen_mut();
                let y = screen.cursor.y;
                screen.cursor.semantic = Semantic::Prompt;
                screen.row_mut(y).row.flags.insert(RowFlags::PROMPT);
                self.events.push(TermEvent::PromptStart);
                // 回到提示符说明前一个程序已经结束（OSC 7501 规范的生命周期规则）。
                for change in self.status.end_of_program() {
                    self.events.push(TermEvent::ProgramStatus(change));
                }
            }
            b'B' => self.screen_mut().cursor.semantic = Semantic::Input,
            b'C' => {
                self.screen_mut().cursor.semantic = Semantic::Output;
                self.events.push(TermEvent::CommandStart);
            }
            b'D' => {
                self.screen_mut().cursor.semantic = Semantic::Output;
                let exit_code = params
                    .get(2)
                    .and_then(|p| std::str::from_utf8(p).ok()?.parse().ok());
                self.events.push(TermEvent::CommandFinished { exit_code });
                self.reset_keyboard_modes();
            }
            _ => {}
        }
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
                1 => ProgressState::Set(pr.unwrap_or(0)),
                2 => ProgressState::Error(pr),
                3 => ProgressState::Indeterminate,
                4 => ProgressState::Paused(pr),
                _ => return,
            };
            self.events.push(TermEvent::Progress(state));
        } else {
            let body = clean_text(&rest(params, 1), MAX_NOTIFY);
            self.events.push(TermEvent::Notify {
                title: None,
                body,
                source: NotifySource::Osc9,
            });
        }
    }

    // ---------------------------------------------------------------- 颜色

    /// OSC 10/11/12：一条序列可以依次设置或查询 10、11、12（`OSC 10;fg;bg;cursor`）。
    fn osc_dynamic_colors(&mut self, params: &[&[u8]], st: &[u8]) {
        let first: u16 = std::str::from_utf8(params[0])
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(10);
        for (i, spec) in params[1..].iter().enumerate() {
            let which = first + i as u16;
            if which > 12 {
                break;
            }
            if *spec == b"?" {
                let c = self.dynamic(which);
                self.reply(format!("\x1b]{which};{}", color_spec(c)).as_bytes());
                self.reply(st);
            } else if let Some(c) = parse_color(spec) {
                self.set_dynamic(which, Some(c));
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

    /// 设置 10/11/12，`None` 表示恢复默认（OSC 110/111/112）。
    fn set_dynamic(&mut self, which: u16, color: Option<Rgb>) {
        let d = &self.default_palette;
        match which {
            10 => self.palette.fg = color.unwrap_or(d.fg),
            11 => self.palette.bg = color.unwrap_or(d.bg),
            _ => self.palette.cursor = color.or(d.cursor),
        }
        self.full_damage = true;
    }

    /// OSC 4;n;spec[;n;spec...]，spec 为 `?` 时查询。
    fn osc_palette(&mut self, params: &[&[u8]], st: &[u8]) {
        for pair in params[1..].chunks(2) {
            let [idx, spec] = pair else { return };
            let Some(i) = std::str::from_utf8(idx)
                .ok()
                .and_then(|s| s.parse::<u8>().ok())
            else {
                return;
            };
            if *spec == b"?" {
                let c = self.palette.indexed[i as usize];
                self.reply(format!("\x1b]4;{i};{}", color_spec(c)).as_bytes());
                self.reply(st);
            } else if let Some(c) = parse_color(spec) {
                self.palette.indexed[i as usize] = c;
                self.full_damage = true;
            }
        }
    }

    /// OSC 104[;n...]：恢复调色板项，不带参数时全部恢复。
    fn osc_reset_palette(&mut self, params: &[&[u8]]) {
        let indices: Vec<u8> = params[1..]
            .iter()
            .filter_map(|p| std::str::from_utf8(p).ok()?.parse().ok())
            .collect();
        if params.len() <= 1 || (params.len() == 2 && params[1].is_empty()) {
            self.palette.indexed = self.default_palette.indexed;
        } else {
            for i in indices {
                self.palette.indexed[i as usize] = self.default_palette.indexed[i as usize];
            }
        }
        self.full_damage = true;
    }
}

/// xterm 风格的颜色应答：`rgb:rrrr/gggg/bbbb`。
fn color_spec(c: Rgb) -> String {
    format!(
        "rgb:{:02x}{:02x}/{:02x}{:02x}/{:02x}{:02x}",
        c.r, c.r, c.g, c.g, c.b, c.b
    )
}

/// 解析 `rgb:R/G/B`（每个分量 1–4 位十六进制）和 `#RGB`、`#RRGGBB`、`#RRRGGGBBB`、`#RRRRGGGGBBBB`。
/// X11 颜色名不支持。
pub(crate) fn parse_color(spec: &[u8]) -> Option<Rgb> {
    let s = std::str::from_utf8(spec).ok()?;
    let scale = |h: &str| -> Option<u8> {
        if h.is_empty() || h.len() > 4 {
            return None;
        }
        let v = u32::from_str_radix(h, 16).ok()?;
        let max = (1u32 << (4 * h.len())) - 1;
        Some((v * 255 / max) as u8)
    };
    if let Some(rest) = s.strip_prefix("rgb:") {
        let mut it = rest.split('/');
        let (r, g, b) = (scale(it.next()?)?, scale(it.next()?)?, scale(it.next()?)?);
        return it.next().is_none().then_some(Rgb::new(r, g, b));
    }
    let hex = s.strip_prefix('#')?;
    if hex.is_empty() || hex.len() % 3 != 0 || hex.len() > 12 {
        return None;
    }
    let n = hex.len() / 3;
    // X11 的 #RGB 是左移（不是复制），取每个分量的最高 8 位。
    let comp = |i: usize| -> Option<u8> {
        let v = u32::from_str_radix(&hex[i * n..(i + 1) * n], 16).ok()?;
        Some(if n * 4 >= 8 {
            (v >> (n * 4 - 8)) as u8
        } else {
            (v << (8 - n * 4)) as u8
        })
    };
    Some(Rgb::new(comp(0)?, comp(1)?, comp(2)?))
}

/// 路径最长多少字节（macOS 的 PATH_MAX 是 1024，Linux 是 4096）。
const MAX_CWD: usize = 4096;

/// OSC 7 的载荷换成工作目录：`file://host/path`、`kitty-shell-cwd://host/path`，或者直接给的绝对路径。
/// 解码后带控制字符（包括 `%00`）或 bidi 字符、或者超过 [`MAX_CWD`] 时返回 None。
fn cwd_path(url: &str) -> Option<String> {
    let path = if url.starts_with('/') {
        url.to_string()
    } else {
        file_url_path(url)?
    };
    let bad = path
        .chars()
        .any(|c| c.is_control() || super::status::is_bidi_control(c));
    (!bad && path.len() <= MAX_CWD).then_some(path)
}

/// `file://host/path` 里的路径（百分号解码）。不是 file URL 时返回 None。
fn file_url_path(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("file://")
        .or_else(|| url.strip_prefix("kitty-shell-cwd://"))?;
    let path = &rest[rest.find('/')?..];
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
    String::from_utf8(out).ok()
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
        assert_eq!(parse_color(b"#fff"), Some(Rgb::new(0xf0, 0xf0, 0xf0)));
        assert_eq!(parse_color(b"red"), None);
        assert_eq!(color_spec(Rgb::new(0x1e, 0, 0xff)), "rgb:1e1e/0000/ffff");
    }

    #[test]
    fn file_urls() {
        assert_eq!(
            file_url_path("file://mac.local/Users/a/my%20dir").as_deref(),
            Some("/Users/a/my dir")
        );
        assert_eq!(file_url_path("file:///tmp").as_deref(), Some("/tmp"));
        assert_eq!(file_url_path("https://x/y"), None);
        assert_eq!(
            file_url_path("kitty-shell-cwd://h/a").as_deref(),
            Some("/a")
        );
    }

    /// 回归（M2 审查问题 4）：解码后带控制字符、bidi 字符的路径整条拒收。
    #[test]
    fn cwd_rejects_control_characters() {
        assert_eq!(cwd_path("file://h/tmp/a%20b").as_deref(), Some("/tmp/a b"));
        assert_eq!(cwd_path("/plain/path").as_deref(), Some("/plain/path"));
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
