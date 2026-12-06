//! rawka-engine: lớp giữa bằng Rust của Rawka.
//!
//! - `params`: tham số chỉnh sửa không phá huỷ + sidecar JSON
//! - `pipeline`: toán học màu/tone (tham chiếu CPU, khớp với shader GPU)
//! - `gpu`: xem trước thời gian thực bằng wgpu
//! - `library`: thư viện ảnh (quét thư mục, thumbnail, sao/nhãn màu)
//! - `Engine`: phiên làm việc với một ảnh (mở, xem trước, xuất)

pub mod denoise;
pub mod geometry;
pub mod gpu;
pub mod history;
pub mod library;
pub mod masks;
pub mod params;
pub mod pipeline;
pub mod presets;
pub mod render;

use denoise::NoiseSigma;
use history::PackedHistory;
use masks::{Locals, MaskKind, MaskRaster, PixelMap, Up};
use params::{DemosaicMethod, EditParams};
use pipeline::DevelopConstants;
use rawka_sys::{DecodeOptions, LinearImage, Metadata};
use rayon::prelude::*;
use render::{Level, Region};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use rawka_sys::{has_lensfun, version as core_version};

/// Cạnh dài tối đa của ảnh xem trước.
pub const PREVIEW_MAX_EDGE: u32 = 2048;
/// Giới hạn số điểm ảnh của một vùng xem chi tiết (tránh yêu cầu vô lý từ giao diện).
pub const REGION_MAX_PIXELS: u64 = 24_000_000;
/// Số hàng mỗi dải khi xuất file (giới hạn bộ nhớ đệm của giảm nhiễu/sửa ống kính).
const EXPORT_STRIP_ROWS: u32 = 512;
/// Số điểm ảnh mỗi khối chuyển màu song song khi xuất.
const CMS_CHUNK_PIXELS: usize = 32 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("lỗi lõi: {0}")]
    Core(#[from] rawka_sys::CoreError),
    #[error("lỗi đọc/ghi: {0}")]
    Io(#[from] std::io::Error),
    #[error("lỗi mã hoá ảnh: {0}")]
    Image(#[from] image::ImageError),
    #[error("lỗi mã hoá JPEG: {0}")]
    Jpeg(#[from] jpeg_encoder::EncodingError),
    #[error("chưa mở ảnh nào")]
    NoImage,
    #[error("lỗi GPU: {0}")]
    Gpu(String),
    #[error("tham số không hợp lệ: {0}")]
    Invalid(String),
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
    pub lens_status: LensStatus,
    /// Tên ống kính khớp trong cơ sở dữ liệu Lensfun.
    pub lens_profile: Option<String>,
    /// Lịch sử chỉnh sửa đọc từ sidecar (rỗng nếu chưa có), dạng nén.
    pub history: PackedHistory,
    pub history_index: usize,
}

/// Ảnh RGBA8 sRGB (xem trước / vùng 100%).
///
/// Bộ đệm chừa sẵn `IPC_HEADER` byte đầu cho phần đầu gói IPC ([rộng u32 LE][cao u32 LE]), để
/// giao diện nhận khung (~11 MB với ảnh 2048 px) mà không phải sao chép lại.
pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    buf: Vec<u8>,
}

impl PreviewFrame {
    pub const IPC_HEADER: usize = 8;

    /// Bộ đệm rỗng đã chừa phần đầu, đủ chỗ cho `pixels` điểm RGBA.
    fn header_buf(pixels: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(Self::IPC_HEADER + pixels * 4);
        v.resize(Self::IPC_HEADER, 0);
        v
    }

    pub fn rgba(&self) -> &[u8] {
        &self.buf[Self::IPC_HEADER..]
    }

    /// Gói IPC `[rộng u32 LE][cao u32 LE][RGBA8...]`, không sao chép điểm ảnh.
    pub fn into_ipc_bytes(mut self) -> Vec<u8> {
        self.buf[0..4].copy_from_slice(&self.width.to_le_bytes());
        self.buf[4..8].copy_from_slice(&self.height.to_le_bytes());
        self.buf
    }
}

/// Tuỳ chọn giải mã của ảnh đang mở; đổi thì phải giải mã lại.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DecodeSettings {
    demosaic: DemosaicMethod,
    highlights: bool,
}

impl DecodeSettings {
    fn of(p: &EditParams) -> Self {
        DecodeSettings { demosaic: p.demosaic, highlights: p.highlight_reconstruction }
    }
}

struct Session {
    path: PathBuf,
    meta: Metadata,
    decode: DecodeSettings,
    full: Arc<LinearImage>,
    preview: LinearImage,
    /// Kích thước gốc / kích thước ảnh xem trước.
    preview_factor: f64,
    noise_full: Option<NoiseSigma>,
    noise_preview: NoiseSigma,
    lens_status: LensStatus,
    lens_profile: Option<String>,
    /// Ảnh xem trước tuyến tính đã qua giảm nhiễu/ống kính/hình học, theo khoá tham số.
    preview_cache: Option<(String, Arc<LinearImage>)>,
    /// Vùng chi tiết gần nhất (xem 100%).
    detail_cache: Option<(String, Arc<LinearImage>)>,
    /// Raster mặt nạ (nét cọ, bầu trời) theo khoá băm.
    mask_cache: HashMap<u64, Arc<MaskRaster>>,
    mask_cache_order: Vec<u64>,
    /// Bầu trời phát hiện tự động, theo hướng "lên" của ảnh đầu ra.
    sky_cache: Option<(Up, Arc<MaskRaster>)>,
}

const MASK_CACHE_MAX: usize = 32;

impl Session {
    fn noise_full(&mut self) -> NoiseSigma {
        let full = &self.full;
        *self
            .noise_full
            .get_or_insert_with(|| denoise::estimate_noise(&full.data, full.width as usize, full.height as usize))
    }

    fn cache_put(&mut self, key: u64, r: Arc<MaskRaster>) {
        if self.mask_cache.insert(key, r).is_none() {
            self.mask_cache_order.push(key);
        }
        while self.mask_cache_order.len() > MASK_CACHE_MAX {
            let old = self.mask_cache_order.remove(0);
            self.mask_cache.remove(&old);
        }
    }

    fn sky(&mut self, up: Up) -> Arc<MaskRaster> {
        if let Some((u, r)) = &self.sky_cache {
            if *u == up {
                return Arc::clone(r);
            }
        }
        let r = Arc::new(masks::detect_sky(&self.preview, self.full.width, self.full.height, up));
        self.sky_cache = Some((up, Arc::clone(&r)));
        r
    }

    /// Raster cho từng mặt nạ cần raster (nét cọ, bầu trời); `None` cho mặt nạ không cần.
    ///
    /// Khi đang vẽ, mỗi lần chỉ nét cuối thay đổi: raster của các nét trước được giữ trong cache
    /// nên chỉ phải vẽ lại một nét.
    fn mask_rasters(&mut self, p: &EditParams) -> Vec<Option<Arc<MaskRaster>>> {
        let (fw, fh) = (self.full.width, self.full.height);
        let gm = geometry::GeomMap::new(fw, fh, &p.geometry);
        let up = masks::up_direction(&gm);
        let mut out = Vec::with_capacity(p.masks.len());
        for m in p.masks.iter().take(masks::MAX_MASKS) {
            if !m.needs_raster() {
                out.push(None);
                continue;
            }
            let sky = m.kind == MaskKind::Sky;
            let base_key = (fw, fh, sky, sky && m.invert, if sky { Some(up) } else { None });
            // Băm thẳng bit của toạ độ: hàm này chạy mỗi khung xem trước, không nên tuần tự hoá JSON.
            let key_of = |strokes: &[masks::Stroke]| {
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut h = DefaultHasher::new();
                base_key.hash(&mut h);
                h.write_usize(strokes.len());
                strokes.iter().for_each(|st| st.hash_into(&mut h));
                h.finish()
            };
            let n = m.strokes.len();
            let full_key = key_of(&m.strokes);
            if let Some(r) = self.mask_cache.get(&full_key) {
                out.push(Some(Arc::clone(r)));
                continue;
            }
            let prefix_key = if n > 0 { Some(key_of(&m.strokes[..n - 1])) } else { None };
            let mut raster = match prefix_key.and_then(|k| self.mask_cache.get(&k)) {
                Some(prefix) => (**prefix).clone(),
                None => {
                    let mut r = if sky {
                        let mut r = (*self.sky(up)).clone();
                        if m.invert {
                            r.data.iter_mut().for_each(|v| *v = 1.0 - *v);
                        }
                        r
                    } else {
                        let (rw, rh) = masks::raster_dims(fw, fh);
                        MaskRaster::new(rw, rh)
                    };
                    for st in &m.strokes[..n.saturating_sub(1)] {
                        r.paint(st);
                    }
                    if let Some(k) = prefix_key {
                        self.cache_put(k, Arc::new(r.clone()));
                    }
                    r
                }
            };
            if let Some(last) = m.strokes.last() {
                raster.paint(last);
            }
            let r = Arc::new(raster);
            self.cache_put(full_key, Arc::clone(&r));
            out.push(Some(r));
        }
        out
    }
}

/// Khoá cho phần "nền" của ảnh (mọi thứ trước develop). Đổi khoá thì phải tính lại nền.
fn base_key(p: &EditParams) -> String {
    serde_json::to_string(&(
        &p.geometry,
        p.lens_correction,
        p.lens_distortion,
        p.lens_tca,
        p.lens_vignetting,
        p.nr_luma,
        p.nr_chroma,
        p.demosaic,
        p.highlight_reconstruction,
    ))
    .unwrap_or_default()
}

fn decode(path: &Path, d: DecodeSettings) -> Result<(LinearImage, Metadata)> {
    let path_str = path.to_str().ok_or_else(|| std::io::Error::other("đường dẫn không phải UTF-8"))?;
    let opts = DecodeOptions { half_size: false, demosaic: d.demosaic.to_core(), reconstruct_highlights: d.highlights };
    Ok(rawka_sys::decode_file(path_str, opts)?)
}

fn develop_cpu(lin: &LinearImage, consts: &DevelopConstants, loc: Option<(&Locals, &PixelMap)>) -> PreviewFrame {
    let n = lin.data.len() / 3;
    let mut buf = PreviewFrame::header_buf(n);
    buf.resize(PreviewFrame::IPC_HEADER + n * 4, 0);
    pipeline::render_rgba8_cpu_into(
        &lin.data,
        lin.width.max(1) as usize,
        consts,
        loc,
        &mut buf[PreviewFrame::IPC_HEADER..],
    );
    PreviewFrame { width: lin.width, height: lin.height, buf }
}

pub struct Engine {
    gpu: Option<gpu::GpuDevelop>,
    session: Option<Session>,
    /// Khoá của ảnh nền đang nằm trên GPU.
    gpu_key: Option<String>,
}

impl Engine {
    /// Tạo engine. `use_gpu = false` buộc dùng CPU (hữu ích khi gỡ lỗi / CI).
    pub fn new(use_gpu: bool) -> Self {
        let gpu = if use_gpu { gpu::GpuDevelop::new() } else { None };
        Engine { gpu, session: None, gpu_key: None }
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

    /// Mở file RAW: giải mã toàn bộ (theo thuật toán demosaic trong sidecar), tạo ảnh xem
    /// trước, tra hồ sơ ống kính.
    ///
    /// Ảnh đang mở được giải phóng **trước** khi giải mã (ảnh 45 MP dạng float ~540 MB; giữ cả
    /// hai thì đỉnh bộ nhớ gấp đôi). Vì vậy nếu giải mã lỗi, engine không còn ảnh nào.
    pub fn open(&mut self, path: &Path) -> Result<OpenInfo> {
        self.close();
        let t0 = std::time::Instant::now();
        let sidecar = params::load_sidecar_full(path);
        let params = sidecar.as_ref().map(|s| s.params.clone()).unwrap_or_default();
        let (history, history_index) = sidecar.map(|s| (s.history, s.history_index)).unwrap_or_default();
        let settings = DecodeSettings::of(&params.sanitized());
        let (full, meta) = decode(path, settings)?;
        let decode_ms = t0.elapsed().as_millis();
        let (lens_status, lens_profile) = if !has_lensfun() {
            (LensStatus::Unsupported, None)
        } else {
            match rawka_sys::lens_find(&meta) {
                Ok(Some(name)) => (LensStatus::Available, Some(name)),
                Ok(None) => (LensStatus::NoProfile, None),
                Err(e) => {
                    log::warn!("tra hồ sơ ống kính lỗi: {e}");
                    (LensStatus::NoProfile, None)
                }
            }
        };
        let info = OpenInfo {
            path: path.to_string_lossy().into_owned(),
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
            params: params.clone(),
            decode_ms,
            lens_status,
            lens_profile: lens_profile.clone(),
            history,
            history_index,
        };
        self.session = Some(Self::make_session(path.to_path_buf(), full, meta, settings, lens_status, lens_profile));
        self.gpu_key = None;
        Ok(info)
    }

    fn make_session(
        path: PathBuf,
        full: LinearImage,
        meta: Metadata,
        decode: DecodeSettings,
        lens_status: LensStatus,
        lens_profile: Option<String>,
    ) -> Session {
        let preview = downscale(&full, PREVIEW_MAX_EDGE);
        let preview_factor = full.width as f64 / preview.width.max(1) as f64;
        let noise_preview = denoise::estimate_noise(&preview.data, preview.width as usize, preview.height as usize);
        Session {
            path,
            meta,
            decode,
            full: Arc::new(full),
            preview,
            preview_factor,
            noise_full: None,
            noise_preview,
            lens_status,
            lens_profile,
            preview_cache: None,
            detail_cache: None,
            mask_cache: HashMap::new(),
            mask_cache_order: Vec::new(),
            sky_cache: None,
        }
    }

    /// Đóng ảnh đang mở, giải phóng ảnh gốc, ảnh xem trước và các cache.
    pub fn close(&mut self) {
        self.session = None;
        self.gpu_key = None;
    }

    /// Giải mã lại nếu tuỳ chọn giải mã (demosaic, khôi phục vùng cháy) thay đổi.
    ///
    /// Ảnh cũ được giải phóng trước khi giải mã lại (như `open`). Nếu giải mã lỗi thì thử khôi
    /// phục bằng tuỳ chọn cũ; vẫn lỗi thì engine không còn ảnh nào.
    fn ensure_decoded(&mut self, p: &EditParams) -> Result<()> {
        let m = DecodeSettings::of(p);
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        if s.decode == m {
            return Ok(());
        }
        let s = self.session.take().ok_or(EngineError::NoImage)?;
        self.gpu_key = None;
        let (path, old, lens_status, lens_profile) = (s.path, s.decode, s.lens_status, s.lens_profile);
        // Ảnh làm việc cũ có thể còn được giữ bởi một lần xuất file đang chạy (Arc); khi đó
        // bộ nhớ được trả lại lúc xuất xong.
        drop((s.full, s.preview, s.preview_cache, s.detail_cache, s.mask_cache, s.sky_cache));
        let (decoded, used) = match decode(&path, m) {
            Ok(d) => (d, m),
            Err(e) => {
                log::warn!("giải mã lại bằng {m:?} lỗi: {e}; khôi phục {old:?}");
                (decode(&path, old)?, old)
            }
        };
        let (full, meta) = decoded;
        self.session = Some(Self::make_session(path, full, meta, used, lens_status, lens_profile));
        if used != m {
            return Err(EngineError::Invalid(format!("không giải mã được với tuỳ chọn {m:?}")));
        }
        Ok(())
    }

    /// Kích thước ảnh đầu ra (sau cắt/xoay) ở độ phân giải gốc.
    pub fn output_dims(&self, params: &EditParams) -> Result<(u32, u32)> {
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        Ok(geometry::output_dims(s.full.width, s.full.height, &params.geometry))
    }

    /// Tạo ảnh xem trước (cạnh dài <= PREVIEW_MAX_EDGE) của toàn bộ ảnh đầu ra.
    pub fn render_preview(&mut self, params: &EditParams) -> Result<PreviewFrame> {
        self.render_preview_with(params, None)
    }

    /// Như `render_preview`; `overlay` = chỉ số mặt nạ cần tô lớp phủ đỏ (xem vùng chọn).
    pub fn render_preview_with(&mut self, params: &EditParams, overlay: Option<usize>) -> Result<PreviewFrame> {
        let p = params.sanitized();
        self.ensure_decoded(&p)?;
        let key = base_key(&p);
        let s = self.session.as_mut().ok_or(EngineError::NoImage)?;
        let base = match &s.preview_cache {
            Some((k, img)) if *k == key => Arc::clone(img),
            _ => {
                let (fw, fh) = (s.full.width, s.full.height);
                let (ow, oh) = geometry::output_dims(fw, fh, &p.geometry);
                let sp = (PREVIEW_MAX_EDGE as f64 / ow.max(oh) as f64).min(1.0);
                let pw = ((ow as f64 * sp).round() as u32).max(1);
                let ph = ((oh as f64 * sp).round() as u32).max(1);
                let region = Region { x: 0.0, y: 0.0, out_w: pw, out_h: ph, scale: pw as f64 / ow as f64 };
                // Vùng cắt nhỏ: ảnh xem trước thu nhỏ không đủ chi tiết, lấy từ ảnh gốc.
                let img = if sp * s.preview_factor > 1.5 {
                    let noise = s.noise_full();
                    let lvl = Level { img: &s.full, factor: 1.0, noise };
                    render::render_linear(&lvl, fw, fh, &s.meta, &p, region)?
                } else {
                    let lvl = Level { img: &s.preview, factor: s.preview_factor, noise: s.noise_preview };
                    render::render_linear(&lvl, fw, fh, &s.meta, &p, region)?
                };
                let img = Arc::new(img);
                s.preview_cache = Some((key.clone(), Arc::clone(&img)));
                img
            }
        };
        let consts = DevelopConstants::from_sanitized(&p);
        let (fw, fh) = (s.full.width, s.full.height);
        let rasters = s.mask_rasters(&p);
        let locals = Locals::new(&p.masks, fw, fh, &rasters, overlay);
        let gm = geometry::GeomMap::new(fw, fh, &p.geometry);
        let map = PixelMap::for_region(&gm, 0.0, 0.0, base.width as f64 / gm.out_w.max(1) as f64);
        let loc = (!locals.is_empty()).then_some((&locals, &map));

        if let Some(gpu) = self.gpu.as_mut() {
            if self.gpu_key.as_deref() != Some(key.as_str()) {
                gpu.load(&base.data, base.width, base.height).map_err(EngineError::Gpu)?;
                self.gpu_key = Some(key);
            }
            let mut buf = PreviewFrame::header_buf(base.data.len() / 3);
            match gpu.render_local_into(&consts, loc, &mut buf) {
                Ok(()) => return Ok(PreviewFrame { width: base.width, height: base.height, buf }),
                Err(e) => log::warn!("GPU lỗi, chuyển sang CPU: {e}"),
            }
        }
        Ok(develop_cpu(&base, &consts, loc))
    }

    /// Kết xuất một vùng của ảnh đầu ra từ ảnh gốc (xem 100% / phóng to).
    ///
    /// (x, y): góc trên-trái theo điểm ảnh gốc của ảnh đầu ra; (w, h): kích thước kết quả;
    /// scale: số điểm kết quả trên một điểm ảnh gốc (1 = 100%).
    pub fn render_region(
        &mut self,
        params: &EditParams,
        x: f64,
        y: f64,
        w: u32,
        h: u32,
        scale: f64,
    ) -> Result<PreviewFrame> {
        self.render_region_with(params, x, y, w, h, scale, None)
    }

    /// Như `render_region`, có lớp phủ mặt nạ `overlay`.
    #[allow(clippy::too_many_arguments)]
    pub fn render_region_with(
        &mut self,
        params: &EditParams,
        x: f64,
        y: f64,
        w: u32,
        h: u32,
        scale: f64,
        overlay: Option<usize>,
    ) -> Result<PreviewFrame> {
        if w == 0 || h == 0 || w as u64 * h as u64 > REGION_MAX_PIXELS || !(scale > 0.0 && scale <= 16.0) {
            return Err(EngineError::Invalid(format!("vùng {w}×{h} @ {scale}")));
        }
        let p = params.sanitized();
        self.ensure_decoded(&p)?;
        let s = self.session.as_mut().ok_or(EngineError::NoImage)?;
        let key = format!("{}|{x:.3},{y:.3},{w},{h},{scale:.6}", base_key(&p));
        let base = match &s.detail_cache {
            Some((k, img)) if *k == key => Arc::clone(img),
            _ => {
                let noise = s.noise_full();
                let lvl = Level { img: &s.full, factor: 1.0, noise };
                let region = Region { x, y, out_w: w, out_h: h, scale };
                let img = Arc::new(render::render_linear(&lvl, s.full.width, s.full.height, &s.meta, &p, region)?);
                s.detail_cache = Some((key, Arc::clone(&img)));
                img
            }
        };
        let (fw, fh) = (s.full.width, s.full.height);
        let rasters = s.mask_rasters(&p);
        let locals = Locals::new(&p.masks, fw, fh, &rasters, overlay);
        let map = PixelMap::for_region(&geometry::GeomMap::new(fw, fh, &p.geometry), x, y, scale);
        Ok(develop_cpu(&base, &DevelopConstants::from_sanitized(&p), Some((&locals, &map))))
    }

    /// Lưu tham số vào sidecar cạnh file RAW (giữ lịch sử đã có).
    pub fn save_params(&self, params: &EditParams) -> Result<()> {
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        params::save_sidecar(&s.path, &params.sanitized())?;
        Ok(())
    }

    /// Lưu tham số kèm lịch sử chỉnh sửa.
    pub fn save_params_with_history(
        &self,
        params: &EditParams,
        history: PackedHistory,
        history_index: usize,
    ) -> Result<()> {
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        params::save_sidecar_with_history(&s.path, &params.sanitized(), history.normalized(), history_index)?;
        Ok(())
    }

    /// Xuất JPEG độ phân giải đầy đủ (sRGB, nhúng ICC). Chạy trên CPU với cùng toán học như xem trước.
    pub fn export_jpeg(&mut self, params: &EditParams, out: &Path, quality: u8) -> Result<()> {
        let src = self.export_source(params)?;
        export_jpeg(&src, params, out, quality)
    }

    /// Ảnh gốc + metadata để xuất file mà không giữ khoá Engine (giải mã lại trước nếu
    /// thuật toán demosaic trong `params` khác ảnh đang mở).
    pub fn export_source(&mut self, params: &EditParams) -> Result<ExportSource> {
        self.ensure_decoded(&params.sanitized())?;
        let s = self.session.as_mut().ok_or(EngineError::NoImage)?;
        let noise = if params.nr_luma > 0.0 || params.nr_chroma > 0.0 { s.noise_full() } else { [0.0; 3] };
        let mask_rasters = s.mask_rasters(&params.sanitized());
        Ok(ExportSource { full: Arc::clone(&s.full), meta: s.meta.clone(), noise, mask_rasters })
    }

    pub fn current_path(&self) -> Option<&Path> {
        self.session.as_ref().map(|s| s.path.as_path())
    }
}

/// Dữ liệu cần để xuất file.
pub struct ExportSource {
    pub full: Arc<LinearImage>,
    pub meta: Metadata,
    pub noise: NoiseSigma,
    /// Raster mặt nạ theo thứ tự `params.masks` (xem `Session::mask_rasters`).
    pub mask_rasters: Vec<Option<Arc<MaskRaster>>>,
}

/// Xử lý ảnh đầy đủ theo dải rồi ghi JPEG.
pub fn export_jpeg(src: &ExportSource, params: &EditParams, out: &Path, quality: u8) -> Result<()> {
    let p = params.sanitized();
    let full = &src.full;
    let (ow, oh) = geometry::output_dims(full.width, full.height, &p.geometry);
    if ow > u16::MAX as u32 || oh > u16::MAX as u32 {
        return Err(EngineError::Invalid(format!("JPEG tối đa 65535 điểm mỗi cạnh, ảnh là {ow}×{oh}")));
    }
    let consts = DevelopConstants::from_sanitized(&p);
    let gm = geometry::GeomMap::new(full.width, full.height, &p.geometry);
    let locals = Locals::new(&p.masks, full.width, full.height, &src.mask_rasters, None);
    let lvl = Level { img: full, factor: 1.0, noise: src.noise };
    let mut srgb = vec![0u8; ow as usize * oh as usize * 3];
    for (k, chunk) in srgb.chunks_mut(ow as usize * 3 * EXPORT_STRIP_ROWS as usize).enumerate() {
        let rows = (chunk.len() / (ow as usize * 3)) as u32;
        let region = Region { x: 0.0, y: (k as u32 * EXPORT_STRIP_ROWS) as f64, out_w: ow, out_h: rows, scale: 1.0 };
        let mut lin = render::render_linear(&lvl, full.width, full.height, &src.meta, &p, region)?;
        if locals.is_empty() {
            lin.data.par_chunks_mut(3).for_each(|px| {
                let d = consts.apply([px[0], px[1], px[2]]);
                px.copy_from_slice(&d);
            });
        } else {
            let map = PixelMap::for_region(&gm, 0.0, region.y, 1.0);
            lin.data.par_chunks_mut(ow as usize * 3).enumerate().for_each(|(j, row)| {
                for (i, px) in row.chunks_mut(3).enumerate() {
                    let (sx, sy) = map.at(i, j);
                    let (d, _) = consts.apply_local([px[0], px[1], px[2]], &locals, sx, sy);
                    px.copy_from_slice(&d);
                }
            });
        }
        // LittleCMS chạy đơn luồng trong mỗi lời gọi: chia dải thành khối cho nhiều luồng
        // (trước đây khâu này chiếm ~70% thời gian xuất).
        lin.data
            .par_chunks(CMS_CHUNK_PIXELS * 3)
            .zip(chunk.par_chunks_mut(CMS_CHUNK_PIXELS * 3))
            .try_for_each(|(s, d)| rawka_sys::rec2020_to_srgb8_into(s, d))?;
    }

    // jpeg-encoder (SIMD) nhanh hơn bộ mã hoá của crate `image` ~40% với cùng chất lượng
    // (PSNR ngang nhau), file lớn hơn ~2,5%. Không giảm mẫu màu (4:4:4) như trước.
    let file = std::fs::File::create(out)?;
    let mut writer = std::io::BufWriter::new(file);
    let mut enc = jpeg_encoder::Encoder::new(&mut writer, quality.clamp(1, 100));
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
    enc.add_icc_profile(&rawka_sys::srgb_icc())?;
    enc.encode(&srgb, ow as u16, oh as u16, jpeg_encoder::ColorType::Rgb)?;
    std::io::Write::flush(&mut writer)?;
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

    #[test]
    fn cpu_and_gpu_agree_with_masks() {
        use masks::*;
        let Some(mut gpu) = gpu::GpuDevelop::new() else {
            eprintln!("bỏ qua: không có GPU");
            return;
        };
        let (w, h) = (64u32, 48u32);
        let data: Vec<f32> = (0..w * h * 3)
            .map(|i| {
                let px = i / 3;
                let ch = i % 3;
                let v = ((px * (ch + 3) * 7919) % 97) as f32 / 97.0;
                v * v * 1.2
            })
            .collect();
        let mut p = EditParams { exposure: 0.3, contrast: 20.0, ..Default::default() };
        p.hsl.saturation[5] = 30.0;
        let adj = LocalAdjust {
            exposure: 0.8,
            temperature: -30.0,
            tint: 10.0,
            contrast: 40.0,
            highlights: -50.0,
            shadows: 60.0,
            saturation: -40.0,
        };
        let stroke = Stroke { radius: 0.1, points: vec![[0.2, 0.2], [0.6, 0.7]], ..Default::default() };
        p.masks = vec![
            Mask { kind: MaskKind::Linear, adjust: adj, ..Default::default() },
            Mask {
                kind: MaskKind::Radial,
                invert: true,
                range: LumaRange { lo: 30.0, hi: 80.0, smooth: 10.0 },
                adjust: LocalAdjust { exposure: -1.0, saturation: 50.0, ..Default::default() },
                ..Default::default()
            },
            Mask {
                kind: MaskKind::Brush,
                strokes: vec![stroke.clone()],
                adjust: LocalAdjust { contrast: -60.0, temperature: 40.0, ..Default::default() },
                ..Default::default()
            },
        ];
        let p = p.sanitized();
        let mut r = MaskRaster::new(w, h);
        r.paint(&stroke);
        let rasters = vec![None, None, Some(Arc::new(r))];
        // Ảnh xem trước bằng nửa ảnh nguồn, có xoay 90°.
        let geom = params::Geometry { rotate90: 1, ..Default::default() };
        let gm = geometry::GeomMap::new(w * 2, h * 2, &geom);
        let map = PixelMap::for_region(&gm, 0.0, 0.0, 0.5);
        gpu.load(&data, h, w).unwrap();
        for overlay in [None, Some(1)] {
            let loc = Locals::new(&p.masks, w * 2, h * 2, &rasters, overlay);
            let c = DevelopConstants::from_params(&p);
            let g = gpu.render_local(&c, Some((&loc, &map))).unwrap();
            let cpu = pipeline::render_rgba8_cpu_local(&data, h as usize, &c, Some((&loc, &map)));
            let max_diff = g.iter().zip(&cpu).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
            assert!(max_diff <= 1, "chênh lệch CPU/GPU = {max_diff} (overlay {overlay:?})");
            // Mặt nạ thật sự làm thay đổi ảnh.
            let plain = pipeline::render_rgba8_cpu(&data, &c);
            assert!(plain.iter().zip(&cpu).any(|(a, b)| a != b));
        }

        // Chỉ raster của một mặt nạ đổi (như khi đang vẽ): GPU chỉ tải lại raster đó, vẫn phải
        // khớp CPU. Thêm mặt nạ cọ thứ hai để có hơn một raster trên GPU.
        let mut p2 = p.clone();
        let stroke2 = Stroke { radius: 0.15, points: vec![[0.7, 0.3]], ..Default::default() };
        p2.masks.push(Mask {
            kind: MaskKind::Brush,
            strokes: vec![stroke2.clone()],
            adjust: LocalAdjust { exposure: 1.0, ..Default::default() },
            ..Default::default()
        });
        let mut r2 = MaskRaster::new(w, h);
        r2.paint(&stroke2);
        let r2 = Arc::new(r2);
        let c = DevelopConstants::from_params(&p2);
        let mut first = rasters.clone();
        first.push(Some(Arc::clone(&r2)));
        let mut painted = MaskRaster::new(w, h);
        painted.paint(&stroke);
        painted.paint(&Stroke { radius: 0.1, points: vec![[0.1, 0.9]], ..Default::default() });
        let mut second = vec![None, None, Some(Arc::new(painted))];
        second.push(Some(r2));
        for rs in [first, second] {
            let loc = Locals::new(&p2.masks, w * 2, h * 2, &rs, None);
            let g = gpu.render_local(&c, Some((&loc, &map))).unwrap();
            let cpu = pipeline::render_rgba8_cpu_local(&data, h as usize, &c, Some((&loc, &map)));
            let max_diff = g.iter().zip(&cpu).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
            assert!(max_diff <= 1, "chênh lệch CPU/GPU sau khi đổi một raster = {max_diff}");
        }
    }

    #[test]
    fn preview_frame_ipc_bytes() {
        let lin = LinearImage { width: 3, height: 2, data: vec![0.2; 18] };
        let f = develop_cpu(&lin, &DevelopConstants::from_params(&EditParams::default()), None);
        let rgba = f.rgba().to_vec();
        assert_eq!(rgba.len(), 3 * 2 * 4);
        let b = f.into_ipc_bytes();
        assert_eq!(&b[0..4], &3u32.to_le_bytes());
        assert_eq!(&b[4..8], &2u32.to_le_bytes());
        assert_eq!(&b[8..], &rgba[..]);
    }
}
