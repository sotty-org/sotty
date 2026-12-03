//! 控制序列切分：从字节流里找出 OSC、CSI、DCS 和 APC/PM/SOS 字符串。
//!
//! 这不是完整的 VT 解析器，只做到"能把序列边界切对"，用于 `sotty-rec info`
//! 统计 OSC、列出探测序列，以及在测试里检查录制内容。状态跨 [`Scanner::feed`] 调用保留，
//! 所以序列被切在两个输出事件之间也能识别。

use crate::probe::Terminator;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

/// 单条序列最多保存的原文字节数。超出部分丢弃，并把 [`Seq::truncated`] 置位（如 OSC 52、kitty 图片）。
pub const MAX_SEQ_BYTES: usize = 4096;

/// 序列种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SeqKind {
    /// `ESC ] ... ST`
    Osc,
    /// `ESC [ ... final`
    Csi,
    /// `ESC P ... ST`
    Dcs,
    /// `ESC _ ... ST`、`ESC ^ ... ST`、`ESC X ... ST`
    Apc,
}

/// 一条完整的控制序列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seq {
    pub kind: SeqKind,
    /// 序列原文，包括引导字节和终止符（被截断时只有前 [`MAX_SEQ_BYTES`] 字节）。
    pub raw: Vec<u8>,
    /// 引导符和终止符之间的内容。CSI 包括参数、中间字节和 final 字节。
    pub body: Vec<u8>,
    /// 字符串类序列（OSC/DCS/APC）的终止符；CSI 为 `None`。
    pub terminator: Option<Terminator>,
    /// 原文是否被截断。
    pub truncated: bool,
}

impl Seq {
    /// OSC 编号（第一个 `;` 前的数字）。没有 `;` 时整个 body 是编号。非 OSC 或非数字返回 `None`。
    pub fn osc_number(&self) -> Option<u32> {
        if self.kind != SeqKind::Osc {
            return None;
        }
        let end = self
            .body
            .iter()
            .position(|&b| b == b';')
            .unwrap_or(self.body.len());
        std::str::from_utf8(&self.body[..end]).ok()?.parse().ok()
    }

    /// OSC 编号后面的负载（第一个 `;` 之后）。
    pub fn osc_payload(&self) -> &[u8] {
        match self.body.iter().position(|&b| b == b';') {
            Some(p) => &self.body[p + 1..],
            None => &[],
        }
    }

