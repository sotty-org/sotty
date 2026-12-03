//! 字形约束：把字形缩放、对齐到 1 格或 2 格里。用在 Nerd Font 图标上：非 Mono 版的图标比一格宽，
//! 后一格是空格时可以占 2 格，否则缩到 1 格。
//!
//! 移植自 Ghostty（https://github.com/ghostty-org/ghostty ，commit
//! 765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb）的 `src/font/Glyph.zig` 里的 `RenderOptions.Constraint`，
//! Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors，MIT 许可，全文见 crate 根目录的
//! LICENSE-ghostty。
//!
//! Sotty: 只移植算法，不移植 Ghostty 按码点生成的约束表（`nerd_font_tables.zig`）：那张表是构建时
//! 从 Nerd Fonts 的 font-patcher 和 Symbols Nerd Font（OFL）量出来的。所有私用区图标统一用
//! [`NERD_ICON`]，和 font-patcher 对大多数图标集的设置一致。
//! Sotty: 去掉了 `height = .icon`（Ghostty 的图标高度度量），高度一律按格子算。

/// 字形的大小和位置，单位是物理像素。x 从格子左边算起，y 从格子底边算起、向上为正
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GlyphSize {
    pub width: f64,
    pub height: f64,
    pub x: f64,
    pub y: f64,
}

/// 约束用到的格子度量
#[derive(Clone, Copy, Debug)]
pub(crate) struct ConstraintMetrics {
    pub cell_width: u32,
    pub cell_height: u32,
    /// 主字体的宽高（可以不是整数）
    pub face_width: f64,
    pub face_height: f64,
    /// 主字体底边离格子底边的距离
    pub face_y: f64,
}

