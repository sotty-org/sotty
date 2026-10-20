//! wgpu 实例、设备和队列，进程内所有窗口共享一份。

use std::sync::Arc;

#[cfg(target_os = "macos")]
pub(crate) mod layer;

use anyhow::Context;

pub struct GpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl GpuContext {
    pub fn new() -> anyhow::Result<Arc<GpuContext>> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .context("没有可用的 GPU adapter")?;
        let info = adapter.get_info();
        log::info!("GPU: {} ({:?})", info.name, info.backend);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("kelp"),
            ..Default::default()
        }))
        .context("request_device 失败")?;
        Ok(Arc::new(GpuContext {
            instance,
            adapter,
            device,
            queue,
        }))
    }
}
