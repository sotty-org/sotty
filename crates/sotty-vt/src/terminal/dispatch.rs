//! 把解析器的回调分发到具体操作：C0、ESC、CSI、OSC。

use sotty_core::{CellFlags, Color, CursorShape, Rgb, TermEvent, UnderlineStyle};

use super::State;
use super::ops::Erase;
use super::screen::{Cursor, Protection, Saved};
use crate::charset::Charset;
use crate::modes::{Mode, ModeSet};
use crate::parser::{Params, Perform};

/// DA1 的应答：VT220、ANSI 颜色、剪贴板。
const DA1: &[u8] = b"\x1b[?62;22;52c";

/// DECRQM 报 4（永久重置）的模式，(序号, 是不是 DEC 模式)，和 libghostty 一样：ECMA-48 里 sotty 永远
/// 不会实现的 GATM、SRTM、VEM、HEM、PUM、FEAM、FETM、MATM、TTM、SATM、TSM、EBM，和 DECECM（`?117`，
/// sotty 擦除时一直用当前背景色）。
const PERMANENTLY_RESET: [(u16, bool); 13] = [
    (1, false),
    (5, false),
    (7, false),
    (10, false),
    (11, false),
    (13, false),
    (14, false),
    (15, false),
    (16, false),
    (17, false),
    (18, false),
    (19, false),
    (117, true),
];

/// 第 `i` 个参数（只看第一级），缺省或为 0 时取 `default`。
fn param(params: &Params, i: usize, default: u16) -> u16 {
    match params.iter().nth(i).and_then(|p| p.first().copied()) {
        None | Some(0) => default,
        Some(v) => v,
    }
}

/// 第 `i` 个参数，0 保留为 0（ED、EL、TBC、DSR 这类 0 有意义的）。
pub(super) fn param0(params: &Params, i: usize) -> u16 {
    params
        .iter()
        .nth(i)
        .and_then(|p| p.first().copied())
        .unwrap_or(0)
}

impl State {
    /// BEL。同一次 feed 里，上一个事件就是 Bell（中间只有打印的字和不产生事件的控制序列）时不再
    /// 推：接收方对连着的两个 Bell 做的事一样（标一下响过铃），每个 BEL 一个事件的话，1 MiB 的
    /// BEL 就是一百多万个事件，分配和主线程处理都按事件数算。中间隔着别的事件（标题、通知、
    /// 提示符……）时照推，接收方按顺序处理，不改变先后。不跨 feed 合并：两次 feed 之间可能隔着
    /// 很长时间，接收方的状态（用户在不在看）可能已经变了。
    fn bell(&mut self) {
        let this_feed = &self.events[self.feed_start..];
        if !matches!(this_feed.last(), Some(TermEvent::Bell)) {
            self.events.push(TermEvent::Bell);
        }
    }
}

impl Perform for State {
    fn print(&mut self, c: char) {
        self.put_char(c);
    }

