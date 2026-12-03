//! Xem trước thời gian thực trên GPU bằng wgpu (compute shader WGSL).
//!
//! Ảnh xem trước (đã thu nhỏ) được tải lên GPU một lần khi mở ảnh; mỗi lần kéo
//! thanh trượt chỉ cập nhật uniform và chạy lại shader, rồi đọc về RGBA8 để
//! giao diện vẽ lên canvas.
//!
//! Bước tiếp theo (xem docs/ROADMAP.md): vẽ thẳng lên surface wgpu để bỏ bước
//! đọc ngược về CPU.

use crate::pipeline::{DevelopConstants, LUT_SIZE};
use wgpu::util::DeviceExt;

const WORKGROUP: u32 = 256;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    row0: [f32; 4],
    row1: [f32; 4],
    row2: [f32; 4],
    tone: [f32; 4],
    dims: [u32; 4],
    m1: [[f32; 4]; 3],
    m1_inv: [[f32; 4]; 3],
    m2: [[f32; 4]; 3],
    m2_inv: [[f32; 4]; 3],
    bands: [[f32; 4]; 8],
}

fn rows(m: &[[f32; 3]; 3]) -> [[f32; 4]; 3] {
    m.map(|r| [r[0], r[1], r[2], 0.0])
}

struct Loaded {
    pixels: u32,
    groups: (u32, u32),
    row_width: u32,
    bind_group: wgpu::BindGroup,
    dst: wgpu::Buffer,
    readback: wgpu::Buffer,
}

pub struct GpuDevelop {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    uniforms: wgpu::Buffer,
    lut: wgpu::Buffer,
    loaded: Option<Loaded>,
    pub adapter_name: String,
}

impl GpuDevelop {
    /// Khởi tạo GPU. Trả `None` nếu máy không có adapter phù hợp (dùng CPU thay thế).
    pub fn new() -> Option<Self> {
        pollster::block_on(Self::new_async())
    }

    async fn new_async() -> Option<Self> {
        let adapter = Self::pick_adapter().await?;
        let info = adapter.get_info();
        let mut limits = wgpu::Limits::default();
        let al = adapter.limits();
        limits.max_storage_buffer_binding_size = al.max_storage_buffer_binding_size;
        limits.max_buffer_size = al.max_buffer_size;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("rawka"),
                required_limits: limits,
                ..Default::default()
            })
            .await
            .ok()?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/develop.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("develop"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("develop-uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lut = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tone-lut"),
            size: (LUT_SIZE * 3 * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Some(GpuDevelop {
            device,
            queue,
            pipeline,
            uniforms,
            lut,
            loaded: None,
            adapter_name: format!("{} ({:?})", info.name, info.backend),
        })
    }

    /// Chọn adapter: ưu tiên Vulkan/Metal/DX12 (`Backends::PRIMARY`).
    ///
    /// Biến môi trường `WGPU_BACKEND` (vd. `vulkan`, `gl`, `dx12`) ghi đè lựa chọn này.
    /// Chỉ khi không đặt biến đó và không có backend chính nào thì mới thử OpenGL/GLES.
    async fn pick_adapter() -> Option<wgpu::Adapter> {
        let from_env = wgpu::Backends::from_env();
        let mut attempts = vec![from_env.unwrap_or(wgpu::Backends::PRIMARY)];
        if from_env.is_none() {
            attempts.push(wgpu::Backends::GL);
        }
        for backends in attempts {
            let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
            desc.backends = backends;
            let instance = wgpu::Instance::new(desc);
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    force_fallback_adapter: false,
                    compatible_surface: None,
                    ..Default::default()
                })
                .await;
            match adapter {
                Ok(a) => return Some(a),
                Err(e) => log::info!("không có adapter cho {backends:?}: {e}"),
            }
        }
        None
    }

    /// Tải ảnh xem trước (Rec.2020 tuyến tính, RGB xen kẽ) lên GPU.
    pub fn load(&mut self, rgb: &[f32], width: u32, height: u32) -> Result<(), String> {
        let pixels = width * height;
        if rgb.len() != pixels as usize * 3 {
            return Err("kích thước ảnh không khớp".into());
        }
        let max = self.device.limits().max_storage_buffer_binding_size;
        if pixels as u64 * 16 > max {
            return Err(format!("ảnh xem trước quá lớn cho GPU ({pixels} điểm ảnh)"));
        }
        let rgba: Vec<f32> = rgb.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 0.0]).collect();
        let src = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("preview-src"),
            contents: bytemuck::cast_slice(&rgba),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let out_size = pixels as u64 * 4;
        let dst = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview-dst"),
            size: out_size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview-readback"),
            size: out_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("develop-bg"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: src.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: dst.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: self.lut.as_entire_binding() },
            ],
        });
        let groups_x = pixels.div_ceil(WORKGROUP).clamp(1, 65535);
        let row_width = groups_x * WORKGROUP;
        let groups_y = pixels.div_ceil(row_width).max(1);
        self.loaded = Some(Loaded { pixels, groups: (groups_x, groups_y), row_width, bind_group, dst, readback });
        Ok(())
    }

    /// Chạy shader với tham số mới, trả về RGBA8 sRGB.
    pub fn render(&self, c: &DevelopConstants) -> Result<Vec<u8>, String> {
        let l = self.loaded.as_ref().ok_or("chưa tải ảnh lên GPU")?;
        let [row0, row1, row2] = rows(&c.matrix);
        let mut flags = 0u32;
        if let Some(lut) = &c.tone_lut {
            flags |= 1;
            self.queue.write_buffer(&self.lut, 0, bytemuck::cast_slice(lut));
        }
        let mut u = Uniforms {
            row0,
            row1,
            row2,
            tone: [c.contrast_c, c.sig_a, c.sig_k, 0.0],
            dims: [l.pixels, l.row_width, LUT_SIZE as u32, 0],
            m1: [[0.0; 4]; 3],
            m1_inv: [[0.0; 4]; 3],
            m2: [[0.0; 4]; 3],
            m2_inv: [[0.0; 4]; 3],
            bands: [[0.0; 4]; 8],
        };
        if let Some(h) = &c.hsl {
            flags |= 2;
            u.m1 = rows(&h.m1);
            u.m1_inv = rows(&h.m1_inv);
            u.m2 = rows(&h.m2);
            u.m2_inv = rows(&h.m2_inv);
            u.bands = h.bands;
        }
        u.dims[3] = flags;
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("develop") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: None, timestamp_writes: None });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &l.bind_group, &[]);
            pass.dispatch_workgroups(l.groups.0, l.groups.1, 1);
        }
        enc.copy_buffer_to_buffer(&l.dst, 0, &l.readback, 0, l.pixels as u64 * 4);
        self.queue.submit(Some(enc.finish()));

        let (tx, rx) = std::sync::mpsc::channel();
        l.readback.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        let out = {
            let view = l.readback.get_mapped_range(..).map_err(|e| e.to_string())?;
            view.to_vec()
        };
        l.readback.unmap();
        Ok(out)
    }
}
