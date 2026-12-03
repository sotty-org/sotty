/// cell 度量，全部是物理像素。纵向位置都从 cell 顶部算起。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    pub font_px: f32,
    pub cell_w: u16,
    pub cell_h: u16,
    /// 所有字体（包括回退字体）共用主字体的基线
    pub baseline: u16,
    pub underline_pos: u16,
    pub underline_thickness: u16,
    pub strike_pos: u16,
    pub strike_thickness: u16,
    /// 框线细线粗细；粗线取 2 倍
    pub box_thickness: u16,
}

impl CellMetrics {
    /// 由主字体的原始度量算出 cell 度量，口径与 render-proto 一致：
    /// cell 宽取 `M` 的 advance 四舍五入，cell 高取 ascent + descent + leading 向上取整。
    /// `underline_offset` 是下划线中心在基线下方的距离（正数），`x_height` 用来定删除线位置。
    #[allow(clippy::too_many_arguments)]
    pub fn from_font(
        font_px: f32,
        advance: f64,
        ascent: f64,
        descent: f64,
        leading: f64,
        underline_offset: f64,
        underline_thickness: f64,
        x_height: f64,
    ) -> CellMetrics {
        let cell_w = advance.round().max(1.0) as u16;
        let cell_h = (ascent + descent + leading).ceil().max(1.0) as u16;
        let baseline = (ascent + leading / 2.0).round().clamp(0.0, cell_h as f64) as u16;
        let thick = underline_thickness.round().max(1.0) as u16;
        let last = cell_h.saturating_sub(thick);
        // 下划线中心在基线下方 underline_offset；换算成线条顶边
        let underline_pos = ((baseline as f64 + underline_offset - thick as f64 / 2.0)
            .round()
            .max(0.0) as u16)
            .min(last);
        let strike_pos = ((baseline as f64 - x_height / 2.0 - thick as f64 / 2.0)
            .round()
            .max(0.0) as u16)
            .min(last);
        CellMetrics {
            font_px,
            cell_w,
            cell_h,
            baseline,
            underline_pos,
            underline_thickness: thick,
            strike_pos,
            strike_thickness: thick,
            box_thickness: thick,
        }
    }

    /// 行高倍数（`[font] cell_height`，0.8–2.0，乘在字体的自然行高上）：格子按倍数加高或压低，
    /// 字形、下划线、删除线一起往下挪半个差值，在格子里垂直居中；框线、块元素、powerline 按新的
    /// 格子高度画（sprite 用的就是 cell_h）
    pub fn with_height(self, factor: f32) -> CellMetrics {
        let factor = if factor.is_finite() {
            factor.clamp(MIN_CELL_HEIGHT, MAX_CELL_HEIGHT)
        } else {
            1.0
        };
        let cell_h = (self.cell_h as f32 * factor).round().max(1.0) as u16;
        let shift = (cell_h as i32 - self.cell_h as i32) / 2;
        let at = |v: u16, thick: u16| {
            (v as i32 + shift).clamp(0, cell_h.saturating_sub(thick) as i32) as u16
        };
        CellMetrics {
            cell_h,
            baseline: at(self.baseline, 0),
            underline_pos: at(self.underline_pos, self.underline_thickness),
            strike_pos: at(self.strike_pos, self.strike_thickness),
            ..self
        }
    }
}

/// `with_height` 接受的倍数范围（和 sotty-app 的 config.rs 一致）
pub const MIN_CELL_HEIGHT: f32 = 0.8;
pub const MAX_CELL_HEIGHT: f32 = 2.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menlo_like_metrics() {
        // Menlo 28px 的大致度量
        let m = CellMetrics::from_font(28.0, 16.86, 21.1, 5.4, 0.0, 2.6, 1.4, 15.3);
        assert_eq!((m.cell_w, m.cell_h, m.baseline), (17, 27, 21));
        assert!(
            m.underline_pos > m.baseline && m.underline_pos + m.underline_thickness <= m.cell_h
        );
        assert!(m.strike_pos < m.baseline);
    }

    #[test]
    fn taller_cells_center_the_line() {
        let m = CellMetrics::from_font(28.0, 16.86, 21.1, 5.4, 0.0, 2.6, 1.4, 15.3);
        let t = m.with_height(1.15);
        assert_eq!(t.cell_h, 31);
        // 多出的 4 px 上下各一半
        assert_eq!(t.baseline, m.baseline + 2);
        assert_eq!(t.underline_pos, m.underline_pos + 2);
        assert_eq!(t.strike_pos, m.strike_pos + 2);
        assert_eq!(m.with_height(1.0), m);
        // 压低时也居中，线条不出格子
        let s = m.with_height(0.8);
        assert_eq!(s.cell_h, 22);
        assert!(s.underline_pos + s.underline_thickness <= s.cell_h);
        // 越界的倍数夹到范围内
        assert_eq!(m.with_height(5.0), m.with_height(2.0));
        assert_eq!(m.with_height(f32::NAN), m);
    }

    #[test]
    fn underline_clamped_inside_cell() {
        let m = CellMetrics::from_font(10.0, 6.0, 8.0, 2.0, 0.0, 5.0, 1.0, 5.0);
        assert!(m.underline_pos + m.underline_thickness <= m.cell_h);
    }
}