    fn print_str(&mut self, s: &str) {
        self.put_str(s);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => self.bell(),
            0x08 => self.backspace(),
            0x09 => self.tab(1),
            0x0a..=0x0c => self.linefeed(),
            0x0d => self.carriage_return(),
            0x0e => self.screen_mut().charsets.gl = 1,
            0x0f => self.screen_mut().charsets.gl = 0,
            // C1 控制字符（不管是 UTF-8 编码的 U+0080..U+009F 还是裸字节）一律忽略，和 libghostty
            // 一致（差异清单 c1-controls）：UTF-8 环境里它们几乎只会来自乱码或注入。
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        match (intermediates, byte) {
            ([], b'7') => self.save_cursor(),
            ([], b'8') => self.restore_cursor(),
            ([], b'D') => self.index(),
            // 先 index 再回车（libghostty 的 next_line）：光标在左右边距外面时 index 不滚动，回车以后就在
            // 边距里了。
            ([], b'E') => {
                self.index();
                self.carriage_return();
            }
            ([], b'H') => self.set_tab_stop(),
            ([], b'M') => self.reverse_index(),
            ([], b'N') => self.screen_mut().charsets.single_shift = Some(2),
            ([], b'O') => self.screen_mut().charsets.single_shift = Some(3),
            ([], b'c') => self.full_reset(),
            // DECID：DA1 的旧写法，xterm 和 libghostty 都按 DA1 答。
            ([], b'Z') => self.reply(DA1),
            // DECKPAM、DECKPNM：和 DECNKM（?66）是同一个状态（xterm 的 MODE_DECKPAM，libghostty 的
            // keypad_keys）。
            // SPA、EPA：ISO 的字符保护（受保护的格子 ED、EL、ECH 也跳过）。
            ([], b'V') => self.set_protection(Protection::Iso),
            ([], b'W') => self.set_protection(Protection::Off),
            ([], b'=') => self.modes.set(Mode::KeypadNumeric, true),
            ([], b'>') => self.modes.set(Mode::KeypadNumeric, false),
            ([i @ (b'(' | b')' | b'*' | b'+')], f) => {
                let slot = (i - b'(') as usize;
                self.screen_mut().charsets.g[slot] = Charset::from_final(f);
            }
            ([b'#'], b'8') => self.screen_alignment(),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        let p1 = || param(params, 0, 1);
        match (intermediates, action) {
            ([], '@') => self.insert_chars(p1()),
            ([], 'A') => self.cursor_up(p1()),
            ([], 'B') => self.cursor_down(p1()),
            ([], 'C') => self.cursor_right(p1()),
            // HPR、VPR 是相对的 HPA、VPA，不受滚动区和左右边距限制（xterm 的 CursorSet，libghostty 的
            // setCursorPos）；CUF、CUD 受限制。
            ([], 'a') => self.goto_col(self.col_for_report().saturating_add(p1())),
            ([], 'e') => self.goto_row(self.row_for_report().saturating_add(p1())),
            ([], 'D') => self.cursor_left(p1()),
            ([], 'E') => {
                self.cursor_down(p1());
                self.carriage_return();
            }
            ([], 'F') => {
                self.cursor_up(p1());
                self.carriage_return();
            }
            ([], 'G') | ([], '`') => self.goto_col(p1() - 1),
            ([], 'H') | ([], 'f') => self.goto(param(params, 1, 1) - 1, p1() - 1),
            ([], 'I') => self.tab(p1()),
            // `CSI ? J`、`CSI ? K` 是 DECSED、DECSEL：跳过受保护的格子。
            ([], 'J') | ([b'?'], 'J') => {
                if let Some(e) = erase_kind(param0(params, 0)) {
                    self.erase_display(e, !intermediates.is_empty());
                }
            }
            ([], 'K') | ([b'?'], 'K') => {
                if let Some(e) = erase_kind(param0(params, 0)) {
                    self.erase_line(e, !intermediates.is_empty());
                }
            }
            ([], 'L') => self.insert_lines(p1()),
            ([], 'M') => self.delete_lines(p1()),
            ([], 'P') => self.delete_chars(p1()),
            ([], 'S') => self.scroll_up_cmd(p1()),
            ([], 'T') if params.len() <= 1 => self.scroll_down_cmd(p1()),
            ([], 'X') => self.erase_chars(p1()),
            ([], 'Z') => self.back_tab(p1()),
            ([], 'b') => self.repeat(p1()),
            ([], 'c') if param0(params, 0) == 0 => self.reply(DA1),
            ([b'>'], 'c') if param0(params, 0) == 0 => self.reply(b"\x1b[>1;10;0c"),
            ([], 'd') => self.goto_row(p1() - 1),
            ([], 'g') => match param0(params, 0) {
                0 => {
                    let x = self.screen().cursor.x as usize;
                    self.tabs[x] = false;
                }
                3 => self.tabs.iter_mut().for_each(|t| *t = false),
                _ => {}
            },
            ([], 'h') => self.set_ansi_modes(params, true),
            ([], 'l') => self.set_ansi_modes(params, false),
            ([b'?'], 'h') => self.set_dec_modes(params, true),
            ([b'?'], 'l') => self.set_dec_modes(params, false),
            ([b'?'], 's') => self.save_dec_modes(params),
            ([b'?'], 'r') => self.restore_dec_modes(params),
            ([], 'm') => self.sgr(params),
            ([], 'n') => self.device_status(param0(params, 0), false),
            ([b'?'], 'n') => self.device_status(param0(params, 0), true),
            ([b'!'], 'p') => self.soft_reset(),
            ([b'$'], 'p') => self.report_mode(param0(params, 0), false),
            ([b'?', b'$'], 'p') => self.report_mode(param0(params, 0), true),
            ([b' '], 'q') => self.set_cursor_style(param0(params, 0)),
            // DECSCA：1 打开 DEC 的字符保护，0、2 关掉；别的值、多个参数都不认（libghostty 同样）。
            ([b'"'], 'q') if params.len() <= 1 => match param0(params, 0) {
                0 | 2 => self.set_protection(Protection::Off),
                1 => self.set_protection(Protection::Dec),
                _ => {}
            },
            ([b'>'], 'q') if param0(params, 0) == 0 => {
                let reply = format!(
                    "\x1bP>|{} {}\x1b\\",
                    self.identity.name, self.identity.version
                );
                self.reply(reply.as_bytes());
            }
            ([], 'r') => self.set_scroll_region(param(params, 0, 1), param(params, 1, self.rows)),
            ([b'?'], 'u') => {
                let reply = format!("\x1b[?{}u", self.screen().kitty.flags);
                self.reply(reply.as_bytes());
            }
            ([b'>'], 'u') => self.screen_mut().kitty.push(param0(params, 0) as u8),
            ([b'<'], 'u') => self.screen_mut().kitty.pop(param(params, 0, 1) as usize),
            ([b'='], 'u') => self
                .screen_mut()
                .kitty
                .set(param0(params, 0) as u8, param(params, 1, 1)),
            ([b'>'], 'm') => {
                // xterm modifyOtherKeys：只认 4（其他资源编号忽略），值缺省为 0。
                if param0(params, 0) == 4 {
                    self.modify_other_keys = param0(params, 1).min(2) as u8;
                }
            }
            ([b'>'], 'n') if param0(params, 0) == 4 => self.modify_other_keys = 0,
            // 开着 DECLRMM 时是 DECSLRM，关着时没有参数的是保存光标、有参数的忽略（libghostty 的
            // stream.zig 按参数个数分）。解析器分不出 `CSI s` 和 `CSI 0 s`，两个都算没有参数（差异清单
            // csi-0-s）。
            ([], 's') => match (params.len(), param0(params, 0)) {
                (0 | 1, 0) if !self.modes.get(Mode::LeftRightMargins) => self.save_cursor(),
                (0..=2, _) => self.set_lr_margins(param0(params, 0), param0(params, 1)),
                _ => {}
            },
            ([], 't') => match param0(params, 0) {
                op @ (22 | 23) => self.title_stack_op(op == 22, params),
                op => self.window_op(op),
            },
            ([], 'u') => self.restore_cursor(),
            ([b'*'], 'y') => self.report_checksum(params),
            ([b'#'], 'y') => self.select_checksum(params),
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], bell_terminated: bool) {
        self.osc(params, bell_terminated);
    }

    fn hook(&mut self, _params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        self.dcs = Some(super::dcs::Dcs::hook(intermediates, ignore, action));
    }

    fn put(&mut self, byte: u8) {
        if let Some(dcs) = &mut self.dcs {
            dcs.put(byte);
        }
    }

    fn unhook(&mut self) {
        if let Some(dcs) = self.dcs.take() {
            self.finish_dcs(dcs);
        }
    }

    fn apc_start(&mut self) {
        self.apc = Some(Apc::default());
        self.apc_overflow = false;
    }

    fn apc_put(&mut self, byte: u8) {
        let limit = self.graphics.max_apc_bytes();
        let Some(apc) = &mut self.apc else {
            return;
        };
        // 只收 kitty graphics（以 G 开头）；其他 APC 第一个字节就放弃。
        if (apc.len == 0 && byte != b'G') || apc.len >= limit {
            if let Some(s) = apc.stream.take() {
                self.graphics.stream_abort(s);
            }
            self.apc_overflow = true;
            self.apc = None;
            return;
        }
        apc.len += 1;
        apc.buf.push(byte);
        if apc.buf.len() >= APC_STREAM_BLOCK && (apc.stream.is_some() || !apc.tried) {
            match &mut apc.stream {
                Some(s) => self.graphics.stream_feed(s, &apc.buf),
                None => {
                    // 控制数据在第一个 `;` 之前。第一段里没有 `;` 的（控制数据不会这么长）照旧攒起来。
                    apc.tried = true;
                    let Some(semi) = apc.buf.iter().position(|&b| b == b';') else {
                        return;
                    };
                    let mut s = self.graphics.stream_begin(&apc.buf[1..semi]);
                    self.graphics.stream_feed(&mut s, &apc.buf[semi + 1..]);
                    apc.stream = Some(s);
                }
            }
            apc.buf.clear();
        }
    }

    fn apc_end(&mut self) {
        let Some(apc) = self.apc.take() else { return };
        match apc.stream {
            Some(s) => {
                let ctx = self.graphics_ctx();
                let out = self.graphics.stream_end(s, &apc.buf, &ctx);
                self.apply_graphics(out);
            }
            None if !self.apc_overflow && apc.buf.first() == Some(&b'G') => {
                self.kitty_graphics(&apc.buf[1..]);
            }
            None => {}
        }
    }
}

/// payload 攒到这么长就交给图片仓库边收边解（PTY 线程每次持锁最多处理 64 KiB）。
const APC_STREAM_BLOCK: usize = 64 << 10;

/// 正在收的 APC。
#[derive(Default)]
pub(super) struct Apc {
    /// 收到、还没交出去的字节。payload 很长时，控制数据收全以后每攒够 `APC_STREAM_BLOCK` 就交给图片
    /// 仓库边收边解（`stream`），不用把整条攒起来、结束时一次解几百 MiB。
    buf: Vec<u8>,
    /// 整条一共收了多少字节（算上限）。
    len: usize,
    stream: Option<crate::graphics::Stream>,
    /// 已经试过开始边收边解。
    tried: bool,
}

fn erase_kind(n: u16) -> Option<Erase> {
    match n {
        0 => Some(Erase::Below),
        1 => Some(Erase::Above),
        2 => Some(Erase::All),
        3 => Some(Erase::Scrollback),
        _ => None,
    }
}

impl State {
    /// 一条 kitty graphics 命令：交给图片仓库，再按结果写应答、移动光标。
    fn kitty_graphics(&mut self, body: &[u8]) {
        let ctx = self.graphics_ctx();
        let out = self.graphics.command(body, &ctx);
        self.apply_graphics(out);
    }

