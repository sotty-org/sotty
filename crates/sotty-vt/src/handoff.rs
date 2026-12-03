//! 终端状态的导出和导入（升级时把 pane 交给新进程，`docs/design/upgrade-handoff.md`）。
//!
//! 字节流：8 字节 magic、u32 格式版本（小端），然后是一串段，每段是标签（1 字节）、正文长度
//! （LEB128）和正文，最后是结束标签 0。段按固定的顺序出现：边写边往 `Write` 里送，一段最大约一页
//! （图片的原始数据一张一段），导出、导入都不用把整个终端攒在一块内存里。正文里的整数都是 LEB128，字符串是
//! 字节数加 UTF-8，枚举写固定的编号。
//!
//! 同一个状态导出的字节是固定的（哈希表按键排序后写），"导出 → 导入 → 再导出"可以逐字节比较。
//!
//! 版本：读的一侧认 [`VERSION`] 和 [`OLDEST`] 之间的版本。改了格式（包括压缩页的编码）就把
//! [`VERSION`] 加一，旧版本的读法至少留一个版本；`tests/data/handoff-v<N>.bin` 是每个还认的版本的样本（`tests/handoff.rs`），
//! 格式一变它就挂。

use std::io::{self, Read, Write};

pub(crate) const MAGIC: &[u8; 8] = b"SOTTYVT\0";
/// 当前写的版本。
pub const VERSION: u32 = 1;
/// 还能读的最老的版本。
pub const OLDEST: u32 = 1;

/// 段的标签。
pub(crate) mod tag {
    pub(crate) const END: u8 = 0;
    pub(crate) const TERM: u8 = 1;
    pub(crate) const PARSER: u8 = 2;
    pub(crate) const LINKS: u8 = 3;
    pub(crate) const STATUS: u8 = 4;
    pub(crate) const SCREEN: u8 = 5;
    pub(crate) const PAGE: u8 = 6;
    /// kitty 图片：头一段给出图片数，然后每张图一段元数据、一段原始数据，最后一段是全部摆放。
    pub(crate) const IMAGES: u8 = 7;
    pub(crate) const IMAGE: u8 = 8;
    pub(crate) const IMAGE_DATA: u8 = 9;
    pub(crate) const PLACEMENTS: u8 = 10;
}

/// 导出时丢掉的东西：收到一半的 APC、DCS 和 OSC 99 分段，以及还没传完的分块图片。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportReport {
    /// 丢掉了一条收到一半的 APC：剩下的字节到了以后整条忽略。
    pub apc: bool,
    /// 丢掉的还没传完的分块图片传输：后续的块到了以后找不到这次传输，按协议报错。
    pub transfers: usize,
    /// 丢掉了一条收到一半的 DCS（XTGETTCAP、DECRQSS）：这条不应答。
    pub dcs: bool,
    /// 丢掉的还没收完的 OSC 99 通知。
    pub notifications: usize,
    /// 写出去的字节数。
    pub bytes: u64,
}

#[derive(Debug)]
pub enum ImportError {
    /// 开头不是 magic：不是导出的终端状态。
    Magic,
    /// 不认的格式版本。
    Version(u32),
    /// 内容不对：段的顺序、长度或者取值越界。
    Corrupt(&'static str),
    Io(io::Error),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::Magic => f.write_str("not a terminal state"),
            ImportError::Version(v) => write!(f, "unsupported terminal state version {v}"),
            ImportError::Corrupt(what) => write!(f, "corrupt terminal state: {what}"),
            ImportError::Io(e) => write!(f, "reading the terminal state: {e}"),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<io::Error> for ImportError {
    fn from(e: io::Error) -> Self {
        ImportError::Io(e)
    }
}

pub(crate) type Result<T> = std::result::Result<T, ImportError>;

pub(crate) fn corrupt<T>(what: &'static str) -> Result<T> {
    Err(ImportError::Corrupt(what))
}

/// 一段的正文，写完交给 [`Sink::section`]。
#[derive(Default)]
pub(crate) struct Out {
    pub(crate) buf: Vec<u8>,
}

impl Out {
    pub(crate) fn u(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.buf.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.buf.push(v as u8);
    }

    pub(crate) fn b(&mut self, v: bool) {
        self.buf.push(v as u8);
    }

    pub(crate) fn bytes(&mut self, v: &[u8]) {
        self.u(v.len() as u64);
        self.buf.extend_from_slice(v);
    }

    pub(crate) fn str(&mut self, v: &str) {
        self.bytes(v.as_bytes());
    }

    pub(crate) fn opt_str(&mut self, v: Option<&str>) {
        self.b(v.is_some());
        if let Some(s) = v {
            self.str(s);
        }
    }
}

/// 往 `Write` 里写段，记下写了多少字节。
pub(crate) struct Sink<'a, W: Write> {
    w: &'a mut W,
    pub(crate) bytes: u64,
    /// 段正文的缓冲，写完一段清空再用。
    pub(crate) out: Out,
}

impl<'a, W: Write> Sink<'a, W> {
    pub(crate) fn new(w: &'a mut W) -> io::Result<Self> {
        let mut s = Sink {
            w,
            bytes: 0,
            out: Out::default(),
        };
        let mut head = MAGIC.to_vec();
        head.extend_from_slice(&VERSION.to_le_bytes());
        s.write(&head)?;
        Ok(s)
    }

