//! 终端模式（DEC 私有模式和 ANSI 模式），DECRQM 直接查这里。

/// 认得的模式。值是位图里的位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Mode {
    // ANSI
    Insert,  // IRM 4
    Newline, // LNM 20
    // DEC
    CursorKeys,        // DECCKM 1
    Columns132,        // DECCOLM 3（P2：只记录）
    ReverseVideo,      // DECSCNM 5
    Origin,            // DECOM 6
    Autowrap,          // DECAWM 7
    MouseX10,          // 9
    CursorBlink,       // 12
    CursorVisible,     // DECTCEM 25
    AltScreenLegacy,   // 47
    KeypadNumeric,     // DECNKM 66
    LeftRightMargins,  // DECLRMM 69
    MouseClick,        // 1000
    MouseDrag,         // 1002
    MouseMotion,       // 1003
    FocusEvents,       // 1004
    MouseUtf8,         // 1005
    MouseSgr,          // 1006
    AltScroll,         // 1007
    MouseUrxvt,        // 1015
    MouseSgrPixels,    // 1016
    AltScreen,         // 1047
    SaveCursor,        // 1048
    AltScreenSave,     // 1049
    BracketedPaste,    // 2004
    SyncOutput,        // 2026
    GraphemeCluster,   // 2027
    ColorSchemeReport, // 2031
    InBandResize,      // 2048
    ReverseWrap,       // 45
    ReverseWrapExt,    // 1045
}

const DEC: &[(u16, Mode)] = &[
    (1, Mode::CursorKeys),
    (3, Mode::Columns132),
    (5, Mode::ReverseVideo),
    (6, Mode::Origin),
    (7, Mode::Autowrap),
    (9, Mode::MouseX10),
    (12, Mode::CursorBlink),
    (25, Mode::CursorVisible),
    (45, Mode::ReverseWrap),
    (47, Mode::AltScreenLegacy),
    (66, Mode::KeypadNumeric),
    (69, Mode::LeftRightMargins),
    (1000, Mode::MouseClick),
    (1002, Mode::MouseDrag),
    (1003, Mode::MouseMotion),
    (1004, Mode::FocusEvents),
    (1005, Mode::MouseUtf8),
    (1006, Mode::MouseSgr),
    (1007, Mode::AltScroll),
    (1015, Mode::MouseUrxvt),
    (1016, Mode::MouseSgrPixels),
    (1045, Mode::ReverseWrapExt),
    (1047, Mode::AltScreen),
    (1048, Mode::SaveCursor),
    (1049, Mode::AltScreenSave),
    (2004, Mode::BracketedPaste),
    (2026, Mode::SyncOutput),
    (2027, Mode::GraphemeCluster),
    (2031, Mode::ColorSchemeReport),
    (2048, Mode::InBandResize),
];

const ANSI: &[(u16, Mode)] = &[(4, Mode::Insert), (20, Mode::Newline)];

impl Mode {
    /// 全部模式和它们的编号：(是不是 DEC 私有模式, 编号, 模式)。导出用（`crate::handoff`），不依赖枚举的
    /// 排列。
    pub(crate) fn numbered() -> impl Iterator<Item = (bool, u16, Mode)> {
        ANSI.iter()
            .map(|&(n, m)| (false, n, m))
            .chain(DEC.iter().map(|&(n, m)| (true, n, m)))
    }

    pub(crate) fn dec(n: u16) -> Option<Mode> {
        DEC.iter().find(|(k, _)| *k == n).map(|&(_, m)| m)
    }

    pub(crate) fn ansi(n: u16) -> Option<Mode> {
        ANSI.iter().find(|(k, _)| *k == n).map(|&(_, m)| m)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModeSet(u64);

impl Default for ModeSet {
    fn default() -> Self {
        let mut m = ModeSet(0);
        m.set(Mode::Autowrap, true);
        m.set(Mode::CursorVisible, true);
        // 和 Ghostty app 的默认（grapheme-width-method = unicode）一致，见设计文档 §3.7。
        m.set(Mode::GraphemeCluster, true);
        // 和 libghostty、alacritty 一样默认开：alt screen 里没开鼠标上报的程序（less、man）靠它把滚轮
        // 转成方向键。DECSTR 不复位它（libghostty 的 softReset 也不复位）。
        m.set(Mode::AltScroll, true);
        m
    }
}

impl ModeSet {
    #[inline]
    pub(crate) fn get(self, m: Mode) -> bool {
        self.0 & 1 << m as u8 != 0
    }

    /// `mask`（[`ModeSet::mask`]）里的模式有没有开着的：一次比较查几个模式。
    #[inline]
    pub(crate) fn any(self, mask: u64) -> bool {
        self.0 & mask != 0
    }

    pub(crate) const fn mask(modes: &[Mode]) -> u64 {
        let (mut m, mut i) = (0, 0);
        while i < modes.len() {
            m |= 1 << modes[i] as u8;
            i += 1;
        }
        m
    }

    #[inline]
    pub(crate) fn set(&mut self, m: Mode, on: bool) {
        if on {
            self.0 |= 1 << m as u8;
        } else {
            self.0 &= !(1 << m as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_lookup() {
        let mut m = ModeSet::default();
        assert!(m.get(Mode::Autowrap) && m.get(Mode::CursorVisible) && !m.get(Mode::Origin));
        assert_eq!(Mode::dec(2026), Some(Mode::SyncOutput));
        assert_eq!(Mode::ansi(4), Some(Mode::Insert));
        assert_eq!(Mode::dec(4), None);
        m.set(Mode::InBandResize, true);
        assert!(m.get(Mode::InBandResize));
        assert!((Mode::InBandResize as u8) < 64);
    }
}