    /// 执行图片命令前：修剪被淘汰的摆放，备好命令要用的终端状态。
    fn graphics_ctx(&mut self) -> crate::graphics::Ctx {
        let alt = self.alt_active;
        let pages = &self.screen().pages;
        let (scrollback, first) = (pages.keeps_history(), pages.first_stable());
        self.graphics.prune(alt, scrollback, first, self.cell_px);
        let c = self.screen().cursor;
        crate::graphics::Ctx {
            alt,
            cursor: (self.active_stable(c.y), c.x),
            active_top: self.active_stable(0),
            cols: self.cols,
            cell_px: self.cell_px,
        }
    }

    /// 图片命令的结果：写应答、移动光标。
    fn apply_graphics(&mut self, out: crate::graphics::Outcome) {
        if let Some(r) = out.reply {
            self.reply(&r);
        }
        if let Some(x) = out.cursor_col {
            // 程序给的行数可能大得离谱：先走到滚动区底边，之后最多再滚一屏（和 libghostty 一样）。
            let y = self.screen().cursor.y;
            let before_scroll = if y >= self.top && y <= self.bottom {
                (self.bottom - y) as usize
            } else {
                0
            };
            for _ in 0..out.cursor_down.min(before_scroll + self.rows as usize) {
                self.index();
            }
            let cols = self.cols;
            let cursor = &mut self.screen_mut().cursor;
            cursor.pending_wrap = false;
            cursor.x = x.min(cols - 1);
        }
    }

