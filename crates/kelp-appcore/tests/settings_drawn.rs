//! 第一阶段 General 内容区：真实设置模型、配置事件与离屏渲染，不创建窗口。
#![cfg(target_os = "macos")]
use kelp_appcore::{settings::SettingsWindow, settings_ui::SettingsPage};
use kelp_import::Env;
use kelp_render::{FrameOutcome, GpuContext, RenderConfig, Renderer, ui::UiList};
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

#[test]
fn general_changes_persist_and_render_in_both_appearances() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let mut settings = SettingsWindow::new(
        Env {
            home: Some(temp.path().into()),
            xdg_config_home: Some(temp.path().into()),
        },
        Some(path.clone()),
    );
    let mut page = SettingsPage::default();
    page.update(settings.view());
    page.layout(560.0, 520.0);
    let action = page
        .input(&json!({"type":"activate","id":"shell.integration"}))
        .unwrap();
    settings.handle(&action.to_string(), SystemTime::now());
    assert!(
        std::fs::read_to_string(path)
            .unwrap()
            .contains("integration = false")
    );
    page.update(settings.view());
    let nodes = page.accessibility();
    assert_eq!(
        nodes
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == "shell.integration")
            .unwrap()["value"],
        false
    );
    let ctx = GpuContext::new().unwrap();
    let mut renderer = Renderer::new_offscreen(
        ctx,
        (1120, 1040),
        2.0,
        RenderConfig::default(),
        Arc::new(|| {}),
    )
    .unwrap();
    let mut list = UiList::new(renderer.text_measurer());
    for (name, dark, expanded) in [("light", false, false), ("dark-expanded", true, true)] {
        if expanded {
            page.input(&json!({"type":"activate","id":"window.tab_position"}));
            page.input(&json!({"type":"focus","active":true}));
        }
        page.paint(&mut list, dark);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let mut frame = renderer.begin_frame();
            frame.ui(&mut list);
            match frame.present() {
                FrameOutcome::Presented(_) => break,
                FrameOutcome::NeedsRedraw(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                other => panic!("settings frame failed: {other:?}"),
            }
        }
        let (width, height, rgba) = renderer.read_offscreen().unwrap();
        assert!(rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        assert!(
            rgba.as_chunks::<4>().0.iter().any(|p| p[..3] != rgba[..3]),
            "page must contain visible content"
        );
        if let Ok(dir) = std::env::var("KELP_SETTINGS_PREVIEW") {
            std::fs::create_dir_all(&dir).unwrap();
            let file = std::fs::File::create(
                std::path::Path::new(&dir).join(format!("general-{name}.png")),
            )
            .unwrap();
            let mut encoder = png::Encoder::new(file, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&rgba)
                .unwrap();
        }
    }
}
