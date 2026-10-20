mod app;
#[cfg(test)]
mod fake_core;
mod keymap;
mod pane;
mod shortcuts;
mod tabs;

use winit::event_loop::EventLoop;

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let event_loop = EventLoop::<app::UserEvent>::with_user_event().build()?;
    let mut app = app::App::new(event_loop.create_proxy(), core_factory());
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