    /// OSC 133;D 和子进程退出时的兜底：程序可能没来得及把键盘模式恢复。
    pub(crate) fn reset_keyboard_modes(&mut self) {
        self.primary.kitty.reset();
        self.alt.kitty.reset();
        self.modify_other_keys = 0;
    }

    fn set_tab_stop(&mut self) {
        let x = self.screen().cursor.x as usize;
        self.tabs[x] = true;
    }

    fn set_scroll_region(&mut self, top: u16, bottom: u16) {
        let bottom = bottom.min(self.rows);
        if top >= bottom {
            return;
        }
        self.top = top - 1;
        self.bottom = bottom - 1;
        self.goto(0, 0);
    }

    /// DECSLRM，参数从 1 开始，0 表示缺省（libghostty 的 setLeftAndRightMargin）。DECLRMM 关着时
    /// 忽略。
    fn set_lr_margins(&mut self, left: u16, right: u16) {
        if !self.modes.get(Mode::LeftRightMargins) {
            return;
        }
        let left = left.max(1);
        let right = if right == 0 {
            self.cols
        } else {
            right.min(self.cols)
        };
        if left >= right {
            return;
        }
        self.set_lr(left - 1, right - 1);
        self.goto(0, 0);
    }

    pub(crate) fn save_cursor(&mut self) {
        let origin = self.modes.get(Mode::Origin);
        let screen = self.screen_mut();
        screen.saved = Some(Saved {
            // 超链接不随 DECRC 恢复（见 restore_cursor），存了也用不上，还得在回收链接表时留着它。
            cursor: Cursor {
                link: None,
                ..screen.cursor
            },
            charsets: screen.charsets,
            origin,
        });
    }

    pub(crate) fn restore_cursor(&mut self) {
        let (cols, rows) = (self.cols, self.rows);
        let screen = self.screen_mut();
        let saved = screen.saved.unwrap_or_default();
        // OSC 133 的语义区和 OSC 8 的超链接都不随 DECRC 恢复，保持当前的值（libghostty 的
        // SavedCursor 里没有这两项）。语义区跟着 shell 的协议走，不是光标属性：恢复的话，输出里存、
        // 提示符里取会让 ⌘K 以为不在提示符上。超链接也一样，由 OSC 8 的开和关决定。
        let current = screen.cursor;
        screen.cursor = saved.cursor;
        screen.cursor.semantic = current.semantic;
        screen.cursor.input_ends_at_eol = current.input_ends_at_eol;
        screen.cursor.link = current.link;
        screen.cursor.x = screen.cursor.x.min(cols - 1);
        screen.cursor.y = screen.cursor.y.min(rows - 1);
        screen.charsets = saved.charsets;
        screen.pen_changed();
        self.modes.set(Mode::Origin, saved.origin);
    }

