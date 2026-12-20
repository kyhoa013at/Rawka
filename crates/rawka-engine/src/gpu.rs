//! Xem trước thời gian thực trên GPU bằng wgpu (compute shader WGSL).
//!
//! Ảnh xem trước (đã thu nhỏ) được tải lên GPU một lần khi mở ảnh; mỗi lần kéo
//! thanh trượt chỉ cập nhật uniform và chạy lại shader, rồi đọc về RGBA8 để
//! giao diện vẽ lên canvas.
//!
//! Bước tiếp theo (xem docs/ROADMAP.md): vẽ thẳng lên surface wgpu để bỏ bước
//! đọc ngược về CPU.

use crate::masks::{Locals, PixelMap, MAX_MASKS};
use crate::pipeline::{DevelopConstants, LUT_SIZE};
use bytemuck::Zeroable;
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
    color: [f32; 4],
    grade: [[f32; 4]; 5],
    // Hiệu ứng (effects::Effects): vig, vig2, grain, out, map
    fx: [[f32; 4]; 5],
    map0: [f32; 4],
    map1: [f32; 4],
    map2: [f32; 4],
    ldims: [u32; 4],
    masks: [MaskU; MAX_MASKS],
}

/// Khớp với `LocalMask` trong develop.wgsl.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MaskU {
    info: [u32; 4],
    rdim: [u32; 4],
    shape0: [f32; 4],
    shape1: [f32; 4],
    range: [f32; 4],
    s0: [f32; 4],
    s1: [f32; 4],
    s2: [f32; 4],
    disp: [f32; 4],
}

fn rows(m: &[[f32; 3]; 3]) -> [[f32; 4]; 3] {
    m.map(|r| [r[0], r[1], r[2], 0.0])
}

struct Loaded {
    pixels: u32,
    width: u32,
    src: wgpu::Buffer,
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
    /// Raster mặt nạ nối tiếp nhau.
    rasters: wgpu::Buffer,
    /// (id raster, vị trí) của từng raster đang nằm trong `rasters`.
    raster_layout: Vec<(u64, u32)>,
    loaded: Option<Loaded>,
    pub adapter_name: String,
}

impl GpuDevelop {
    /// Khởi tạo GPU. Trả `None` nếu máy không có adapter phù hợp (dùng CPU thay thế).
    pub fn new() -> Option<Self> {
        // Tạo nhiều thiết bị Vulkan cùng lúc (các bài kiểm thử chạy song song) làm một số trình
        // điều khiển lỗi bộ nhớ (thấy ở set_debug_utils_object_name): tạo lần lượt.
        static CREATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = CREATE.lock().unwrap_or_else(|e| e.into_inner());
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
        let rasters = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mask-rasters"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Some(GpuDevelop {
            device,
            queue,
            pipeline,
            uniforms,
            lut,
            rasters,
            raster_layout: Vec::new(),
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
        let bind_group = self.bind_group(&src, &dst);
        let groups_x = pixels.div_ceil(WORKGROUP).clamp(1, 65535);
        let row_width = groups_x * WORKGROUP;
        let groups_y = pixels.div_ceil(row_width).max(1);
        self.loaded =
            Some(Loaded { pixels, width, src, groups: (groups_x, groups_y), row_width, bind_group, dst, readback });
        Ok(())
    }