    /// CSI 的 final 字节。
    pub fn csi_final(&self) -> Option<u8> {
        if self.kind == SeqKind::Csi {
            self.body.last().copied()
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Esc,
    Csi,
    Str(SeqKind),
    StrEsc(SeqKind),
}

/// 有状态的序列切分器。
#[derive(Debug)]
pub struct Scanner {
    state: State,
    raw: Vec<u8>,
    body: Vec<u8>,
    truncated: bool,
}

impl Default for Scanner {
    fn default() -> Self {
        Scanner {
            state: State::Ground,
            raw: Vec::new(),
            body: Vec::new(),
            truncated: false,
        }
    }
}

impl Scanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂一块字节，返回其中结束的序列。未结束的序列留到下一次。
    pub fn feed(&mut self, input: &[u8]) -> Vec<Seq> {
        let mut out = Vec::new();
        for &b in input {
            self.step(b, &mut out);
        }
        out
    }

    fn start(&mut self, state: State) {
        self.state = state;
        self.raw.clear();
        self.body.clear();
        self.truncated = false;
        self.raw.extend_from_slice(&[ESC, 0]);
    }

    fn push(&mut self, b: u8, into_body: bool) {
        if self.raw.len() < MAX_SEQ_BYTES {
            self.raw.push(b);
            if into_body {
                self.body.push(b);
            }
        } else {
            self.truncated = true;
        }
    }

    fn emit(&mut self, kind: SeqKind, terminator: Option<Terminator>, out: &mut Vec<Seq>) {
        out.push(Seq {
            kind,
            raw: std::mem::take(&mut self.raw),
            body: std::mem::take(&mut self.body),
            terminator,
            truncated: self.truncated,
        });
        self.state = State::Ground;
    }

    fn step(&mut self, b: u8, out: &mut Vec<Seq>) {
        match self.state {
            State::Ground => {
                if b == ESC {
                    self.state = State::Esc;
                }
            }
            State::Esc => {
                let next = match b {
                    b'[' => Some(State::Csi),
                    b']' => Some(State::Str(SeqKind::Osc)),
                    b'P' => Some(State::Str(SeqKind::Dcs)),
                    b'_' | b'^' | b'X' => Some(State::Str(SeqKind::Apc)),
                    ESC => return,
                    _ => None,
                };
                match next {
                    Some(s) => {
                        self.start(s);
                        self.raw[1] = b;
                    }
                    None => self.state = State::Ground,
                }
            }
            State::Csi => match b {
                0x40..=0x7e => {
                    self.push(b, true);
                    self.emit(SeqKind::Csi, None, out);
                }
                0x20..=0x3f => self.push(b, true),
                ESC => self.state = State::Esc,
                CAN | SUB => self.state = State::Ground,
                // 其他 C0 控制字符在 CSI 中间会被执行，不影响序列本身。
                _ => {}
            },
            State::Str(kind) => match b {
                BEL if kind == SeqKind::Osc => {
                    self.push(b, false);
                    self.emit(kind, Some(Terminator::Bel), out);
                }
                ESC => self.state = State::StrEsc(kind),
                CAN | SUB => self.state = State::Ground,
                _ => self.push(b, true),
            },
            State::StrEsc(kind) => {
                if b == b'\\' {
                    self.push(ESC, false);
                    self.push(b, false);
                    self.emit(kind, Some(Terminator::St), out);
                } else {
                    // 字符串被新的 ESC 序列打断：丢掉当前字符串，按新序列处理这个字节。
                    self.state = State::Esc;
                    self.step(b, out);
                }
            }
        }
    }
}

/// 解析 OSC 7501 负载（`7501;` 之后的部分），按 `:` 切分成 `key=value` 对。
/// 没有 `=` 的项（比如查询应答开头的 `?`）返回空 value。
pub fn parse_osc7501(payload: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(payload);
    text.split(':')
        .filter(|s| !s.is_empty())
        .map(|item| match item.split_once('=') {
            Some((k, v)) => (k.to_string(), v.to_string()),
            None => (item.to_string(), String::new()),
        })
        .collect()
}

/// 把字节转成便于阅读的转义文本：ESC 写成 `\e`，BEL 写成 `\a`，其他控制字符和非法 UTF-8 写成 `\xNN`。
/// 超过 `max_chars` 个字符时截断并追加 `…`。
pub fn escape_bytes(bytes: &[u8], max_chars: usize) -> String {
    let mut s = String::new();
    let mut n = 0;
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if n >= max_chars {
                s.push('…');
                return s;
            }
            match c {
                '\x1b' => s.push_str("\\e"),
                '\x07' => s.push_str("\\a"),
                '\n' => s.push_str("\\n"),
                '\r' => s.push_str("\\r"),
                '\t' => s.push_str("\\t"),
                '\\' => s.push_str("\\\\"),
                c if (c as u32) < 0x20 || c == '\x7f' => {
                    s.push_str(&format!("\\x{:02x}", c as u32))
                }
                c => s.push(c),
            }
            n += 1;
        }
        for b in chunk.invalid() {
            if n >= max_chars {
                s.push('…');
                return s;
            }
            s.push_str(&format!("\\x{b:02x}"));
            n += 1;
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_sequences_across_feeds() {
        let input: &[u8] = b"hi\x1b]0;title\x07\x1b[?2026$p\x1b]7501;state=working:app=claude\x1b\\\x1bP+q544e\x1b\\\x1b[c";
        let mut whole = Scanner::new().feed(input);
        let mut split = Vec::new();
        let mut sc = Scanner::new();
        for c in input.chunks(3) {
            split.extend(sc.feed(c));
        }
        assert_eq!(whole, split);
        assert_eq!(whole.len(), 5);
        assert_eq!(whole[0].osc_number(), Some(0));
        assert_eq!(whole[0].osc_payload(), b"title");
        assert_eq!(whole[0].raw, b"\x1b]0;title\x07");
        assert_eq!(whole[1].body, b"?2026$p");
        assert_eq!(whole[2].osc_number(), Some(7501));
        assert_eq!(whole[2].terminator, Some(Terminator::St));
        assert_eq!(whole[2].raw, b"\x1b]7501;state=working:app=claude\x1b\\");
        assert_eq!(whole[3].kind, SeqKind::Dcs);
        let last = whole.pop().unwrap();
        assert_eq!(last.csi_final(), Some(b'c'));
    }

    #[test]
    fn interrupted_string_restarts() {
        let seqs = Scanner::new().feed(b"\x1b]2;abc\x1b[1m");
        assert_eq!(seqs.len(), 1);
        assert_eq!(seqs[0].body, b"1m");
    }

    #[test]
    fn long_sequences_are_truncated() {
        let mut input = b"\x1b]52;c;".to_vec();
        input.extend(std::iter::repeat_n(b'A', MAX_SEQ_BYTES * 2));
        input.push(BEL);
        let seqs = Scanner::new().feed(&input);
        assert_eq!(seqs.len(), 1);
        assert!(seqs[0].truncated);
        assert_eq!(seqs[0].raw.len(), MAX_SEQ_BYTES);
        assert_eq!(seqs[0].osc_number(), Some(52));
    }

    #[test]
    fn parse_7501() {
        assert_eq!(
            parse_osc7501(b"state=blocked:kind=permission:app=claude"),
            vec![
                ("state".into(), "blocked".into()),
                ("kind".into(), "permission".into()),
                ("app".into(), "claude".into())
            ]
        );
        let reply = parse_osc7501(b"?:states=idle,working:kinds=auth");
        assert_eq!(reply[0], ("?".into(), String::new()));
        assert_eq!(reply[1], ("states".into(), "idle,working".into()));
    }

    #[test]
    fn escaping() {
        assert_eq!(escape_bytes(b"\x1b]7501;?\x07", 100), "\\e]7501;?\\a");
        let mut s = "✳ ok\x01".as_bytes().to_vec();
        s.push(0xff);
        assert_eq!(escape_bytes(&s, 100), "✳ ok\\x01\\xff");
        assert_eq!(escape_bytes(b"abcdef", 3), "abc…");
    }
}
