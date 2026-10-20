mod app;
mod shortcuts;
mod tabs;

use winit::event_loop::EventLoop;

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let event_loop = EventLoop::<app::UserEvent>::with_user_event().build()?;
    let mut app = app::App::default();
    event_loop.run_app(&mut app)?;
    Ok(())
}
