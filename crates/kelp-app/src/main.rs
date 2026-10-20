mod app;
mod commands;
mod config;
#[cfg(test)]
mod fake_core;
mod ipc;
mod keymap;
mod pane;
mod probe;
mod sanitize;
mod status;
mod tabbar;
mod tabs;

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
    for problem in &loaded.problems {
        log::warn!("config: {problem}");
    }
    let mut app = app::App::new(event_loop.create_proxy(), core_factory(), loaded);
    event_loop.run_app(&mut app)?;
    Ok(())
}

/// 联调期的临时后端放在 `alacritty` feature 后面，不进产品构建；kelp-vt 好了以后换成它。
#[cfg(feature = "alacritty")]
fn core_factory() -> Option<app::CoreFactory> {
    use kelp_term::alacritty::AlacrittyTerminal;
    Some(Box::new(|config| Box::new(AlacrittyTerminal::new(config))))
}

#[cfg(not(feature = "alacritty"))]
fn core_factory() -> Option<app::CoreFactory> {
    None
}