    fn bind_group(&self, src: &wgpu::Buffer, dst: &wgpu::Buffer) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("develop-bg"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: src.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: dst.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: self.lut.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: self.rasters.as_entire_binding() },
            ],
        })
    }

    /// Tải lên GPU các raster mặt nạ khác lần trước; trả vị trí bắt đầu của từng raster.
    ///
    /// Khi đang vẽ cọ, mỗi khung chỉ raster của mặt nạ đang vẽ đổi (các raster khác lấy từ
    /// cache, cùng id), nên chỉ tải lại raster đó thay vì toàn bộ (~2,8 MB mỗi raster).
    fn upload_rasters(&mut self, loc: &Locals) -> Result<Vec<u32>, String> {
        let mut offsets = Vec::with_capacity(loc.rasters.len());
        let mut total = 0usize;
        for r in &loc.rasters {
            offsets.push(total as u32);
            total += r.data.len();
        }
        let layout: Vec<(u64, u32)> = loc.rasters.iter().map(|r| r.id).zip(offsets.iter().copied()).collect();
        if layout == self.raster_layout {
            return Ok(offsets);
        }
        let bytes = (total.max(4) * 4) as u64;
        if bytes > self.device.limits().max_storage_buffer_binding_size {
            return Err("raster mặt nạ quá lớn cho GPU".into());
        }
        let realloc = self.rasters.size() < bytes;
        if realloc {
            self.rasters = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mask-rasters"),
                size: bytes.next_power_of_two(),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            if let Some(l) = &self.loaded {
                let bg = self.bind_group(&l.src, &l.dst);
                self.loaded.as_mut().unwrap().bind_group = bg;
            }
        }
        for (k, (r, off)) in loc.rasters.iter().zip(&offsets).enumerate() {
            if realloc || self.raster_layout.get(k) != Some(&(r.id, *off)) {
                self.queue.write_buffer(&self.rasters, *off as u64 * 4, bytemuck::cast_slice(&r.data));
            }
        }
        self.raster_layout = layout;
        Ok(offsets)
    }

    /// Chạy shader với tham số mới, trả về RGBA8 sRGB.
    pub fn render(&mut self, c: &DevelopConstants) -> Result<Vec<u8>, String> {
        self.render_local(c, None)
    }

    /// Như `render`, có mặt nạ cục bộ; `map` ánh xạ điểm ảnh đã tải -> điểm ảnh nguồn.
    pub fn render_local(&mut self, c: &DevelopConstants, loc: Option<(&Locals, &PixelMap)>) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        self.render_local_into(c, loc, &mut out)?;
        Ok(out)
    }

    /// Như `render_local`, nối RGBA8 vào cuối `out` (cho phép chừa sẵn phần đầu gói IPC).
    pub fn render_local_into(
        &mut self,
        c: &DevelopConstants,
        loc: Option<(&Locals, &PixelMap)>,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        let offsets = match loc {
            Some((l, _)) if !l.is_empty() => self.upload_rasters(l)?,
            _ => Vec::new(),
        };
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
            tone: [c.contrast_c, c.sig_a, c.sig_k, c.hue_preserve],
            dims: [l.pixels, l.row_width, LUT_SIZE as u32, 0],
            m1: [[0.0; 4]; 3],
            m1_inv: [[0.0; 4]; 3],
            m2: [[0.0; 4]; 3],
            m2_inv: [[0.0; 4]; 3],
            bands: [[0.0; 4]; 8],
            color: [0.0; 4],
            grade: [[0.0; 4]; 5],
            fx: [[0.0; 4]; 5],
            map0: [0.0, 0.0, 0.0, 1.0],
            map1: [0.0, 0.0, 0.0, 1.0],
            map2: [0.0, 0.0, 1.0, 0.0],
            ldims: [l.width, 0, 0, 0],
            masks: [MaskU::zeroed(); MAX_MASKS],
        };
        if let Some((loc, map)) = loc.filter(|(l, _)| !l.is_empty()) {
            // Chuẩn hoá để hàng cuối có hệ số tự do = 1 (giữ độ chính xác f32).
            let m = map.m;
            let k = if m[2][2].abs() > 1e-12 { 1.0 / m[2][2] } else { 1.0 };
            let r = |i: usize| [(m[i][0] * k) as f32, (m[i][1] * k) as f32, (m[i][2] * k) as f32];
            let (r0, r1, r2) = (r(0), r(1), r(2));
            u.map0 = [r0[0], r0[1], r0[2], loc.src_w];
            u.map1 = [r1[0], r1[1], r1[2], loc.src_h];
            u.map2 = [r2[0], r2[1], r2[2], 0.0];
            let n = loc.masks.len().min(MAX_MASKS);
            u.ldims[1] = n as u32;
            u.ldims[2] = loc.overlay.map_or(0, |k| k as u32 + 1);
            for (k, m) in loc.masks.iter().take(n).enumerate() {
                let (off, rw, rh) = match loc.rasters.get(m.raster) {
                    Some(r) => (offsets[m.raster], r.w, r.h),
                    None => (0, 1, 1),
                };
                let [s0, s1, s2] = rows(&m.scene);
                u.masks[k] = MaskU {
                    info: [m.kind, m.flags, off, 0],
                    rdim: [rw, rh, 0, 0],
                    shape0: m.shape0,
                    shape1: m.shape1,
                    range: m.range,
                    s0,
                    s1,
                    s2,
                    disp: m.disp,
                };
            }
        }
        if let Some(h) = &c.hsl {
            flags |= 2;
            u.m1 = rows(&h.m1);
            u.m1_inv = rows(&h.m1_inv);
            u.m2 = rows(&h.m2);
            u.m2_inv = rows(&h.m2_inv);
            u.bands = h.bands;
            u.color = h.global;
            u.grade = h.grade;
        }
        if let Some(e) = c.effects.filter(|e| e.is_placed()) {
            flags |= 4;
            u.fx = [e.vig, e.vig2, e.grain, e.out, e.map];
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
        {
            let view = l.readback.get_mapped_range(..).map_err(|e| e.to_string())?;
            out.extend_from_slice(&view);
        }
        l.readback.unmap();
        Ok(())
    }
}