// 按 Ghostty 完整移植了规则集，目前只有 NERD_ICON 和测试用到其中一部分
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Size {
    /// 不改大小
    None,
    /// 放不下就等比缩小
    Fit,
    /// 等比缩放到正好贴住边界
    Cover,
    /// 放不下就等比缩小；不满一格就放大到盖住一格；介于两者之间不动（Nerd Font 的规则）
    FitCover1,
    /// 两个方向各自拉伸到正好贴住边界
    Stretch,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Align {
    None,
    Start,
    End,
    Center,
    /// 居中，但多格约束时也按第一格居中（Nerd Font 的规则）
    Center1,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Constraint {
    pub size: Size,
    pub align_vertical: Align,
    pub align_horizontal: Align,
    pub pad_top: f64,
    pub pad_left: f64,
    pub pad_right: f64,
    pub pad_bottom: f64,
    /// 字形相对它所在缩放组包围盒的大小和位置
    pub relative_width: f64,
    pub relative_height: f64,
    pub relative_x: f64,
    pub relative_y: f64,
    /// 拉伸时允许的最大宽高比
    pub max_xy_ratio: Option<f64>,
    /// 最多用几格
    pub max_constraint_width: u8,
}

impl Constraint {
    pub const NONE: Constraint = Constraint {
        size: Size::None,
        align_vertical: Align::None,
        align_horizontal: Align::None,
        pad_top: 0.0,
        pad_left: 0.0,
        pad_right: 0.0,
        pad_bottom: 0.0,
        relative_width: 1.0,
        relative_height: 1.0,
        relative_x: 0.0,
        relative_y: 0.0,
        max_xy_ratio: None,
        max_constraint_width: 2,
    };

    fn does_anything(&self) -> bool {
        self.size != Size::None
            || self.align_horizontal != Align::None
            || self.align_vertical != Align::None
    }

    /// 在 `constraint_width` 格的范围里约束字形
    pub fn constrain(
        &self,
        glyph: GlyphSize,
        metrics: ConstraintMetrics,
        constraint_width: u8,
    ) -> GlyphSize {
        if !self.does_anything() {
            return glyph;
        }
        if self.size == Size::Stretch {
            // 拉伸的字形通常要跨格对齐，按格子而不是按字体缩放、对齐
            let mut m = metrics;
            m.face_width = m.cell_width as f64;
            m.face_height = m.cell_height as f64;
            m.face_y = 0.0;
            // 负的边距是为了掩盖取整造成的缝，按格子对齐时不需要
            let mut c = *self;
            c.pad_bottom = c.pad_bottom.max(0.0);
            c.pad_top = c.pad_top.max(0.0);
            c.pad_left = c.pad_left.max(0.0);
            c.pad_right = c.pad_right.max(0.0);
            return c.constrain_inner(glyph, m, constraint_width);
        }
        self.constrain_inner(glyph, metrics, constraint_width)
    }

    fn constrain_inner(
        &self,
        glyph: GlyphSize,
        metrics: ConstraintMetrics,
        constraint_width: u8,
    ) -> GlyphSize {
        // 特别宽的字体不把拉伸的字形跨两格（和 font_patcher 一致）
        let min_constraint_width =
            if self.size == Size::Stretch && metrics.face_width > 0.9 * metrics.face_height {
                1
            } else {
                self.max_constraint_width.min(constraint_width)
            };
        // 缩放组的包围盒：缩放和对齐按它算，再还原到字形上
        let gw = glyph.width / self.relative_width;
        let gh = glyph.height / self.relative_height;
        let mut group = GlyphSize {
            width: gw,
            height: gh,
            x: glyph.x - gw * self.relative_x,
            y: glyph.y - gh * self.relative_y,
        };
        let (wf, hf) = self.scale_factors(group, metrics, min_constraint_width);
        let cx = group.x + group.width / 2.0;
        let cy = group.y + group.height / 2.0;
        group.width *= wf;
        group.height *= hf;
        group.x = cx - group.width / 2.0;
        group.y = cy - group.height / 2.0;
        group.y = self.aligned_y(group, metrics);
        group.x = self.aligned_x(group, metrics, min_constraint_width);
        GlyphSize {
            width: wf * glyph.width,
            height: hf * glyph.height,
            x: group.x + group.width * self.relative_x,
            y: group.y + group.height * self.relative_y,
        }
    }

    fn scale_factors(
        &self,
        group: GlyphSize,
        metrics: ConstraintMetrics,
        min_constraint_width: u8,
    ) -> (f64, f64) {
        if self.size == Size::None {
            return (1.0, 1.0);
        }
        let multi_cell = min_constraint_width > 1;
        let pad_w = min_constraint_width as f64 - (self.pad_left + self.pad_right);
        let pad_h = 1.0 - (self.pad_bottom + self.pad_top);
        let target_w = pad_w * metrics.face_width;
        // Sotty: 只有 Ghostty 的 `.cell` 高度
        let target_h = pad_h * metrics.face_height;
        let mut wf = target_w / group.width;
        let mut hf = target_h / group.height;
        match self.size {
            Size::None => unreachable!(),
            Size::Fit => {
                hf = 1.0f64.min(wf).min(hf);
                wf = hf;
            }
            Size::Cover => {
                hf = wf.min(hf);
                wf = hf;
            }
            Size::FitCover1 => {
                // 多格时也缩放到和单格时一样大，不会因为后面空出一格反而变小
                hf = wf.min(hf);
                if multi_cell && hf > 1.0 {
                    let (_, single) = self.scale_factors(group, metrics, 1);
                    hf = single.max(1.0);
                }
                wf = hf;
            }
            Size::Stretch => {}
        }
        if let Some(ratio) = self.max_xy_ratio
            && group.width * wf > group.height * hf * ratio
        {
            wf = group.height * hf * ratio / group.width;
        }
        (wf, hf)
    }

    fn aligned_y(&self, group: GlyphSize, metrics: ConstraintMetrics) -> f64 {
        if self.size == Size::None && self.align_vertical == Align::None {
            return group.y;
        }
        let pad_bottom = self.pad_bottom * metrics.face_height;
        let pad_top = self.pad_top * metrics.face_height;
        let start = metrics.face_y + pad_bottom;
        let end = metrics.face_y + (metrics.face_height - group.height - pad_top);
        let center = (start + end) / 2.0;
        match self.align_vertical {
            // 没有指定对齐时也不让字形伸出格子（每种缩放规则都隐含这一点）
            Align::None => {
                if end < start {
                    center
                } else {
                    group.y.min(end).max(start)
                }
            }
            Align::Start => start,
            Align::End => end,
            Align::Center | Align::Center1 => center,
        }
    }

    fn aligned_x(
        &self,
        group: GlyphSize,
        metrics: ConstraintMetrics,
        min_constraint_width: u8,
    ) -> f64 {
        if self.size == Size::None && self.align_horizontal == Align::None {
            return group.x;
        }
        // 多格时从第一格左边到最后一格（字体宽度靠左）右边
        let span =
            metrics.face_width + ((min_constraint_width - 1) as u32 * metrics.cell_width) as f64;
        let pad_left = self.pad_left * metrics.face_width;
        let pad_right = self.pad_right * metrics.face_width;
        let start = pad_left;
        let end = span - group.width - pad_right;
        match self.align_horizontal {
            Align::None => group.x.min(end).max(start),
            Align::Start => start,
            Align::End => start.max(end),
            Align::Center => start.max((start + end) / 2.0),
            // 按第一格居中；字形比一格宽时不能往左伸，结果等于靠左
            Align::Center1 => {
                let end1 = metrics.face_width - group.width - pad_right;
                start.max((start + end1) / 2.0)
            }
        }
    }
}

/// Nerd Font 图标的统一约束：放不下就缩小、不满一格就放大到一格，水平按第一格居中，竖直居中。
/// 后一格是空格时可以占 2 格（`constraint_width` 由网格按后一格决定）
pub(crate) const NERD_ICON: Constraint = Constraint {
    size: Size::FitCover1,
    align_vertical: Align::Center1,
    align_horizontal: Align::Center1,
    ..Constraint::NONE
};

#[cfg(test)]
mod tests {
    use super::*;

    /// Ghostty 测试里的度量（JetBrains Mono，CoreText 12pt、96 DPI）
    const M: ConstraintMetrics = ConstraintMetrics {
        cell_width: 10,
        cell_height: 22,
        face_width: 9.6,
        face_height: 21.12,
        face_y: 0.2,
    };

    fn approx(a: GlyphSize, b: GlyphSize) {
        let close = |x: f64, y: f64| (x - y).abs() < 1e-6;
        assert!(
            close(a.width, b.width)
                && close(a.height, b.height)
                && close(a.x, b.x)
                && close(a.y, b.y),
            "{a:?} != {b:?}"
        );
    }

    // 下面三组照搬 Ghostty `Glyph.zig` 的 "Constraints" 测试里约束写死在代码里的三组（ASCII、Symbol、
    // Emoji），不依赖生成表

    #[test]
    fn no_constraint_leaves_glyphs_alone() {
        let x = GlyphSize {
            width: 6.784,
            height: 15.28,
            x: 1.408,
            y: 4.84,
        };
        for w in [1, 2] {
            approx(Constraint::NONE.constrain(x, M, w), x);
        }
    }

    #[test]
    fn fit_shrinks_to_one_cell_and_leaves_two() {
        let c = Constraint {
            size: Size::Fit,
            ..Constraint::NONE
        };
        let square = GlyphSize {
            width: 10.272,
            height: 10.272,
            x: 2.864,
            y: 5.304,
        };
        approx(
            c.constrain(square, M, 1),
            GlyphSize {
                width: M.face_width,
                height: M.face_width,
                x: 0.0,
                y: 5.64,
            },
        );
        approx(c.constrain(square, M, 2), square);
    }

    #[test]
    fn cover_centers_with_padding() {
        let c = Constraint {
            size: Size::Cover,
            align_horizontal: Align::Center,
            align_vertical: Align::Center,
            pad_left: 0.025,
            pad_right: 0.025,
            ..Constraint::NONE
        };
        let emoji = GlyphSize {
            width: 20.0,
            height: 20.0,
            x: 0.46,
            y: 1.0,
        };
        approx(
            c.constrain(emoji, M, 2),
            GlyphSize {
                width: 18.72,
                height: 18.72,
                x: 0.44,
                y: 1.4,
            },
        );
    }

    /// 照搬上游 "Nerd Font stretch" 那一组：约束参数来自生成表 `nerd_font_attributes.zig` 里 0xE0C0
    /// （nf-ple-flame_thick）那一项，Sotty 没有移植那张表，这里手抄了它的 size 和两个对齐（去掉了
    /// Sotty 不支持的 `height = .cell`）；字形包围盒和期望值照搬上游
    #[test]
    fn stretch_covers_the_cells() {
        let c = Constraint {
            size: Size::Stretch,
            align_horizontal: Align::Start,
            align_vertical: Align::Center1,
            ..Constraint::NONE
        };
        let flame = GlyphSize {
            width: 16.796875,
            height: 16.46875,
            x: -0.796875,
            y: 1.7109375,
        };
        approx(
            c.constrain(flame, M, 1),
            GlyphSize {
                width: 10.0,
                height: 22.0,
                x: 0.0,
                y: 0.0,
            },
        );
        approx(
            c.constrain(flame, M, 2),
            GlyphSize {
                width: 20.0,
                height: 22.0,
                x: 0.0,
                y: 0.0,
            },
        );
    }

    /// Sotty 的统一图标约束：比一格宽的图标，1 格时缩到一格，2 格时不缩、靠左；比一格小的放大到一格
    #[test]
    fn nerd_icon_fits_one_or_two_cells() {
        let wide = GlyphSize {
            width: 15.0,
            height: 12.0,
            x: -1.0,
            y: 5.0,
        };
        let one = NERD_ICON.constrain(wide, M, 1);
        assert!(one.width <= M.face_width + 1e-9 && one.x >= 0.0, "{one:?}");
        let two = NERD_ICON.constrain(wide, M, 2);
        approx(
            two,
            GlyphSize {
                x: 0.0,
                y: two.y,
                ..wide
            },
        );
        // 竖直居中
        assert!((two.y + two.height / 2.0 - (M.face_y + M.face_height / 2.0)).abs() < 1e-9);
        let small = GlyphSize {
            width: 4.0,
            height: 4.0,
            x: 2.0,
            y: 8.0,
        };
        let s = NERD_ICON.constrain(small, M, 1);
        assert!((s.width - M.face_width).abs() < 1e-9, "{s:?}");
    }
}