    /// DECSCA、SPA、EPA。关掉保护时 `protection` 不变：ED、EL、ECH 看的是最近一次打开时用的哪种
    /// （libghostty 的 setProtectedMode）。
    fn set_protection(&mut self, p: Protection) {
        let screen = self.screen_mut();
        screen.cursor.protected = p != Protection::Off;
        if p != Protection::Off {
            screen.protection = p;
        }
    }

    fn set_cursor_style(&mut self, n: u16) {
        // 0 回到启动时的样子：默认形状（用户配置），不闪，和 RIS、DECSTR 一样。libghostty 回到配置的
        // 默认闪烁（默认不闪）；sotty-vt 没有这个输入（差异清单 cursor-blink-default）。
        let (shape, blink) = match n {
            0 => (None, false),
            1 => (Some(CursorShape::Block), true),
            2 => (Some(CursorShape::Block), false),
            3 => (Some(CursorShape::Underline), true),
            4 => (Some(CursorShape::Underline), false),
            5 => (Some(CursorShape::Bar), true),
            6 => (Some(CursorShape::Bar), false),
            _ => return,
        };
        self.cursor_shape = shape;
        self.cursor_blink = blink;
        self.events.push(TermEvent::CursorShapeChanged);
    }

    /// XTWINOPS 22/23：标题入栈、出栈（Neovim 设标题前入栈、退出时出栈）。照 xterm 的写法：
    /// 第二个参数 0 是窗口标题和 icon 标题，2 只是窗口标题；入栈存哪些看入栈的参数，出栈恢复哪些
    /// 看出栈自己的参数（`23;2` 只恢复窗口标题），没存的不动。1（只有 icon 标题）和第三个参数
    /// （指定栈的位置）不支持，忽略：Vim 用 `22;1`、`23;1` 存取 icon 标题，所以 Vim 退出时 icon
    /// 标题不恢复（sotty-appcore 不显示 icon 标题，用户看不出来）。libghostty 和 WezTerm 都没实现
    /// （差异清单 title-stack）。
    ///
    /// 栈最多 [`TITLE_STACK_MAX`] 层，满了丢最老的；空的时候出栈什么都不做。存的是"设没设过"
    /// （没设过存 None），出栈回到没设过时标题清空，app 照 OSC 2 清空标题时那样退回后备的名字。
    /// 恢复的和当前一样时不推事件。
    fn title_stack_op(&mut self, push: bool, params: &Params) {
        let which = param0(params, 1);
        if params.len() > 3 || !matches!(which, 0 | 2) || param0(params, 2) != 0 {
            return;
        }
        if push {
            if self.title_stack.len() == TITLE_STACK_MAX {
                self.title_stack.remove(0);
            }
            let set = |t: &String| (!t.is_empty()).then(|| t.clone());
            self.title_stack.push(SavedTitle {
                title: set(&self.title),
                icon: (which == 0).then(|| set(&self.icon_title)),
            });
            return;
        }
        let Some(saved) = self.title_stack.pop() else {
            return;
        };
        if let (0, Some(icon)) = (which, saved.icon) {
            let icon = icon.unwrap_or_default();
            if icon != self.icon_title {
                self.icon_title = icon.clone();
                self.events.push(TermEvent::IconTitle(icon));
            }
        }
        let title = saved.title.unwrap_or_default();
        if title != self.title {
            self.title = title.clone();
            self.events.push(TermEvent::Title(title));
        }
    }

    /// XTWINOPS：只应答尺寸查询（Claude Code 每次 resize 后会查 CSI 16 t）。
    fn window_op(&mut self, op: u16) {
        let (w, h) = self.cell_px;
        let reply = match op {
            14 => format!(
                "\x1b[4;{};{}t",
                h as u32 * self.rows as u32,
                w as u32 * self.cols as u32
            ),
            16 => format!("\x1b[6;{h};{w}t"),
            18 => format!("\x1b[8;{};{}t", self.rows, self.cols),
            _ => return,
        };
        self.reply(reply.as_bytes());
    }

    fn device_status(&mut self, n: u16, dec: bool) {
        match (n, dec) {
            (5, false) => self.reply(b"\x1b[0n"),
            (6, _) => {
                let (x, y) = (self.col_for_report() + 1, self.row_for_report() + 1);
                let reply = if dec {
                    format!("\x1b[?{y};{x}R")
                } else {
                    format!("\x1b[{y};{x}R")
                };
                self.reply(reply.as_bytes());
            }
            (996, true) => self.reply(self.color_scheme_report()),
            _ => {}
        }
    }

