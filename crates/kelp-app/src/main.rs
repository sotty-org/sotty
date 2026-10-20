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
    // TODO: kelp-term 的 alacritty 后端（kelp-31）合入后在这里接上，之后换成 kelp-vt。
    let mut app = app::App::new(event_loop.create_proxy(), None);
    event_loop.run_app(&mut app)?;
    Ok(())
}
