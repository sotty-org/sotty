//! 颜色。内核只记录颜色"是什么"（默认、调色板索引、真彩色），解析成 RGB 归渲染端，
//! 这样换主题不用动内核。

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// 未解析的颜色，打包成 4 字节：高 8 位是标签（0 默认 / 1 调色板索引 / 2 RGB），低 24 位是数据。
///
/// "默认"的含义由位置决定：在 `Cell::fg` 里是默认前景，在 `Cell::bg` 里是默认背景，
/// 在 `CellExtra::underline_color` 里表示跟随前景色。
#[repr(transparent)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Color(u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorKind {
    Default,
    Indexed(u8),
    Rgb(Rgb),
}

impl Color {
    pub const DEFAULT: Color = Color(0);

    pub const fn indexed(index: u8) -> Self {
        Color(1 << 24 | index as u32)
    }

    pub const fn rgb(c: Rgb) -> Self {
        Color(2 << 24 | (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32)
    }

    pub const fn kind(self) -> ColorKind {
        match self.0 >> 24 {
            1 => ColorKind::Indexed(self.0 as u8),
            2 => ColorKind::Rgb(Rgb::new(
                (self.0 >> 16) as u8,
                (self.0 >> 8) as u8,
                self.0 as u8,
            )),
            _ => ColorKind::Default,
        }
    }

    pub const fn is_default(self) -> bool {
        self.0 == 0
    }
}

impl std::fmt::Debug for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.kind().fmt(f)
    }
}

impl From<ColorKind> for Color {
    fn from(kind: ColorKind) -> Self {
        match kind {
            ColorKind::Default => Color::DEFAULT,
            ColorKind::Indexed(i) => Color::indexed(i),
            ColorKind::Rgb(c) => Color::rgb(c),
        }
    }
}

/// 调色板。app 用 `TerminalCore::set_palette` 设置主题；程序可以用 OSC 4/10/11/12 改写，
/// 内核在快照里带上当前生效的那份。光标颜色只在这里出现，快照的光标结构里不再重复。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub indexed: [Rgb; 256],
    pub fg: Rgb,
    pub bg: Rgb,
    /// None 表示用前景色。
    pub cursor: Option<Rgb>,
    /// block 光标下文字的颜色；None 表示用背景色。
    pub cursor_text: Option<Rgb>,
    pub selection_bg: Option<Rgb>,
    pub selection_fg: Option<Rgb>,
    /// 主题是浅色还是深色，用来应答 DSR 996 和推送 mode 2031 的通知。它描述的是当前生效的主题，
    /// 不是系统外观；和颜色放在一起，一次 `set_palette` 就原子地换掉，不会出现颜色和明暗不一致的
    /// 中间状态。OSC 4/10/11/12 不改它。
    pub appearance: Appearance,
}

/// 主题的明暗。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Appearance {
    #[default]
    Dark,
    Light,
}

impl Appearance {
    /// 主题没写明暗时按背景色推断：WCAG 相对亮度超过 0.5 算浅色。
    pub fn from_background(bg: Rgb) -> Self {
        fn linear(c: u8) -> f64 {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        let l = 0.2126 * linear(bg.r) + 0.7152 * linear(bg.g) + 0.0722 * linear(bg.b);
        if l > 0.5 { Self::Light } else { Self::Dark }
    }
}

impl Palette {
    /// xterm 的默认 256 色：16 个基础色、6×6×6 色立方、24 级灰阶。
    pub fn xterm() -> Self {
        const BASE: [Rgb; 16] = [
            Rgb::new(0x00, 0x00, 0x00),
            Rgb::new(0xcd, 0x00, 0x00),
            Rgb::new(0x00, 0xcd, 0x00),
            Rgb::new(0xcd, 0xcd, 0x00),
            Rgb::new(0x00, 0x00, 0xee),
            Rgb::new(0xcd, 0x00, 0xcd),
            Rgb::new(0x00, 0xcd, 0xcd),
            Rgb::new(0xe5, 0xe5, 0xe5),
            Rgb::new(0x7f, 0x7f, 0x7f),
            Rgb::new(0xff, 0x00, 0x00),
            Rgb::new(0x00, 0xff, 0x00),
            Rgb::new(0xff, 0xff, 0x00),
            Rgb::new(0x5c, 0x5c, 0xff),
            Rgb::new(0xff, 0x00, 0xff),
            Rgb::new(0x00, 0xff, 0xff),
            Rgb::new(0xff, 0xff, 0xff),
        ];
        let mut indexed = [Rgb::default(); 256];
        indexed[..16].copy_from_slice(&BASE);
        let level = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
        for i in 0..216 {
            indexed[16 + i] = Rgb::new(level(i / 36), level(i / 6 % 6), level(i % 6));
        }
        for i in 0..24 {
            let v = (8 + i * 10) as u8;
            indexed[232 + i] = Rgb::new(v, v, v);
        }
        Self {
            indexed,
            fg: Rgb::new(0xe5, 0xe5, 0xe5),
            bg: Rgb::new(0x00, 0x00, 0x00),
            cursor: None,
            cursor_text: None,
            selection_bg: None,
            selection_fg: None,
            appearance: Appearance::Dark,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_round_trip() {
        for kind in [
            ColorKind::Default,
            ColorKind::Indexed(0),
            ColorKind::Indexed(255),
            ColorKind::Rgb(Rgb::new(1, 2, 3)),
        ] {
            assert_eq!(Color::from(kind).kind(), kind);
        }
        assert!(Color::DEFAULT.is_default());
        assert!(!Color::indexed(0).is_default());
        assert!(!Color::rgb(Rgb::new(0, 0, 0)).is_default());
    }

    #[test]
    fn appearance_from_background() {
        assert_eq!(
            Appearance::from_background(Rgb::new(0, 0, 0)),
            Appearance::Dark
        );
        assert_eq!(
            Appearance::from_background(Rgb::new(0x1e, 0x1e, 0x2e)),
            Appearance::Dark
        );
        assert_eq!(
            Appearance::from_background(Rgb::new(0xff, 0xff, 0xff)),
            Appearance::Light
        );
        assert_eq!(
            Appearance::from_background(Rgb::new(0xfd, 0xf6, 0xe3)),
            Appearance::Light
        );
        assert_eq!(Palette::xterm().appearance, Appearance::Dark);
    }

    #[test]
    fn xterm_palette_anchors() {
        let p = Palette::xterm();
        assert_eq!(p.indexed[16], Rgb::new(0, 0, 0));
        assert_eq!(p.indexed[21], Rgb::new(0, 0, 0xff));
        assert_eq!(p.indexed[231], Rgb::new(0xff, 0xff, 0xff));
        assert_eq!(p.indexed[232], Rgb::new(8, 8, 8));
        assert_eq!(p.indexed[255], Rgb::new(0xee, 0xee, 0xee));
    }
}