    fn report_mode(&mut self, n: u16, dec: bool) {
        let mode = if dec { Mode::dec(n) } else { Mode::ansi(n) };
        let state = match mode {
            None if PERMANENTLY_RESET.contains(&(n, dec)) => 4,
            // 只记录、行为还没实现的模式报"不认识"，免得程序以为功能可用（M1 审查 11）。
            None | Some(Mode::Columns132 | Mode::InBandResize) => 0,
            Some(Mode::AltScreen | Mode::AltScreenSave | Mode::AltScreenLegacy) => {
                if self.alt_active { 1 } else { 2 }
            }
            Some(m) => {
                if self.modes.get(m) {
                    1
                } else {
                    2
                }
            }
        };
        let reply = if dec {
            format!("\x1b[?{n};{state}$y")
        } else {
            format!("\x1b[{n};{state}$y")
        };
        self.reply(reply.as_bytes());
    }

    fn set_ansi_modes(&mut self, params: &Params, on: bool) {
        for p in params.iter() {
            if let Some(m) = p.first().and_then(|&n| Mode::ansi(n)) {
                self.modes.set(m, on);
            }
        }
    }

    fn set_dec_modes(&mut self, params: &Params, on: bool) {
        for p in params.iter() {
            if let Some(m) = p.first().and_then(|&n| Mode::dec(n)) {
                self.set_dec_mode(m, on);
            }
        }
    }

    /// XTSAVE：逐个存下 DEC 模式的当前值，存的是 DECRQM 报的那个值（47、1047、1049 都看在不在 alt
    /// screen）。不认识的模式忽略。每个模式只存一份，再存就覆盖。
    fn save_dec_modes(&mut self, params: &Params) {
        for p in params.iter() {
            if let Some(m) = p.first().and_then(|&n| Mode::dec(n)) {
                let on = match m {
                    Mode::AltScreen | Mode::AltScreenSave | Mode::AltScreenLegacy => {
                        self.alt_active
                    }
                    _ => self.modes.get(m),
                };
                self.saved_modes.set(m, on);
            }
        }
    }

    /// XTRESTORE：把存下的值当成一次 DECSET 或 DECRST 执行，副作用照常发生（切屏、1048 存取光标、
    /// DECOM 回原点），值没变也一样（libghostty 的 restore_mode 调 setMode）。没存过的模式恢复成默认值。
    fn restore_dec_modes(&mut self, params: &Params) {
        for p in params.iter() {
            if let Some(m) = p.first().and_then(|&n| Mode::dec(n)) {
                self.set_dec_mode(m, self.saved_modes.get(m));
            }
        }
    }

    fn set_dec_mode(&mut self, mode: Mode, on: bool) {
        match mode {
            Mode::AltScreenLegacy | Mode::AltScreen | Mode::AltScreenSave => {
                self.switch_screen(mode, on);
                return;
            }
            Mode::SaveCursor => {
                // 开关状态也记下来，DECRQM ?1048 照它报（和 libghostty 一样）。
                self.modes.set(mode, on);
                if on {
                    self.save_cursor()
                } else {
                    self.restore_cursor()
                }
                return;
            }
            Mode::Origin => {
                self.modes.set(mode, on);
                self.goto(0, 0);
                return;
            }
            Mode::LeftRightMargins if !on => self.set_lr(0, self.cols - 1),
            Mode::ReverseVideo => self.full_damage = true,
            Mode::SyncOutput => self.sync_since = on.then_some(self.now),
            Mode::MouseUtf8 | Mode::MouseSgr | Mode::MouseUrxvt | Mode::MouseSgrPixels => {
                use super::mouse::Format;
                let format = match mode {
                    Mode::MouseUtf8 => Format::Utf8,
                    Mode::MouseSgr => Format::Sgr,
                    Mode::MouseUrxvt => Format::Urxvt,
                    _ => Format::SgrPixels,
                };
                if on {
                    self.mouse_format = format;
                } else if self.mouse_format == format {
                    self.mouse_format = Format::X10;
                }
            }
            Mode::MouseX10 | Mode::MouseClick | Mode::MouseDrag | Mode::MouseMotion => {
                // 同一时刻只有一种跟踪模式生效。
                for m in [
                    Mode::MouseX10,
                    Mode::MouseClick,
                    Mode::MouseDrag,
                    Mode::MouseMotion,
                ] {
                    self.modes.set(m, false);
                }
                self.events.push(TermEvent::MouseModeChanged);
            }
            _ => {}
        }
        self.modes.set(mode, on);
    }

