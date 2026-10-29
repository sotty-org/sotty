//! General 自绘页的宿主适配；不持有 App，不在交互借用期间回调 Swift。
use crate::{KelpString, c_text, entry, strings};
use kelp_appcore::{settings_ui::SettingsPage, window::SurfaceTargetUnsafe};
use kelp_render::{FrameOutcome, GpuContext, RenderConfig, Renderer, ui::UiList};
use std::ffi::{c_char, c_void};
use std::sync::Arc;

pub struct DrawnSettingsPage {
    model: SettingsPage,
    layer: *mut c_void,
    renderer: Option<Renderer>,
    list: Option<UiList>,
    size: (u32, u32),
    scale: f64,
    failed: bool,
    painted: Option<(u64, bool)>,
}

#[unsafe(no_mangle)]
pub extern "C" fn kelp_settings_page_new(layer: *mut c_void) -> *mut DrawnSettingsPage {
    entry("kelp_settings_page_new", std::ptr::null_mut(), || {
        Box::into_raw(Box::new(DrawnSettingsPage {
            model: SettingsPage::default(),
            layer,
            renderer: None,
            list: None,
            size: (0, 0),
            scale: 1.0,
            failed: false,
            painted: None,
        }))
    })
}

/// # Safety
/// page 是 new 返回且未释放的句柄，或 NULL。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_settings_page_free(page: *mut DrawnSettingsPage) {
    entry("kelp_settings_page_free", (), || {
        if !page.is_null() {
            // SAFETY: 调用方转交唯一所有权。
            drop(unsafe { Box::from_raw(page) });
        }
    });
}

/// # Safety
/// page 是有效句柄或 NULL；json 是调用期间有效的 C 字符串或 NULL。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_settings_page_update(
    page: *mut DrawnSettingsPage,
    json: *const c_char,
) {
    entry("kelp_settings_page_update", (), || {
        // SAFETY: 调用方保证生命周期。
        if let (Some(page), Some(text)) = (unsafe { page.as_mut() }, unsafe {
            c_text(json, "kelp_settings_page_update")
        }) {
            match serde_json::from_str(text) {
                Ok(state) => page.model.update(state),
                Err(_) => log::warn!("settings page: invalid state JSON"),
            }
        }
    });
}

/// # Safety
/// page 有效或 NULL；创建时传入的 layer 仍然存活且属于当前主线程。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_settings_page_frame(
    page: *mut DrawnSettingsPage,
    width: f64,
    height: f64,
    scale: f64,
    dark: bool,
    draw: bool,
) -> u8 {
    entry("kelp_settings_page_frame", 0, || {
        // SAFETY: 调用方保证。
        let Some(page) = (unsafe { page.as_mut() }) else {
            return 0;
        };
        if !crate::finite(&[width, height, scale])
            || width <= 0.0
            || height <= 0.0
            || !(0.5..=8.0).contains(&scale)
        {
            return 0;
        }
        page.model.set_scale(scale as f32);
        page.model.layout(width as f32, height as f32);
        if page.failed {
            return 2;
        }
        if !draw || page.layer.is_null() {
            return 0;
        }
        let size = (
            (width * scale).ceil() as u32,
            (height * scale).ceil() as u32,
        );
        if page.renderer.is_none() {
            let result = GpuContext::new().and_then(|ctx| {
                // SAFETY: layer 由宿主保活，所有调用均经 entry 检查主线程。
                unsafe {
                    Renderer::new_unsafe(
                        ctx,
                        SurfaceTargetUnsafe::CoreAnimationLayer(page.layer),
                        size,
                        scale,
                        RenderConfig::default(),
                        Arc::new(|| {}),
                    )
                }
            });
            match result {
                Ok(renderer) => {
                    page.list = Some(UiList::new(renderer.text_measurer()));
                    page.renderer = Some(renderer);
                    page.size = size;
                    page.scale = scale;
                }
                Err(err) => {
                    log::error!("settings page: renderer creation failed: {err}");
                    page.failed = true;
                    return 2;
                }
            }
        }
        let renderer = page.renderer.as_mut().expect("created renderer");
        if page.scale != scale {
            if let Err(err) = renderer.set_scale_factor(scale) {
                log::error!("settings page: scale failed: {err}");
                return 0;
            }
            page.scale = scale;
        }
        if page.size != size {
            renderer.resize(size);
            page.size = size;
        }
        let list = page.list.as_mut().expect("created UI list");
        let key = (page.model.revision(), dark);
        if page.painted != Some(key) {
            page.model.paint(list, dark);
            page.painted = Some(key);
        }
        let mut frame = renderer.begin_frame();
        frame.ui(list);
        match frame.present() {
            FrameOutcome::NeedsRedraw(_) => 1,
            FrameOutcome::Skipped(kelp_render::SkipReason::DeviceLost) => 2,
            _ => 0,
        }
    })
}

/// # Safety
/// page 有效或 NULL；json 是调用期间有效的 C 字符串或 NULL。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_settings_page_input(
    page: *mut DrawnSettingsPage,
    json: *const c_char,
) -> KelpString {
    entry("kelp_settings_page_input", KelpString::NULL, || {
        // SAFETY: 调用方保证。
        let (Some(page), Some(text)) = (unsafe { page.as_mut() }, unsafe {
            c_text(json, "kelp_settings_page_input")
        }) else {
            return KelpString::NULL;
        };
        let before = page.model.revision();
        let event = serde_json::from_str(text)
            .ok()
            .and_then(|event| page.model.input(&event));
        strings::give(
            serde_json::json!({"redraw":before != page.model.revision(),"event":event})
                .to_string()
                .into_bytes(),
        )
    })
}

/// # Safety
/// page 有效或 NULL。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_settings_page_accessibility(
    page: *mut DrawnSettingsPage,
) -> KelpString {
    entry("kelp_settings_page_accessibility", KelpString::NULL, || {
        // SAFETY: 调用方保证。
        unsafe { page.as_ref() }
            .map(|page| strings::give(page.model.accessibility().to_string().into_bytes()))
            .unwrap_or(KelpString::NULL)
    })
}
