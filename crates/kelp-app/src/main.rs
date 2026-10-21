mod app;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod attention;
mod chrome;
mod commands;
mod config;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod context_menu;
#[cfg(test)]
mod fake_core;
mod gpu_loss;
mod keymap;
mod mouse;
mod pane;
mod reload;
mod settings;
mod shell_integration;
mod status;
mod tab_position;
mod tabbar;
mod tabdrag;
#[cfg(test)]
mod test_util;
mod themes;
mod view_text;

// 第 0 阶段搬进 kelp-appcore 的模块（docs/design/macos-shell.md §5）。在这里引进来，其余代码里的
// `crate::closing` 这类路径照用。
#[cfg(unix)]
use kelp_appcore::bin_dir;
use kelp_appcore::{blink, closing, ipc, probe, sanitize, scrollbar, tabs};

use winit::event_loop::EventLoop;

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let mut builder = EventLoop::<app::UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        // 菜单栏由 kelp-platform 从命令表生成，不要 winit 自带的那个。
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_default_menu(false);
    }
    let event_loop = builder.build()?;
    // 配置有问题时不退出：用默认值启动，问题记日志，窗口出来后再用原生提示告诉用户。
    let loaded = config::default_path().map_or_else(
        || config::Loaded {
            config: config::Config::default(),
            problems: Vec::new(),
        },
        |path| config::load(&path),
    );
    // 问题里可能引用了文件内容（键名），记日志前清理；条数 config 已经限制过。
    for problem in &loaded.problems {
        log::warn!("config: {}", log_line(problem));
    }
    let mut app = app::App::new(event_loop.create_proxy(), core_factory(), loaded);
    event_loop.run_app(&mut app)?;
    Ok(())
}

/// 配置问题写进日志的样子：清理掉控制字符（键名来自文件，可能带转义序列）、截短。
fn log_line(problem: &str) -> String {
    sanitize::clean(problem, 300)
}

/// 默认内核是 kelp-vt。开了 `alacritty` feature 时换成 alacritty，只用来对照，不进产品构建。
#[cfg(feature = "alacritty")]
fn core_factory() -> Option<app::CoreFactory> {
    use kelp_term::alacritty::AlacrittyTerminal;
    Some(Box::new(|config| Box::new(AlacrittyTerminal::new(config))))
}

#[cfg(not(feature = "alacritty"))]
fn core_factory() -> Option<app::CoreFactory> {
    Some(Box::new(|config| {
        Box::new(kelp_vt::Terminal::new(config.clone()))
    }))
}

#[cfg(test)]
mod tests {
    /// 复查发现：配置问题原样进日志，文件里的键名可以带转义序列，在终端里看日志时会被执行。
    #[test]
    fn config_problems_are_cleaned_for_the_log() {
        let line = super::log_line("unknown key `\u{1b}]52;c;aGk=\u{7}x` is ignored");
        assert_eq!(line, "unknown key `]52;c;aGk=x` is ignored");
        assert!(super::log_line(&"y".repeat(10_000)).chars().count() <= 301);
    }
}
