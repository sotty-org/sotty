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
}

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
    fn underline_clamped_inside_cell() {
        let m = CellMetrics::from_font(10.0, 6.0, 8.0, 2.0, 0.0, 5.0, 1.0, 5.0);
        assert!(m.underline_pos + m.underline_thickness <= m.cell_h);
    }
}