    fn write(&mut self, b: &[u8]) -> io::Result<()> {
        self.w.write_all(b)?;
        self.bytes += b.len() as u64;
        Ok(())
    }

    /// 把 `self.out` 当作标签为 `tag` 的一段写出去，然后清空。
    pub(crate) fn section(&mut self, tag: u8) -> io::Result<()> {
        let mut head = Out::default();
        head.buf.push(tag);
        head.u(self.out.buf.len() as u64);
        self.write(&head.buf)?;
        let body = std::mem::take(&mut self.out.buf);
        let r = self.write(&body);
        self.out.buf = body;
        self.out.buf.clear();
        r
    }

    /// 把 `data` 原样当作标签为 `tag` 的一段写出去，不经过 `self.out`：大的图片不多拷一份。
    pub(crate) fn section_raw(&mut self, tag: u8, data: &[u8]) -> io::Result<()> {
        let mut head = Out::default();
        head.buf.push(tag);
        head.u(data.len() as u64);
        self.write(&head.buf)?;
        self.write(data)
    }

    pub(crate) fn end(&mut self) -> io::Result<()> {
        self.write(&[tag::END])
    }
}

/// 一段的正文，按顺序读。读过头、取值越界都是 [`ImportError::Corrupt`]，不 panic。
pub(crate) struct In<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> In<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        In { data, at: 0 }
    }

    pub(crate) fn u(&mut self) -> Result<u64> {
        let (mut v, mut shift) = (0u64, 0u32);
        loop {
            let Some(&b) = self.data.get(self.at) else {
                return corrupt("truncated integer");
            };
            self.at += 1;
            if shift >= 64 || (shift == 63 && b > 1) {
                return corrupt("integer too large");
            }
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Ok(v);
            }
            shift += 7;
        }
    }

    /// 不超过 `max` 的整数。
    pub(crate) fn upto(&mut self, max: u64) -> Result<u64> {
        let v = self.u()?;
        if v > max {
            return corrupt("value out of range");
        }
        Ok(v)
    }

    pub(crate) fn u8(&mut self) -> Result<u8> {
        Ok(self.upto(u8::MAX.into())? as u8)
    }

    pub(crate) fn u16(&mut self) -> Result<u16> {
        Ok(self.upto(u16::MAX.into())? as u16)
    }

    pub(crate) fn u32(&mut self) -> Result<u32> {
        Ok(self.upto(u32::MAX.into())? as u32)
    }

    pub(crate) fn usize(&mut self) -> Result<usize> {
        usize::try_from(self.u()?).or_else(|_| corrupt("value out of range"))
    }

    pub(crate) fn b(&mut self) -> Result<bool> {
        match self.raw(1)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => corrupt("bad boolean"),
        }
    }

    pub(crate) fn raw(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.data.len());
        let Some(end) = end else {
            return corrupt("truncated bytes");
        };
        let s = &self.data[self.at..end];
        self.at = end;
        Ok(s)
    }

    pub(crate) fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = self.usize()?;
        self.raw(n)
    }

    pub(crate) fn str(&mut self) -> Result<&'a str> {
        std::str::from_utf8(self.bytes()?).or_else(|_| corrupt("string is not UTF-8"))
    }

    pub(crate) fn opt_str(&mut self) -> Result<Option<&'a str>> {
        Ok(if self.b()? { Some(self.str()?) } else { None })
    }

    /// 整段读完了：多出来的字节说明两边对格式的理解不一样。
    pub(crate) fn done(&self) -> Result<()> {
        if self.at != self.data.len() {
            return corrupt("trailing bytes in a section");
        }
        Ok(())
    }
}

/// 一段一段地读。正文读进同一块缓冲，一次只留一段。
pub(crate) struct Source<'a, R: Read> {
    r: &'a mut R,
    buf: Vec<u8>,
}

/// 一段最多多少字节：比最大的页（u16 行 × u16 列的格子，压缩后）还大。
const MAX_SECTION: u64 = 1 << 34;

