//! 独立设置窗口：真实配置事件与五页离屏渲染，不创建窗口。
#![cfg(target_os = "macos")]
use serde_json::json;
use sotty_appcore::{settings::SettingsWindow, settings_ui::SettingsPage};
use sotty_import::Env;
use sotty_render::{FrameOutcome, GpuContext, RenderConfig, Renderer, ui::UiList};
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

#[test]
fn settings_changes_persist_and_all_pages_render_in_both_appearances() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::create_dir_all(temp.path().join("ghostty")).unwrap();
    std::fs::write(
        temp.path().join("ghostty/config"),
        "font-size = 15\nbackground-opacity = 0.9\n",
    )
    .unwrap();
    let mut settings = SettingsWindow::new(
        Env {
            home: Some(temp.path().into()),
            xdg_config_home: Some(temp.path().into()),
            ghostty_resources: None,
        },
        Some(path.clone()),
    );
    let mut page = SettingsPage::default();
    page.update(settings.view());
    page.layout(960.0, 640.0);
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
        (1920, 1280),
        2.0,
        RenderConfig::default(),
        Arc::new(|| {}),
    )
    .unwrap();
    let mut list = UiList::new(renderer.text_measurer());
    page.set_scale(2.0);
    for (category, scenario) in [
        ("general", ""),
        ("appearance", ""),
        ("controls", ""),
        ("shortcuts", ""),
        ("import", ""),
        ("appearance", "-picker"),
        ("appearance", "-preview"),
        ("import", "-preview"),
        ("shortcuts", "-recording"),
    ] {
        for (name, dark) in [("light", false), ("dark", true)] {
            page.input(&json!({"type":"navigate","page":category}));
            if scenario == "-picker" {
                page.input(&json!({"type":"activate","id":"theme/dark"}));
            }
            if scenario == "-preview" {
                page.input(&json!({"type":"scroll","delta":100000}));
            }
            if scenario == "-recording" {
                let mut state = settings.view();
                state["_ui"] = json!({
                    "recording_command": "new_window",
                    "recording_index": 0,
                    "capturing": true,
                });
                page.update(state);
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
            if let Ok(dir) = std::env::var("SOTTY_SETTINGS_PREVIEW") {
                std::fs::create_dir_all(&dir).unwrap();
                let file = std::fs::File::create(
                    std::path::Path::new(&dir).join(format!("{category}{scenario}-{name}.png")),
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
}

#[test]
fn fixed_theme_paints_the_same_with_either_host_appearance() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(&path, "theme = \"Dracula\"\n").unwrap();
    let settings = SettingsWindow::new(
        Env {
            home: Some(temp.path().into()),
            xdg_config_home: Some(temp.path().into()),
            ghostty_resources: None,
        },
        Some(path),
    );
    let view = settings.view();
    assert_eq!(view["chrome"]["mode"], "fixed");
    let mut page = SettingsPage::default();
    page.update(view.clone());
    page.set_scale(2.0);
    let ctx = GpuContext::new().unwrap();
    let mut renderer = Renderer::new_offscreen(
        ctx,
        (1920, 1280),
        2.0,
        RenderConfig::default(),
        Arc::new(|| {}),
    )
    .unwrap();
    let mut list = UiList::new(renderer.text_measurer());
    let mut paint = |dark: bool| {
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
        renderer.read_offscreen().unwrap().2
    };
    let light = paint(false);
    let dark = paint(true);
    assert_eq!(light, dark);
    let expected = view["chrome"]["light"]["background"].as_str().unwrap();
    let expected = &expected[1..];
    let rgb = [
        u8::from_str_radix(&expected[..2], 16).unwrap(),
        u8::from_str_radix(&expected[2..4], 16).unwrap(),
        u8::from_str_radix(&expected[4..], 16).unwrap(),
    ];
    assert_eq!(&light[..3], &rgb);
}
