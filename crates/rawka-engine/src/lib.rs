//! rawka-engine: lớp giữa bằng Rust của Rawka.
//!
//! - `params`: tham số chỉnh sửa không phá huỷ + sidecar JSON
//! - `pipeline`: toán học màu/tone (tham chiếu CPU, khớp với shader GPU)
//! - `gpu`: xem trước thời gian thực bằng wgpu
//! - `Engine`: phiên làm việc với một ảnh (mở, xem trước, xuất)

pub mod gpu;
pub mod params;
pub mod pipeline;

use params::EditParams;
use pipeline::DevelopConstants;
use rawka_sys::{DecodeOptions, LensResult, LinearImage, Metadata};
use rayon::prelude::*;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use rawka_sys::{has_lensfun, version as core_version};

/// Cạnh dài tối đa của ảnh xem trước.
pub const PREVIEW_MAX_EDGE: u32 = 2048;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("lỗi lõi: {0}")]
    Core(#[from] rawka_sys::CoreError),
    #[error("lỗi đọc/ghi: {0}")]
    Io(#[from] std::io::Error),
    #[error("lỗi mã hoá ảnh: {0}")]
    Image(#[from] image::ImageError),
    #[error("chưa mở ảnh nào")]
    NoImage,
    #[error("lỗi GPU: {0}")]
    Gpu(String),
}

pub type Result<T> = std::result::Result<T, EngineError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LensStatus {
    /// Chưa thử tra cứu hồ sơ.
    Unknown,
    Available,
    NoProfile,
    /// Bản build không có Lensfun.
    Unsupported,
}

/// Thông tin trả về cho giao diện khi mở ảnh.
#[derive(Debug, Clone, Serialize)]
pub struct OpenInfo {
    pub path: String,
    pub file_name: String,
    pub make: String,
    pub model: String,
    pub lens: String,
    pub iso: f32,
    pub shutter_s: f32,
    pub aperture: f32,
    pub focal_mm: f32,
    pub width: u32,
    pub height: u32,
    pub params: EditParams,
    pub decode_ms: u128,
}

pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

struct Session {
    path: PathBuf,
    meta: Metadata,
    full: Arc<LinearImage>,
    preview: LinearImage,
    preview_lens: Option<LinearImage>,
    lens_status: LensStatus,
}

pub struct Engine {
    gpu: Option<gpu::GpuDevelop>,
    session: Option<Session>,
    /// Ảnh nào đang nằm trên GPU: Some(false) = gốc, Some(true) = đã sửa ống kính.
    gpu_base: Option<bool>,
}

impl Engine {
    /// Tạo engine. `use_gpu = false` buộc dùng CPU (hữu ích khi gỡ lỗi / CI).
    pub fn new(use_gpu: bool) -> Self {
        let gpu = if use_gpu { gpu::GpuDevelop::new() } else { None };
        Engine { gpu, session: None, gpu_base: None }
    }

    pub fn backend_name(&self) -> String {
        match &self.gpu {
            Some(g) => format!("GPU: {}", g.adapter_name),
            None => "CPU".into(),
        }
    }

    pub fn lens_status(&self) -> LensStatus {
        self.session.as_ref().map_or(LensStatus::Unknown, |s| s.lens_status)
    }

    /// Mở file RAW: giải mã toàn bộ, tạo ảnh xem trước, đọc sidecar nếu có.
    pub fn open(&mut self, path: &Path) -> Result<OpenInfo> {
        let t0 = std::time::Instant::now();
        let path_str = path.to_str().ok_or_else(|| std::io::Error::other("đường dẫn không phải UTF-8"))?;
        let (full, meta) = rawka_sys::decode_file(path_str, DecodeOptions::default())?;
        let decode_ms = t0.elapsed().as_millis();
        let preview = downscale(&full, PREVIEW_MAX_EDGE);
        let params = params::load_sidecar(path).unwrap_or_default();
        let lens_status = if has_lensfun() { LensStatus::Unknown } else { LensStatus::Unsupported };
        let info = OpenInfo {
            path: path_str.to_string(),
            file_name: path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            make: meta.make.clone(),
            model: meta.model.clone(),
            lens: meta.lens.clone(),
            iso: meta.iso,
            shutter_s: meta.shutter_s,
            aperture: meta.aperture,
            focal_mm: meta.focal_mm,
            width: full.width,
            height: full.height,
            params,
            decode_ms,
        };
        self.session = Some(Session {
            path: path.to_path_buf(),
            meta,
            full: Arc::new(full),
            preview,
            preview_lens: None,
            lens_status,
        });
        self.gpu_base = None;
        Ok(info)
    }

    /// Tạo ảnh xem trước với tham số hiện tại.
    pub fn render_preview(&mut self, params: &EditParams) -> Result<PreviewFrame> {
        let params = params.sanitized();
        let want_lens = params.lens_correction && self.ensure_preview_lens()?;
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        let base = if want_lens { s.preview_lens.as_ref().unwrap_or(&s.preview) } else { &s.preview };
        let consts = DevelopConstants::from_params(&params);

        if let Some(gpu) = self.gpu.as_mut() {
            if self.gpu_base != Some(want_lens) {
                gpu.load(&base.data, base.width, base.height).map_err(EngineError::Gpu)?;
                self.gpu_base = Some(want_lens);
            }
            match gpu.render(&consts) {
                Ok(rgba) => return Ok(PreviewFrame { width: base.width, height: base.height, rgba }),
                Err(e) => log::warn!("GPU lỗi, chuyển sang CPU: {e}"),
            }
        }
        let rgba = pipeline::render_rgba8_cpu(&base.data, &consts);
        Ok(PreviewFrame { width: base.width, height: base.height, rgba })
    }

    /// Tính bản xem trước đã sửa ống kính (một lần). Trả về true nếu có hồ sơ.
    fn ensure_preview_lens(&mut self) -> Result<bool> {
        let s = self.session.as_mut().ok_or(EngineError::NoImage)?;
        match s.lens_status {
            LensStatus::Available => return Ok(true),
            LensStatus::NoProfile | LensStatus::Unsupported => return Ok(false),
            LensStatus::Unknown => {}
        }
        let mut img = LinearImage { width: s.preview.width, height: s.preview.height, data: s.preview.data.clone() };
        match rawka_sys::lens_correct(&mut img, &s.meta, LENS_ALL)? {
            LensResult::Applied => {
                s.preview_lens = Some(img);
                s.lens_status = LensStatus::Available;
                Ok(true)
            }
            LensResult::NoProfile => {
                s.lens_status = LensStatus::NoProfile;
                Ok(false)
            }
        }
    }

    /// Lưu tham số vào sidecar cạnh file RAW.
    pub fn save_params(&self, params: &EditParams) -> Result<()> {
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        params::save_sidecar(&s.path, &params.sanitized())?;
        Ok(())
    }

    /// Xuất JPEG độ phân giải đầy đủ (sRGB, nhúng ICC). Chạy trên CPU với cùng toán học như xem trước.
    pub fn export_jpeg(&self, params: &EditParams, out: &Path, quality: u8) -> Result<()> {
        let (full, meta) = self.export_source()?;
        export_jpeg(&full, &meta, params, out, quality)
    }

    /// Ảnh gốc độ phân giải đầy đủ + metadata, để xuất file mà không giữ khoá Engine.
    pub fn export_source(&self) -> Result<(Arc<LinearImage>, Metadata)> {
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        Ok((Arc::clone(&s.full), s.meta.clone()))
    }

    pub fn current_path(&self) -> Option<&Path> {
        self.session.as_ref().map(|s| s.path.as_path())
    }
}

const LENS_ALL: i32 =
    rawka_sys::ffi::RK_LENS_DISTORTION | rawka_sys::ffi::RK_LENS_TCA | rawka_sys::ffi::RK_LENS_VIGNETTING;

/// Xử lý ảnh đầy đủ rồi ghi JPEG.
pub fn export_jpeg(full: &LinearImage, meta: &Metadata, params: &EditParams, out: &Path, quality: u8) -> Result<()> {
    use image::codecs::jpeg::JpegEncoder;
    use image::ImageEncoder;

    let params = params.sanitized();
    let mut data = full.data.clone();
    if params.lens_correction && has_lensfun() {
        let mut img = LinearImage { width: full.width, height: full.height, data };
        rawka_sys::lens_correct(&mut img, meta, LENS_ALL)?;
        data = img.data;
    }
    let consts = DevelopConstants::from_params(&params);
    data.par_chunks_mut(3).for_each(|p| {
        let d = consts.apply([p[0], p[1], p[2]]);
        p.copy_from_slice(&d);
    });
    let srgb = rawka_sys::rec2020_to_srgb8(&data)?;
    drop(data);

    let file = std::fs::File::create(out)?;
    let mut writer = std::io::BufWriter::new(file);
    let mut enc = JpegEncoder::new_with_quality(&mut writer, quality.clamp(1, 100));
    let _ = enc.set_icc_profile(rawka_sys::srgb_icc());
    enc.write_image(&srgb, full.width, full.height, image::ExtendedColorType::Rgb8)?;
    Ok(())
}

/// Thu nhỏ bằng lọc hộp (trung bình vùng) sao cho cạnh dài <= max_edge.
pub fn downscale(src: &LinearImage, max_edge: u32) -> LinearImage {
    let long = src.width.max(src.height);
    let f = long.div_ceil(max_edge).max(1) as usize;
    if f == 1 {
        return LinearImage { width: src.width, height: src.height, data: src.data.clone() };
    }
    let (sw, sh) = (src.width as usize, src.height as usize);
    let (w, h) = (sw / f, sh / f);
    let mut data = vec![0f32; w * h * 3];
    let norm = 1.0 / (f * f) as f32;
    data.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let mut acc = [0f32; 3];
            for dy in 0..f {
                let base = ((y * f + dy) * sw + x * f) * 3;
                for dx in 0..f {
                    let i = base + dx * 3;
                    acc[0] += src.data[i];
                    acc[1] += src.data[i + 1];
                    acc[2] += src.data[i + 2];
                }
            }
            row[x * 3..x * 3 + 3].copy_from_slice(&acc.map(|v| v * norm));
        }
    });
    LinearImage { width: w as u32, height: h as u32, data }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_averages() {
        let src = LinearImage { width: 4, height: 2, data: (0..24).map(|v| v as f32).collect() };
        let d = downscale(&src, 2);
        assert_eq!((d.width, d.height), (2, 1));
        // Pixel (0,0) trung bình của pixel 0,1,4,5 -> kênh R: (0+3+12+15)/4
        assert_eq!(d.data[0], 7.5);
    }

    #[test]
    fn cpu_and_gpu_agree() {
        let Some(mut gpu) = gpu::GpuDevelop::new() else {
            eprintln!("bỏ qua: không có GPU");
            return;
        };
        let base = EditParams { exposure: 0.7, temperature: 30.0, tint: -10.0, contrast: 40.0, ..Default::default() };
        let mut full = EditParams { highlights: -60.0, shadows: 45.0, whites: -30.0, blacks: -20.0, ..base.clone() };
        full.curve.rgb = vec![[0.0, 0.05], [0.3, 0.25], [0.7, 0.8], [1.0, 1.0]];
        full.curve.blue = vec![[0.0, 0.0], [0.5, 0.55], [1.0, 1.0]];
        full.hsl.hue = [20.0, -40.0, 0.0, 60.0, 0.0, -30.0, 0.0, 10.0];
        full.hsl.saturation = [-50.0, 30.0, 80.0, -100.0, 0.0, 40.0, 0.0, 0.0];
        full.hsl.luminance = [0.0, 50.0, -30.0, 0.0, 70.0, -60.0, 20.0, 0.0];
        // Ảnh thử có màu thật (không chỉ xám) để HSL có việc làm.
        let data: Vec<f32> = (0..300)
            .map(|i| {
                let px = i / 3;
                let ch = i % 3;
                let v = ((px * (ch + 3) * 7919) % 97) as f32 / 97.0;
                v * v * 1.4
            })
            .collect();
        gpu.load(&data, 10, 10).unwrap();
        for p in [base, full] {
            let c = DevelopConstants::from_params(&p);
            let g = gpu.render(&c).unwrap();
            let cpu = pipeline::render_rgba8_cpu(&data, &c);
            let max_diff = g.iter().zip(&cpu).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
            assert!(max_diff <= 1, "chênh lệch CPU/GPU = {max_diff} ({p:?})");
        }
    }
}
