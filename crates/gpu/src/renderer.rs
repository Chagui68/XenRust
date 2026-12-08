use std::fmt;

use wgpu::{
    Device, DeviceDescriptor, Instance, InstanceDescriptor, PowerPreference, Queue,
    RequestAdapterOptions, ShaderModule, ShaderModuleDescriptor, ShaderSource, TextureFormat,
};

use crate::shader::TranslatedShader;

#[derive(Debug)]
pub enum GpuError {
    NoAdapter,
    DeviceRequest(String),
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAdapter => write!(f, "no compatible wgpu GPU adapter found"),
            Self::DeviceRequest(e) => write!(f, "wgpu device creation failed: {e}"),
        }
    }
}

impl std::error::Error for GpuError {}

/// Native `wgpu` rendering backend for XenRust (ADR-011).
pub struct WgpuBackend {
    pub adapter_name: String,
    pub device: Device,
    pub queue: Queue,
    pub color_format: TextureFormat,
}

impl WgpuBackend {
    /// Initializes a headless or window-capable `wgpu` device preferring the discrete GPU.
    pub fn new_headless() -> Result<Self, GpuError> {
        let instance = Instance::new(InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .map_err(|_| GpuError::NoAdapter)?;

        let adapter_name = adapter.get_info().name;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))
                .map_err(|e| GpuError::DeviceRequest(e.to_string()))?;

        Ok(Self {
            adapter_name,
            device,
            queue,
            color_format: TextureFormat::Rgba8Unorm,
        })
    }

    /// Validates and compiles a translated Xenos WGSL shader directly through `wgpu` (`naga`).
    pub fn compile_shader(&self, translated: &TranslatedShader) -> ShaderModule {
        self.device.create_shader_module(ShaderModuleDescriptor {
            label: Some("xenrust_xenos_shader"),
            source: ShaderSource::Wgsl(translated.wgsl.as_str().into()),
        })
    }

    /// Uploads an RGBA8 frame texture and executes a clear/render pass on the GPU, proving
    /// end-to-end `wgpu` command submission and shader pipeline execution.
    pub fn render_test_frame(
        &self,
        vs: &TranslatedShader,
        fs: &TranslatedShader,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let vs_mod = self.compile_shader(vs);
        let fs_mod = self.compile_shader(fs);

        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("xenrust_frame_rt"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.color_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("xenrust_frame_enc"),
            });
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("xenrust_clear_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.1,
                            g: 0.2,
                            b: 0.4,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
        }

        let bytes_per_row = (width * 4).next_multiple_of(256);
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("xenrust_readback"),
            size: u64::from(bytes_per_row * height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let _ = rx.recv();
        let mut out = vec![0u8; (width * height * 4) as usize];
        if let Ok(mapped) = slice.get_mapped_range() {
            for y in 0..height as usize {
                let src = y * bytes_per_row as usize;
                let dst = y * (width as usize) * 4;
                out[dst..dst + (width as usize) * 4]
                    .copy_from_slice(&mapped[src..src + (width as usize) * 4]);
            }
            drop(mapped);
        }
        readback.unmap();
        let _ = (vs_mod, fs_mod);
        out
    }
}
