//! 背景不透明度的量化（sotty-render.md §7.6）。不分平台：渲染器和设置窗口用同一个口径。

/// 夹到 0–1 并量化到 1/255，不是数时当 1。渲染器只存量化后的值，surface 用不用 Opaque、清屏色、
/// 底色矩形（8 位顶点颜色）都按它判断，不会出现 0.999 时 surface 透明、背景却按 1 画的不一致。
/// 配置解析已经检查过范围，这里只防直接调 API 的调用方。设置窗口判断"背景是不是透明"也用它，
/// 和渲染器的口径一致。
pub fn quantize_opacity(opacity: f32) -> f32 {
    if opacity.is_nan() {
        1.0
    } else {
        (opacity.clamp(0.0, 1.0) * 255.0).round() / 255.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 量化到 1/255，和底色矩形的 8 位 alpha 一致；比 254.5/255 大的都算 1。
    #[test]
    fn opacity_is_clamped_and_quantized_to_8_bits() {
        assert_eq!(quantize_opacity(0.5), 128.0 / 255.0);
        assert_eq!(quantize_opacity(0.3), 77.0 / 255.0);
        assert_eq!(quantize_opacity(0.999), 1.0);
        assert_eq!(quantize_opacity(0.998), 254.0 / 255.0);
        assert_eq!(quantize_opacity(f32::NAN), 1.0);
        assert_eq!(quantize_opacity(-1.0), 0.0);
        assert_eq!(quantize_opacity(2.0), 1.0);
    }
}
