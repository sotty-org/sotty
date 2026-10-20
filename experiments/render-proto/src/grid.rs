//! 渲染器消费的最小网格模型 + 内容生成器（展示内容 / 压测内容）。

use unicode_width::UnicodeWidthChar;

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;
pub const WIDE: u8 = 4; // 宽字符首格
pub const SPACER: u8 = 8; // 宽字符第二格（不画字形）

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    pub ch: char,
    pub fg: [u8; 4],
    pub bg: [u8; 4],
    pub flags: u8,
}

pub const DEFAULT_FG: [u8; 4] = [0xd8, 0xde, 0xe9, 0xff];
pub const DEFAULT_BG: [u8; 4] = [0x1e, 0x22, 0x2a, 0xff];

impl Default for Cell {
    fn default() -> Self {
        Cell { ch: ' ', fg: DEFAULT_FG, bg: DEFAULT_BG, flags: 0 }
    }
}

pub struct Grid {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<Cell>,
    pub dirty: Vec<bool>,
}

impl Grid {
    pub fn new(cols: usize, rows: usize) -> Self {
        Grid { cols, rows, cells: vec![Cell::default(); cols * rows], dirty: vec![true; rows] }
    }
    pub fn row_mut(&mut self, r: usize) -> &mut [Cell] {
        self.dirty[r] = true;
        &mut self.cells[r * self.cols..(r + 1) * self.cols]
    }
    pub fn mark_all_dirty(&mut self) {
        self.dirty.iter_mut().for_each(|d| *d = true);
    }
}

/// xorshift64*，生成内容用，开销可忽略
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed | 1)
    }
    #[inline]
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

/// 常用汉字 + emoji 池（mixed 模式用）
pub fn mixed_pool() -> Vec<char> {
    let mut v: Vec<char> = (0x21u8..0x7f).map(|b| b as char).collect();
    let cjk = "的一是在不了有和人这中大为上个国我以要他时来用们生到作地于出就分对成会可主发年动同工也能下过子说产种面而方后多定行学法所民得经十三之进着等部度家电力里如水化高自二理起小物现实加量都两体制机当使点从业本去把性好应开它合还因由其些然前外天政四日那社义事平形相全表间样与关各重新线内数正心反你明看原又么利比或但质气第向道命此变条只没结解问意建月公无系军很情者最立代想已通并提直题党程展五果料象员革位入常文总次品式活设及管特件长求老头基资边流路级少图山统接知较将组见计别她手角期根论运农指几九区强放决西被干做必战先回则任取据处府";
    v.extend(cjk.chars());
    v.extend("😀😂🥹😍🤔👍🎉🔥🚀✨🍣🐱🌈💡📦🧪⚡🦀🐙🌊".chars());
    v
}

pub fn char_cells(c: char) -> usize {
    match c.width() {
        Some(2) => 2,
        _ => 1,
    }
}

fn rand_color(rng: &mut Rng) -> [u8; 4] {
    let x = rng.next();
    [x as u8, (x >> 8) as u8, (x >> 16) as u8, 0xff]
}

/// 整行随机：随机字符、truecolor 前景/背景、随机粗体/斜体
pub fn randomize_row(row: &mut [Cell], rng: &mut Rng, pool: &[char]) {
    let cols = row.len();
    let mut c = 0;
    while c < cols {
        let x = rng.next();
        let ch = pool[(x as usize >> 3) % pool.len()];
        let fg = rand_color(rng);
        let bg = {
            let mut b = rand_color(rng);
            // 背景暗一些便于肉眼识别
            b[0] /= 3;
            b[1] /= 3;
            b[2] /= 3;
            b
        };
        let style = ((x >> 40) as u8) & (BOLD | ITALIC);
        let w = char_cells(ch);
        if w == 2 && c + 1 < cols {
            row[c] = Cell { ch, fg, bg, flags: style | WIDE };
            row[c + 1] = Cell { ch: ' ', fg, bg, flags: SPACER };
            c += 2;
        } else if w == 2 {
            row[c] = Cell { ch: ' ', fg, bg, flags: 0 };
            c += 1;
        } else {
            row[c] = Cell { ch, fg, bg, flags: style };
            c += 1;
        }
    }
}

/// CJK 洪泛：从 next 开始依次填入不重复的汉字（每个宽 2 格），返回下一个码点
/// 洪泛用的不同汉字数量：前几帧全是冷字形，之后循环复用（图集可容纳）
pub const CJK_UNIQUE: u32 = 15000;

pub fn fill_cjk_unique(grid: &mut Grid, mut next: u32) -> u32 {
    for r in 0..grid.rows {
        let row = grid.row_mut(r);
        let cols = row.len();
        let mut c = 0;
        while c + 1 < cols {
            let ch = char::from_u32(next).unwrap_or('一');
            next += 1;
            if next >= 0x4E00 + CJK_UNIQUE {
                next = 0x4E00;
            }
            row[c] = Cell { ch, fg: DEFAULT_FG, bg: DEFAULT_BG, flags: WIDE };
            row[c + 1] = Cell { ch: ' ', fg: DEFAULT_FG, bg: DEFAULT_BG, flags: SPACER };
            c += 2;
        }
        while c < cols {
            row[c] = Cell::default();
            c += 1;
        }
    }
    next
}