    /// 47 / 1047 / 1049。
    fn switch_screen(&mut self, mode: Mode, on: bool) {
        if on == self.alt_active {
            // 已经在目标屏：1049 照样保存光标、清屏，关的时候照样恢复光标（libghostty 和 xterm 相同）。
            if mode == Mode::AltScreenSave {
                if on {
                    self.save_cursor();
                    self.erase_display(Erase::All, false);
                } else {
                    self.restore_cursor();
                }
            }
            return;
        }
        // 每个屏各有一个选区，切过去时清掉那个屏的；离开的屏的选区留着，照样跟着 resize，等切回去再清
        // （libghostty 的 switchScreen，Terminal.zig:4870）。
        if self.selection.is_some_and(|s| s.alt == on) {
            self.selection = None;
        }
        // 两个屏的行各编各的号。
        self.layout += 1;
        if on {
            if mode == Mode::AltScreenSave {
                self.save_cursor();
            }
            self.alt_active = true;
            // 1049 先清屏再拷光标：清屏用的是 alt screen 上次留下的样式，pending wrap 也跟着主屏的
            // 光标过来（libghostty 的顺序）。
            if mode == Mode::AltScreenSave {
                self.erase_display(Erase::All, false);
            }
            self.alt.cursor = self.primary.cursor;
            self.alt.charsets = self.primary.charsets;
            self.alt.pen_changed();
        } else {
            if mode == Mode::AltScreen {
                self.erase_display(Erase::All, false);
            }
            let cursor = self.alt.cursor;
            self.alt_active = false;
            if mode == Mode::AltScreenSave {
                self.restore_cursor();
            } else {
                self.primary.cursor = cursor;
                self.primary.pen_changed();
            }
        }
        self.full_damage = true;
    }

    fn soft_reset(&mut self) {
        let defaults = ModeSet::default();
        for m in [
            Mode::CursorVisible,
            Mode::Insert,
            Mode::Origin,
            Mode::Autowrap,
            Mode::CursorKeys,
            Mode::LeftRightMargins,
            Mode::ReverseWrap,
            Mode::ReverseWrapExt,
            Mode::KeypadNumeric,
            Mode::CursorBlink,
        ] {
            self.modes.set(m, defaults.get(m));
        }
        self.top = 0;
        self.bottom = self.rows - 1;
        self.set_lr(0, self.cols - 1);
        let screen = self.screen_mut();
        screen.cursor.pen = Default::default();
        screen.pen_changed();
        // 保护也关掉，并且忘掉最近一次用的是哪种：之后的 ED、EL、ECH 不再跳过 SPA 保护的格子
        // （xterm、libghostty 同样）。
        screen.cursor.protected = false;
        screen.protection = Protection::Off;
        screen.charsets = Default::default();
        screen.saved = None;
        self.cursor_shape = None;
        self.cursor_blink = false;
        self.checksum = self.checksum_default;
        // xterm 的软重置也恢复 256 色调色板（libghostty 同样），OSC 10/11/12 的颜色不动。
        if self.palette.indexed != self.default_palette.indexed {
            self.palette.indexed = self.default_palette.indexed;
            self.full_damage = true;
        }
    }

    /// RIS。
    fn full_reset(&mut self) {
        let (cols, rows, bytes) = (self.cols, self.rows, self.scrollback_bytes);
        // 新的屏幕从 0 重新编号。
        self.layout += 1;
        self.primary = super::Screen::new(cols, rows, bytes);
        self.alt = super::Screen::new(cols, rows, 0);
        self.alt_active = false;
        self.modes = ModeSet::default();
        self.saved_modes = ModeSet::default();
        self.top = 0;
        self.bottom = rows - 1;
        self.set_lr(0, cols - 1);
        self.tabs = super::default_tabs(cols);
        self.palette = self.default_palette.clone();
        self.title.clear();
        self.icon_title.clear();
        self.title_stack.clear();
        self.cursor_shape = None;
        self.cursor_blink = false;
        self.sync_since = None;
        self.viewport = super::Viewport::Active;
        self.prompt_redraw = super::PromptRedraw::All;
        self.preceding = None;
        self.scrollback_erased = false;
        self.modify_other_keys = 0;
        self.mouse_format = super::mouse::Format::X10;
        self.links.clear();
        if let Some(change) = self.status.clear() {
            self.events.push(TermEvent::ProgramStatus(change));
        }
        self.status_seen = false;
        // 前台程序报的进度也不算数了：宿主那边的转圈要收起来。
        if self.progress_shown {
            self.progress_shown = false;
            self.events
                .push(TermEvent::Progress(sotty_core::ProgressState::Clear));
        }
        self.notifications.clear();
        self.clipboard_reads.clear();
        self.graphics.reset();
        self.apc = None;
        self.selection = None;
        self.checksum = self.checksum_default;
        self.full_damage = true;
    }

