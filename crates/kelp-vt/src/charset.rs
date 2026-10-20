//! G0–G3 字符集。只实现实际还会遇到的两种：ASCII 和 DEC 特殊图形（画框线）。

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Charset {
    #[default]
    Ascii,
    DecSpecial,
}

impl Charset {
    /// `ESC ( F` 里的 F。认不得的当 ASCII。
    pub(crate) fn from_final(b: u8) -> Charset {
        match b {
            b'0' => Charset::DecSpecial,
            _ => Charset::Ascii,
        }
    }

    #[inline]
    pub(crate) fn map(self, c: char) -> char {
        match self {
            Charset::Ascii => c,
            Charset::DecSpecial => match c {
                '`' => '◆',
                'a' => '▒',
                'b' => '␉',
                'c' => '␌',
                'd' => '␍',
                'e' => '␊',
                'f' => '°',
                'g' => '±',
                'h' => '␤',
                'i' => '␋',
                'j' => '┘',
                'k' => '┐',
                'l' => '┌',
                'm' => '└',
                'n' => '┼',
                'o' => '⎺',
                'p' => '⎻',
                'q' => '─',
                'r' => '⎼',
                's' => '⎽',
                't' => '├',
                'u' => '┤',
                'v' => '┴',
                'w' => '┬',
                'x' => '│',
                'y' => '≤',
                'z' => '≥',
                '{' => 'π',
                '|' => '≠',
                '}' => '£',
                '~' => '·',
                _ => c,
            },
        }
    }
}

/// 一个屏幕的字符集状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Charsets {
    pub(crate) g: [Charset; 4],
    /// GL 当前用哪一个（SO/SI 切换 G1/G0）。
    pub(crate) gl: u8,
    /// SS2/SS3：只对下一个字符生效。
    pub(crate) single_shift: Option<u8>,
}

impl Charsets {
    /// 取下一个字符要用的字符集，并消耗掉单次切换。
    #[inline]
    pub(crate) fn take(&mut self) -> Charset {
        let i = self.single_shift.take().unwrap_or(self.gl);
        self.g[i as usize]
    }

    /// 当前不会改变任何可打印 ASCII 字符（快路径的前提）。
    #[inline]
    pub(crate) fn is_ascii(&self) -> bool {
        self.single_shift.is_none() && self.g[self.gl as usize] == Charset::Ascii
    }
}
