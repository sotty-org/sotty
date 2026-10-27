//! 从配置建渲染器和内核时用的参数。

use std::time::Duration;

use kelp_core::{ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TerminalCore};
use kelp_render::{FontConfig, RenderConfig};

use crate::config::Config;

/// 按配置创建一个内核。联调期是 kelp-term 的 alacritty 后端，之后是 kelp-vt。
pub type CoreFactory = Box<dyn Fn(&TermConfig) -> Box<dyn TerminalCore>>;

/// 用户配置 → 渲染器配置。
pub fn render_config(config: &Config) -> RenderConfig {
    #[cfg_attr(not(feature = "frame-stats"), allow(unused_mut))]
    let mut render = RenderConfig {
        font: FontConfig {
            family: config.font.family.clone(),
            size_pt: config.font.size,
            fallback: config.font.fallback.clone(),
            cell_height: config.font.cell_height,
            language: None,
            thicken: false,
        },
        minimum_contrast: config.text.minimum_contrast,
        bold_is_bright: config.text.bold_is_bright,
        background_opacity: config.window.background_opacity,
        ..Default::default()
    };
    // 真窗口测量对照 desired_maximum_frame_latency（experiments/frame-bench）。正式构建不读。
    #[cfg(feature = "frame-stats")]
    if let Some(n) = std::env::var("KELP_BENCH_FRAME_LATENCY")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n| (1..=3).contains(n))
    {
        log::info!("frame-bench: frame latency {n}");
        render.frame_latency = n;
    }
    render
}

pub fn term_config(
    size: GridSize,
    clipboard: ClipboardPolicy,
    palette: Palette,
    version: &str,
) -> TermConfig {
    TermConfig {
        // 和 Pane 交给 PTY 的一样夹过：TerminalCore::resize 的约定是内核按原样使用。
        size: size.clamped(),
        // 按字节限制，每个 pane 50 MiB，按没压的大小算（kelp-vt-compress.md §1）。冷的历史页压起来：
        // 写满再压完，footprint 只剩约 7–35 MiB（§9）。全部常驻时改列数，旧页要到 reflow 写完才
        // 全部释放，峰值约是上限的 2 倍（400×120 时 103–107 MiB），以后另做降峰值。
        scrollback_bytes: 50 << 20,
        palette,
        identity: Identity {
            name: "Kelp".to_owned(),
            version: version.to_owned(),
        },
        clipboard,
        // 和 alacritty 一样用 150 ms。
        sync_timeout: Duration::from_millis(150),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_reaches_the_renderer_font() {
        let mut config = Config::default();
        config.font.family = "Maple Mono NF CN".to_owned();
        config.font.size = 15.0;
        let rc = render_config(&config);
        assert_eq!(
            (rc.font.family.as_str(), rc.font.size_pt),
            ("Maple Mono NF CN", 15.0)
        );
        assert_eq!(render_config(&Config::default()).font.family, "Menlo");
    }

    /// 配置里的行高和 [text] 两项都交给渲染器（启动时；重载时走各自的 setter）。
    #[test]
    fn render_config_takes_cell_height_and_text() {
        let c = crate::config::parse(
            "[font]\ncell_height = 1.25\n[text]\nminimum_contrast = 4.5\nbold_is_bright = true\n",
        )
        .config;
        let r = render_config(&c);
        assert_eq!(r.font.cell_height, 1.25);
        assert_eq!(r.minimum_contrast, 4.5);
        assert!(r.bold_is_bright);
        let d = render_config(&crate::config::Config::default());
        assert_eq!(d.minimum_contrast, RenderConfig::default().minimum_contrast);
        assert!(!d.bold_is_bright);
    }

    /// Session 算 pane 和窗口的最小尺寸时用 `DEFAULT_PADDING`，不问渲染器：渲染器拿到的留白必须
    /// 就是它，配置哪天能改留白了，这里先失败。（指针落在哪一格问渲染器的 `grid_origin_for`。）
    #[test]
    fn the_renderer_gets_the_padding_session_lays_out_with() {
        let c = crate::config::Config::default();
        assert_eq!(render_config(&c).padding, kelp_render::DEFAULT_PADDING);
    }

    /// KELP_BENCH_FRAME_LATENCY 只在 frame-stats 构建里读：带着它在子进程里跑下面那个 ignored 的
    /// 测试（不在测试进程里 set_var）。
    #[test]
    fn the_bench_frame_latency_is_read_only_with_frame_stats() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "setup::tests::bench_frame_latency_in_child"])
            .args(["--ignored", "--test-threads=1", "--nocapture"])
            .env("KELP_BENCH_FRAME_LATENCY", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed") && stdout.contains(CHECKED),
            "{stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// 子进程真的查过才打印：变量没带进去的话它直接返回，父测试照样看到 "1 passed"
    const CHECKED: &str = "bench frame latency checked";

    #[test]
    #[ignore = "the_bench_frame_latency_is_read_only_with_frame_stats 在子进程里跑它"]
    fn bench_frame_latency_in_child() {
        // 手动跑 `--ignored` 时没有这个变量，不是父测试起的，什么也不查
        if std::env::var_os("KELP_BENCH_FRAME_LATENCY").is_none() {
            return;
        }
        let want = if cfg!(feature = "frame-stats") {
            1
        } else {
            RenderConfig::default().frame_latency
        };
        assert_ne!(
            RenderConfig::default().frame_latency,
            1,
            "默认值要和测试用的 1 不同"
        );
        assert_eq!(render_config(&Config::default()).frame_latency, want);
        println!("{CHECKED}");
    }
}