    fn sgr(&mut self, params: &Params) {
        let mut pen = self.screen().cursor.pen;
        let mut it = params.iter().peekable();
        if params.is_empty() {
            pen = Default::default();
        }
        while let Some(p) = it.next() {
            let flags = &mut pen.flags;
            match p {
                [0] => pen = Default::default(),
                [1] => flags.insert(CellFlags::BOLD),
                [2] => flags.insert(CellFlags::DIM),
                [3] => flags.insert(CellFlags::ITALIC),
                [4] => *flags = flags.with_underline(UnderlineStyle::Single),
                [4, s, ..] => {
                    let style = match s {
                        0 => UnderlineStyle::None,
                        1 => UnderlineStyle::Single,
                        2 => UnderlineStyle::Double,
                        3 => UnderlineStyle::Curly,
                        4 => UnderlineStyle::Dotted,
                        5 => UnderlineStyle::Dashed,
                        _ => continue,
                    };
                    *flags = flags.with_underline(style);
                }
                [5] | [6] => flags.insert(CellFlags::BLINK),
                [7] => flags.insert(CellFlags::INVERSE),
                [8] => flags.insert(CellFlags::HIDDEN),
                [9] => flags.insert(CellFlags::STRIKE),
                [21] => *flags = flags.with_underline(UnderlineStyle::Double),
                [22] => flags.remove(CellFlags::BOLD | CellFlags::DIM),
                [23] => flags.remove(CellFlags::ITALIC),
                [24] => *flags = flags.with_underline(UnderlineStyle::None),
                [25] => flags.remove(CellFlags::BLINK),
                [27] => flags.remove(CellFlags::INVERSE),
                [28] => flags.remove(CellFlags::HIDDEN),
                [29] => flags.remove(CellFlags::STRIKE),
                [n @ 30..=37] => pen.fg = Color::indexed((n - 30) as u8),
                [38, rest @ ..] => {
                    if let Some(c) = extended_color(rest, &mut it) {
                        pen.fg = c;
                    }
                }
                [39] => pen.fg = Color::DEFAULT,
                [n @ 40..=47] => pen.bg = Color::indexed((n - 40) as u8),
                [48, rest @ ..] => {
                    if let Some(c) = extended_color(rest, &mut it) {
                        pen.bg = c;
                    }
                }
                [49] => pen.bg = Color::DEFAULT,
                [53] => flags.insert(CellFlags::OVERLINE),
                [55] => flags.remove(CellFlags::OVERLINE),
                [58, rest @ ..] => {
                    if let Some(c) = extended_color(rest, &mut it) {
                        pen.underline_color = c;
                    }
                }
                [59] => pen.underline_color = Color::DEFAULT,
                [n @ 90..=97] => pen.fg = Color::indexed((n - 90 + 8) as u8),
                [n @ 100..=107] => pen.bg = Color::indexed((n - 100 + 8) as u8),
                _ => {}
            }
        }
        let screen = self.screen_mut();
        if screen.cursor.pen != pen {
            screen.cursor.pen = pen;
            screen.pen_changed();
        }
    }
}

/// 38 / 48 / 58 后面的颜色：冒号子参数（`38:5:n`、`38:2::r:g:b`、`38:2:r:g:b`）
/// 或分号参数（`38;5;n`、`38;2;r;g;b`）。
fn extended_color<'a>(
    sub: &[u16],
    rest: &mut std::iter::Peekable<impl Iterator<Item = &'a [u16]>>,
) -> Option<Color> {
    if !sub.is_empty() {
        return match sub {
            [5, n, ..] => Some(Color::indexed(*n as u8)),
            [2, _, r, g, b, ..] => Some(rgb(*r, *g, *b)),
            [2, r, g, b] => Some(rgb(*r, *g, *b)),
            _ => None,
        };
    }
    let mut next = || rest.next().and_then(|p| p.first().copied());
    match next()? {
        5 => next().map(|n| Color::indexed(n as u8)),
        2 => {
            let (r, g, b) = (next()?, next()?, next()?);
            Some(rgb(r, g, b))
        }
        _ => None,
    }
}

fn rgb(r: u16, g: u16, b: u16) -> Color {
    Color::rgb(Rgb::new(r as u8, g as u8, b as u8))
}

/// 标题栈最多几层（和 xterm 一样）。
const TITLE_STACK_MAX: usize = 10;

/// 入栈时的标题。None 是程序没设过。
pub(super) struct SavedTitle {
    title: Option<String>,
    /// 只入栈窗口标题（`CSI 22 ; 2 t`）时是 None，出栈时 icon 标题不动。
    icon: Option<Option<String>>,
}

impl SavedTitle {
    /// 导出用（`crate::handoff`）：窗口标题、icon 标题（外层 None 表示只入栈了窗口标题）。
    pub(super) fn parts(&self) -> (Option<&str>, Option<Option<&str>>) {
        (
            self.title.as_deref(),
            self.icon.as_ref().map(Option::as_deref),
        )
    }

    pub(super) fn from_parts(title: Option<String>, icon: Option<Option<String>>) -> Self {
        SavedTitle { title, icon }
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.title.as_ref().map_or(0, String::capacity)
            + self
                .icon
                .as_ref()
                .and_then(Option::as_ref)
                .map_or(0, String::capacity)
    }
}