/// 导入的常驻页最多多少格：坏的容量不能让导入一次分配几十 GiB。页的容量最多是两屏多 8 行
/// （`page_cap`），屏幕最大是 `MAX_COLS` × `MAX_ROWS`（屏幕尺寸本身由 `Terminal::new` 夹住，导入时
/// 和导出的比对），四倍够了。
pub(crate) const MAX_PAGE_CELLS: usize =
    4 * crate::terminal::MAX_COLS as usize * crate::terminal::MAX_ROWS as usize;

impl<'a, R: Read> Source<'a, R> {
    pub(crate) fn new(r: &'a mut R) -> Result<Self> {
        let mut head = [0u8; 12];
        r.read_exact(&mut head)?;
        if &head[..8] != MAGIC {
            return Err(ImportError::Magic);
        }
        let version = u32::from_le_bytes(head[8..].try_into().unwrap());
        if !(OLDEST..=VERSION).contains(&version) {
            return Err(ImportError::Version(version));
        }
        Ok(Source { r, buf: Vec::new() })
    }

    fn byte(&mut self) -> Result<u8> {
        let mut b = [0u8];
        self.r.read_exact(&mut b)?;
        Ok(b[0])
    }

    /// 下一段的标签，不读正文。读完结束标签以后不要再调。
    pub(crate) fn tag(&mut self) -> Result<u8> {
        self.byte()
    }

    /// 读完标签以后读正文。
    pub(crate) fn body(&mut self) -> Result<In<'_>> {
        let mut buf = std::mem::take(&mut self.buf);
        self.read_body(&mut buf)?;
        self.buf = buf;
        Ok(In::new(&self.buf))
    }

    /// 读一段，标签必须是 `want`，正文整个交出来（大的图片不多拷一份）。
    pub(crate) fn expect_owned(&mut self, want: u8) -> Result<Vec<u8>> {
        if self.tag()? != want {
            return corrupt("sections out of order");
        }
        let mut buf = Vec::new();
        self.read_body(&mut buf)?;
        // 读的时候容量翻倍长，最多是长度的两倍；这块内存要一直留着（图片数据），多的还掉。
        buf.shrink_to_fit();
        Ok(buf)
    }

    fn read_body(&mut self, buf: &mut Vec<u8>) -> Result<()> {
        let (mut len, mut shift) = (0u64, 0u32);
        loop {
            let b = self.byte()?;
            if shift >= 63 {
                return corrupt("section length too large");
            }
            len |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                break;
            }
            shift += 7;
        }
        if len > MAX_SECTION {
            return corrupt("section too long");
        }
        // 不按声明的长度先分配：坏的长度最多读到流的末尾。
        buf.clear();
        let got = (&mut *self.r).take(len).read_to_end(buf)?;
        if got as u64 != len {
            return Err(ImportError::Io(io::ErrorKind::UnexpectedEof.into()));
        }
        Ok(())
    }

    /// 读一段，标签必须是 `want`。
    pub(crate) fn expect(&mut self, want: u8) -> Result<In<'_>> {
        if self.tag()? != want {
            return corrupt("sections out of order");
        }
        self.body()
    }
}

impl Out {
    pub(crate) fn color(&mut self, c: sotty_core::Color) {
        use sotty_core::ColorKind;
        match c.kind() {
            ColorKind::Default => self.u(0),
            ColorKind::Indexed(i) => {
                self.u(1);
                self.u(i.into());
            }
            ColorKind::Rgb(c) => {
                self.u(2);
                self.rgb(c);
            }
        }
    }

    pub(crate) fn rgb(&mut self, c: sotty_core::Rgb) {
        self.buf.extend_from_slice(&[c.r, c.g, c.b]);
    }

    pub(crate) fn style(&mut self, s: &crate::storage::Style) {
        self.color(s.fg);
        self.color(s.bg);
        self.color(s.underline_color);
        self.u(s.flags.bits().into());
    }
}

impl In<'_> {
    pub(crate) fn color(&mut self) -> Result<sotty_core::Color> {
        use sotty_core::Color;
        Ok(match self.u()? {
            0 => Color::DEFAULT,
            1 => Color::indexed(self.u8()?),
            2 => Color::rgb(self.rgb()?),
            _ => return corrupt("bad color"),
        })
    }

    pub(crate) fn rgb(&mut self) -> Result<sotty_core::Rgb> {
        let c = self.raw(3)?;
        Ok(sotty_core::Rgb::new(c[0], c[1], c[2]))
    }

    pub(crate) fn style(&mut self) -> Result<crate::storage::Style> {
        Ok(crate::storage::Style {
            fg: self.color()?,
            bg: self.color()?,
            underline_color: self.color()?,
            flags: sotty_core::CellFlags::from_bits_retain(self.u16()?),
        })
    }
}
