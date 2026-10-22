//! DCS：XTGETTCAP（`DCS + q`）和 DECRQSS（`DCS $ q`）。别的 DCS 整条丢掉，和 libghostty 一样
//! （`dcs.zig`、`stream_terminal.zig` 的 `dcsCommand`）。

use std::fmt::Write;

use kelp_core::{ColorKind, CursorShape, UnderlineStyle};

use super::State;
use crate::modes::Mode;
use kelp_core::CellFlags;

/// `DCS` 收到以后、`ST` 之前的状态。
pub(super) enum Dcs {
    /// 不认识、或者超长作废的 DCS：剩下的字节丢掉。
    Ignore,
    /// XTGETTCAP：`;` 分开的十六进制能力名，收完一起答。
    GetTcap(Vec<u8>),
    /// DECRQSS：要查的设置，最多两个字节（`m`、`r`、`s`、` q`）。
    RequestSetting { buf: [u8; 2], len: usize },
}

/// XTGETTCAP 的请求最多收这么多字节，超过整条作废（libghostty 的 `max_bytes`）。
const GETTCAP_MAX: usize = 1 << 20;

impl Dcs {
    /// `DCS` 的参数收齐了：`+q`、`$q` 以外的一律丢掉。
    pub(super) fn hook(intermediates: &[u8], ignore: bool, action: char) -> Dcs {
        match (intermediates, action) {
            _ if ignore => Dcs::Ignore,
            ([b'+'], 'q') => Dcs::GetTcap(Vec::new()),
            ([b'$'], 'q') => Dcs::RequestSetting {
                buf: [0; 2],
                len: 0,
            },
            _ => Dcs::Ignore,
        }
    }

    pub(super) fn put(&mut self, byte: u8) {
        match self {
            Dcs::Ignore => {}
            Dcs::GetTcap(data) if data.len() >= GETTCAP_MAX => *self = Dcs::Ignore,
            Dcs::GetTcap(data) => data.push(byte),
            // 超过两个字节的设置一个都不认识，整条丢掉，不应答（libghostty 同样）。
            Dcs::RequestSetting { len: 2, .. } => *self = Dcs::Ignore,
            Dcs::RequestSetting { buf, len } => {
                buf[*len] = byte;
                *len += 1;
            }
        }
    }
}

impl State {
    /// `ST` 结束，或者被 CAN、SUB、ESC 打断：都应答收到的查询。被打断也应答是有意和 libghostty 一致
    /// （它在 unhook 时一样处理）；xterm 怎么做【未核对】。
    pub(super) fn finish_dcs(&mut self, dcs: Dcs) {
        match dcs {
            Dcs::Ignore => {}
            Dcs::GetTcap(mut data) => {
                data.make_ascii_uppercase();
                let mut answered = 0;
                for key in data.split(|&b| b == b';') {
                    if let Some(reply) = super::tcap::reply(key, &mut answered) {
                        self.reply(reply.as_bytes());
                    }
                }
            }
            Dcs::RequestSetting { buf, len } => {
                let body = self.setting(&buf[..len]);
                let reply = match body {
                    Some(body) => format!("\x1bP1$r{body}\x1b\\"),
                    None => "\x1bP0$r\x1b\\".to_string(),
                };
                self.reply(reply.as_bytes());
            }
        }
    }

    /// DECRPSS 的内容（不含 `DCS 1 $ r` 和 `ST`），不认识的设置返回 None。
    fn setting(&self, request: &[u8]) -> Option<String> {
        match request {
            b"m" => Some(self.sgr_report()),
            b"r" => Some(format!("{};{}r", self.top + 1, self.bottom + 1)),
            // 左右边距没有实现（差异清单 decslrm），开着 DECLRMM 时边距总是整行。
            b"s" if self.modes.get(Mode::LeftRightMargins) => Some(format!("1;{}s", self.cols)),
            b" q" => {
                let shape = self.cursor_shape.unwrap_or(self.default_cursor_shape);
                let n = match shape {
                    CursorShape::Block => 1,
                    CursorShape::Underline => 3,
                    CursorShape::Bar => 5,
                } + u8::from(!self.cursor_blink);
                Some(format!("{n} q"))
            }
            _ => None,
        }
    }

    /// 当前 SGR 的 DECRPSS 写法，和 libghostty 的 `printAttributes` 逐字相同：以 0 开头，属性按固定
    /// 顺序，下划线样式写成 `4:n`，16 色以内写成 3x/9x/4x/10x，其余写成冒号形式。下划线颜色不报
    /// （libghostty 也不报）。
    fn sgr_report(&self) -> String {
        let pen = &self.screen().cursor.pen;
        let f = pen.flags;
        let mut s = String::from("0");
        for (flag, n) in [
            (CellFlags::BOLD, "1"),
            (CellFlags::DIM, "2"),
            (CellFlags::ITALIC, "3"),
        ] {
            if f.contains(flag) {
                s += ";";
                s += n;
            }
        }
        match f.underline() {
            UnderlineStyle::None => {}
            UnderlineStyle::Single => s += ";4",
            u => _ = write!(s, ";4:{}", u as u8),
        }
        for (flag, n) in [
            (CellFlags::OVERLINE, "53"),
            (CellFlags::BLINK, "5"),
            (CellFlags::INVERSE, "7"),
            (CellFlags::HIDDEN, "8"),
            (CellFlags::STRIKE, "9"),
        ] {
            if f.contains(flag) {
                s += ";";
                s += n;
            }
        }
        for (color, base, bright, ext) in [(pen.fg, 30, 90, 38), (pen.bg, 40, 100, 48)] {
            match color.kind() {
                ColorKind::Default => {}
                ColorKind::Indexed(i @ 0..8) => _ = write!(s, ";{}", base + i as u16),
                ColorKind::Indexed(i @ 8..16) => _ = write!(s, ";{}", bright + i as u16 - 8),
                ColorKind::Indexed(i) => _ = write!(s, ";{ext}:5:{i}"),
                ColorKind::Rgb(c) => _ = write!(s, ";{ext}:2::{}:{}:{}", c.r, c.g, c.b),
            }
        }
        s + "m"
    }
}
