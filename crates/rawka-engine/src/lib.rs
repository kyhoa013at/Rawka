//! rawka-engine: lớp giữa bằng Rust của Rawka.
//!
//! - `params`: tham số chỉnh sửa không phá huỷ + sidecar JSON
//! - `pipeline`: toán học màu/tone (tham chiếu CPU, khớp với shader GPU)
//! - `gpu`: xem trước thời gian thực bằng wgpu
//! - `library`: thư viện ảnh (quét thư mục, thumbnail, sao/nhãn màu)
//! - `Engine`: phiên làm việc với một ảnh (mở, xem trước, xuất)

pub mod auto;
pub mod catalog;
pub mod colormatch;
pub mod dcp;
pub mod defringe;
pub mod denoise;
pub mod dng;
pub mod effects;
pub mod exif;
pub mod export;
pub mod filters;
pub mod geometry;
pub mod gpu;
pub mod heal;
pub mod history;
pub mod library;
pub mod localcontrast;
pub mod ai;
pub mod masks;
pub mod merge;
pub mod params;
pub mod pipeline;
pub mod presets;
pub mod render;
pub mod sharpen;
mod tiff;
pub mod upright;
pub mod vcopy;
pub mod watermark;
pub mod xmp;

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
    /// Nhiệt độ màu (K) ước lượng của nguồn sáng lúc chụp; `None` nếu không biết (giao diện khi đó
    /// hiển thị nhiệt độ dạng tương đối).
    pub as_shot_kelvin: Option<f64>,
    /// Lịch sử chỉnh sửa đọc từ sidecar (rỗng nếu chưa có), dạng nén.
    pub history: PackedHistory,
    pub history_index: usize,
    /// Snapshot đã lưu trong sidecar.
    pub snapshots: Vec<params::Snapshot>,
    /// Bản sao ảo: đường dẫn file RAW gốc; ảnh thường: `None`.
    pub original: Option<String>,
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
#[derive(Debug, Clone, PartialEq, Eq)]
struct DecodeSettings {
    demosaic: DemosaicMethod,
    highlights: bool,
    /// Tên hồ sơ DCP (rỗng = ma trận LibRaw).
    profile: String,
}

impl DecodeSettings {
    fn of(p: &EditParams) -> Self {
        DecodeSettings { demosaic: p.demosaic, highlights: p.highlight_reconstruction, profile: p.profile.clone() }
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
    /// Ánh sáng khí quyển cho Dehaze, ước lượng khi cần lần đầu.
    airlight: Option<[f32; 3]>,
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

    /// Ánh sáng khí quyển khi tham số có Dehaze (tính một lần cho ảnh đang mở).
    fn airlight_for(&mut self, p: &EditParams) -> Option<[f32; 3]> {
        if p.dehaze == 0.0 {
            return None;
        }
        let full = &self.full;
        Some(*self.airlight.get_or_insert_with(|| localcontrast::estimate_airlight(full)))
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
            let subject = m.kind == MaskKind::Subject;
            // Chủ thể: cần mô hình AI; chưa có thì mặt nạ trống (không chặn xem trước).
            let subject_raster = if subject {
                let key = ai::subject_key(&self.path, fw, fh);
                match ai::cached_subject(&key) {
                    Some(r) => Some(r),
                    None if ai::model_ready(&ai::SUBJECT) => match ai::subject_mask(&key, &self.preview, fw, fh) {
                        Ok(r) => Some(r),
                        Err(e) => {
                            log::warn!("nhận diện chủ thể lỗi: {e}");
                            None
                        }
                    },
                    None => None,
                }
            } else {
                None
            };
            if subject && subject_raster.is_none() {
                out.push(None);
                continue;
            }
            let detected = sky || subject;
            let base_key = (
                fw,
                fh,
                sky,
                subject_raster.as_ref().map(|r| r.id),
                detected && m.invert,
                if sky { Some(up) } else { None },
            );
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
                    let mut r = if detected {
                        let mut r = match &subject_raster {
                            Some(sr) => (**sr).clone(),
                            None => (*self.sky(up)).clone(),
                        };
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
        &p.lens_manual,
        &p.defringe,
        &p.spots,
        p.nr_luma,
        p.nr_chroma,
        (p.sharpen, p.sharpen_radius, p.sharpen_masking),
        (p.texture, p.clarity, p.dehaze),
        p.demosaic,
        p.highlight_reconstruction,
        &p.profile,
    ))
    .unwrap_or_default()
}

fn decode(path: &Path, d: &DecodeSettings) -> Result<(LinearImage, Metadata)> {
    // Bản sao ảo: dữ liệu ảnh nằm ở file RAW gốc.
    let path = &*vcopy::raw_file(path);
    let path_str = path.to_str().ok_or_else(|| std::io::Error::other("đường dẫn không phải UTF-8"))?;
    let opts = DecodeOptions { half_size: false, demosaic: d.demosaic.to_core(), reconstruct_highlights: d.highlights };
    let (mut img, meta) = rawka_sys::decode_file(path_str, opts)?;
    if !d.profile.is_empty() {
        let t0 = std::time::Instant::now();
        let t = dcp::find(&meta.make, &meta.model, &d.profile)
            .and_then(|p| dcp::ProfileTransform::new(&p, &meta.cam_to_rec2020, &meta.wb_as_shot));
        match t {
            Some(t) => {
                t.apply(&mut img.data);
                log::info!("áp hồ sơ \"{}\" trong {} ms", d.profile, t0.elapsed().as_millis());
            }
            None => log::warn!("không tìm thấy/không dùng được hồ sơ \"{}\": dùng ma trận LibRaw", d.profile),
        }
    }
    Ok((img, meta))
}

/// Giải mã đầy đủ theo demosaic + khôi phục vùng cháy của `p`, không hồ sơ DCP (dữ liệu giữ
/// đúng ma trận LibRaw để đổi ngược về không gian máy ảnh, vd. khi ghi DNG).
pub(crate) fn decode_linear(path: &Path, p: &EditParams) -> Result<(LinearImage, Metadata)> {
    let d = DecodeSettings { profile: String::new(), ..DecodeSettings::of(p) };
    decode(path, &d)
}

/// Ảnh mẫu từ một file RAW khác: đã chỉnh thì develop nhanh (nửa kích thước, chỉ phần màu toàn
/// cục: bỏ ống kính, cắt, mặt nạ) theo sidecar của nó; chưa chỉnh thì dùng JPEG nhúng.
fn raw_reference(path: &Path) -> Result<colormatch::Reference> {
    let edited = params::load_sidecar(path).filter(|p| !p.is_unedited());
    let Some(p) = edited else { return colormatch::Reference::embedded(path) };
    let p = p.sanitized();
    let file = vcopy::raw_file(path);
    let path_str = file.to_str().ok_or_else(|| EngineError::Invalid("đường dẫn không phải UTF-8".into()))?;
    let (img, meta) = rawka_sys::decode_file(
        path_str,
        DecodeOptions { half_size: true, reconstruct_highlights: p.highlight_reconstruction, ..Default::default() },
    )?;
    let mut small = downscale(&img, colormatch::LEARN_EDGE);
    drop(img);
    if !p.profile.is_empty() {
        if let Some(t) = dcp::find(&meta.make, &meta.model, &p.profile)
            .and_then(|d| dcp::ProfileTransform::new(&d, &meta.cam_to_rec2020, &meta.wb_as_shot))
        {
            t.apply(&mut small.data);
        }
    }
    let c = DevelopConstants::from_sanitized(&EditParams { masks: Vec::new(), ..p });
    let rgb = small.data.as_chunks::<3>().0.iter().flat_map(|v| c.apply(*v)).collect();
    Ok(colormatch::Reference { width: small.width, height: small.height, rgb })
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
        let (history, history_index, snapshots) =
            sidecar.map(|s| (s.history, s.history_index, s.snapshots)).unwrap_or_default();
        let settings = DecodeSettings::of(&params.sanitized());
        let (full, meta) = decode(path, &settings)?;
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
            as_shot_kelvin: pipeline::as_shot_kelvin(meta.wb_as_shot, meta.xyz_to_cam).map(|k| k.round()),
            history,
            history_index,
            snapshots,
            original: vcopy::parse(path).map(|(m, _)| m.to_string_lossy().into_owned()),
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
            airlight: None,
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
        let (decoded, used) = match decode(&path, &m) {
            Ok(d) => (d, m.clone()),
            Err(e) => {
                log::warn!("giải mã lại bằng {m:?} lỗi: {e}; khôi phục {old:?}");
                (decode(&path, &old)?, old)
            }
        };
        let (full, meta) = decoded;
        let ok = used == m;
        self.session = Some(Self::make_session(path, full, meta, used, lens_status, lens_profile));
        if !ok {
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
                let airlight = s.airlight_for(&p);
                let img = if sp * s.preview_factor > 1.5 {
                    let noise = s.noise_full();
                    let lvl = Level { img: &s.full, factor: 1.0, noise, airlight };
                    render::render_linear(&lvl, fw, fh, &s.meta, &p, region)?
                } else {
                    let lvl = Level { img: &s.preview, factor: s.preview_factor, noise: s.noise_preview, airlight };
                    render::render_linear(&lvl, fw, fh, &s.meta, &p, region)?
                };
                let img = Arc::new(img);
                s.preview_cache = Some((key.clone(), Arc::clone(&img)));
                img
            }
        };
        let mut consts = DevelopConstants::from_sanitized(&p);
        let (fw, fh) = (s.full.width, s.full.height);
        let (ow, oh) = geometry::output_dims(fw, fh, &p.geometry);
        consts.place_effects(ow, oh, 0.0, 0.0, ow as f64 / base.width.max(1) as f64);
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
                let airlight = s.airlight_for(&p);
                let lvl = Level { img: &s.full, factor: 1.0, noise, airlight };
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
        let mut consts = DevelopConstants::from_sanitized(&p);
        let (ow, oh) = geometry::output_dims(fw, fh, &p.geometry);
        consts.place_effects(ow, oh, x, y, 1.0 / scale);
        Ok(develop_cpu(&base, &consts, Some((&locals, &map))))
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

    /// Xuất file theo `opts` (định dạng, không gian màu, kích thước).
    pub fn export(&mut self, params: &EditParams, out: &Path, opts: &export::ExportOptions) -> Result<()> {
        let src = self.export_source(params)?;
        export::export(&src, params, out, opts)
    }

    /// Ảnh gốc + metadata để xuất file mà không giữ khoá Engine (giải mã lại trước nếu
    /// thuật toán demosaic trong `params` khác ảnh đang mở).
    pub fn export_source(&mut self, params: &EditParams) -> Result<ExportSource> {
        self.ensure_decoded(&params.sanitized())?;
        let s = self.session.as_mut().ok_or(EngineError::NoImage)?;
        let noise = if params.nr_luma > 0.0 || params.nr_chroma > 0.0 { s.noise_full() } else { [0.0; 3] };
        let mask_rasters = s.mask_rasters(&params.sanitized());
        let airlight = s.airlight_for(&params.sanitized());
        let photo = photo_meta(&s.path, &s.meta);
        Ok(ExportSource { full: Arc::clone(&s.full), meta: s.meta.clone(), noise, airlight, mask_rasters, photo })
    }

    /// Hồ sơ DCP tìm được cho máy của ảnh đang mở.
    /// Học màu từ ảnh mẫu (xem `colormatch`): trả về tham số mới cho ảnh đang mở.
    ///
    /// `reference`: file JPEG/PNG; file RAW khác (ảnh đã chỉnh: develop theo sidecar của nó, chưa
    /// chỉnh: JPEG nhúng); `None` = JPEG máy ảnh nhúng trong chính ảnh đang mở ("Màu như máy ảnh").
    pub fn learn_color(&mut self, params: &EditParams, reference: Option<&Path>) -> Result<EditParams> {
        let p = params.sanitized();
        self.ensure_decoded(&p)?;
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        let t0 = std::time::Instant::now();
        let r = match reference {
            None => colormatch::Reference::embedded(&s.path)?,
            Some(path) if library::is_raw(path) => raw_reference(path)?,
            Some(path) => colormatch::Reference::from_bytes(&std::fs::read(path)?)?,
        };
        let load_ms = t0.elapsed().as_millis();
        let src = downscale(&s.preview, colormatch::LEARN_EDGE);
        let (learned, paired) = colormatch::learn_with_info(&src, &p, &r);
        log::info!(
            "học màu: đọc ảnh mẫu {load_ms} ms, ước lượng {} ms (ghép từng điểm: {paired})",
            t0.elapsed().as_millis() - load_ms
        );
        Ok(learned)
    }

    /// Tự động cân trắng và/hoặc các thanh tông (xem `auto`): trả về tham số mới cho ảnh đang mở.
    pub fn auto_adjust(&mut self, params: &EditParams, what: auto::AutoWhat) -> Result<EditParams> {
        let p = params.sanitized();
        self.ensure_decoded(&p)?;
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        let t0 = std::time::Instant::now();
        let src = downscale(&s.preview, auto::AUTO_EDGE);
        let out = auto::auto_adjust(&src, &p, what);
        log::info!("tự động ({what:?}): {} ms", t0.elapsed().as_millis());
        Ok(out)
    }

    /// Chỗ lấy mẫu tự động cho vết xoá tại (x, y) chuẩn hoá, bán kính theo cạnh dài.
    pub fn heal_source(&mut self, params: &EditParams, x: f32, y: f32, radius: f32) -> Result<(f32, f32)> {
        let p = params.sanitized();
        self.ensure_decoded(&p)?;
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        Ok(heal::find_source(&s.preview, s.full.width, s.full.height, x, y, radius))
    }

    /// Upright tự động: trả về tham số mới (góc xoay + phối cảnh) cho ảnh đang mở.
    pub fn auto_upright(&mut self, params: &EditParams, mode: upright::UprightMode) -> Result<EditParams> {
        let p = params.sanitized();
        self.ensure_decoded(&p)?;
        let s = self.session.as_ref().ok_or(EngineError::NoImage)?;
        let t0 = std::time::Instant::now();
        let segs = upright::detect_segments(&s.preview, s.preview_factor);
        let out = upright::solve(&segs, s.full.width, s.full.height, &p, mode)
            .ok_or_else(|| EngineError::Invalid("không tìm thấy đủ đường thẳng trong ảnh".into()))?;
        log::info!("upright ({mode:?}): {} đoạn, {} ms", segs.len(), t0.elapsed().as_millis());
        Ok(out)
    }

    pub fn profiles(&self) -> Vec<dcp::ProfileInfo> {
        self.session.as_ref().map(|s| dcp::profiles_for(&s.meta.make, &s.meta.model)).unwrap_or_default()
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
    /// Ánh sáng khí quyển cho Dehaze (`None` khi không dùng).
    pub airlight: Option<[f32; 3]>,
    /// Raster mặt nạ theo thứ tự `params.masks` (xem `Session::mask_rasters`).
    pub mask_rasters: Vec<Option<Arc<MaskRaster>>>,
    /// Thông tin chụp, sao/nhãn ghi vào file xuất.
    pub photo: exif::PhotoMeta,
}

/// Ngày chụp (EXIF "YYYY:MM:DD hh:mm:ss", giờ địa phương) sớm nhất trong các ảnh: cho file ghép
/// / khử nhiễu, để thư viện lọc và sắp theo ngày như ảnh gốc.
pub(crate) fn shot_datetime<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Option<String> {
    paths
        .into_iter()
        .filter_map(|p| vcopy::raw_file(p).to_str().and_then(|s| rawka_sys::read_info(s).ok()))
        .map(|i| i.timestamp)
        .filter(|t| *t > 0)
        .min()
        .and_then(rawka_sys::local_datetime)
}

/// Thông tin chụp của ảnh `path` cho file xuất: từ metadata giải mã, ngày chụp đọc nhanh từ file,
/// sao/nhãn đang hiển thị trong thư viện.
fn photo_meta(path: &Path, meta: &Metadata) -> exif::PhotoMeta {
    let datetime = vcopy::raw_file(path)
        .to_str()
        .and_then(|p| rawka_sys::read_info(p).ok())
        .and_then(|i| rawka_sys::local_datetime(i.timestamp));
    exif::PhotoMeta {
        make: meta.make.clone(),
        model: meta.model.clone(),
        lens: meta.lens.clone(),
        iso: meta.iso,
        shutter_s: meta.shutter_s,
        aperture: meta.aperture,
        focal_mm: meta.focal_mm,
        datetime,
        library: xmp::effective(path, params::load_library_meta(path)),
    }
}

/// Xuất JPEG sRGB kích thước đầy đủ (xem `export::export` cho các tuỳ chọn khác).
pub fn export_jpeg(src: &ExportSource, params: &EditParams, out: &Path, quality: u8) -> Result<()> {
    export::export(src, params, out, &export::ExportOptions { quality, ..Default::default() })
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
        full.saturation = 25.0;
        full.vibrance = 60.0;
        full.grading.shadows = params::GradeWheel { hue: 230.0, saturation: 40.0, luminance: -20.0 };
        full.grading.highlights = params::GradeWheel { hue: 70.0, saturation: 30.0, luminance: 10.0 };
        full.grading.global = params::GradeWheel { hue: 20.0, saturation: 10.0, luminance: 5.0 };
        full.grading.balance = 30.0;
        full.calibration =
            params::Calibration { shadow_tint: 20.0, red_hue: 30.0, blue_saturation: -40.0, ..Default::default() };
        // Chỉ Color Grading (không HSL, không bão hoà).
        let grading_only = EditParams {
            grading: params::ColorGrading {
                midtones: params::GradeWheel { hue: 140.0, saturation: 60.0, luminance: 0.0 },
                blending: 10.0,
                ..Default::default()
            },
            ..base.clone()
        };
        // Chỉ bão hoà/vibrance (không HSL theo dải), và sigmoid từng kênh như sidecar cũ.
        let color_only = EditParams { saturation: -40.0, vibrance: -30.0, hue_preserve: 0.0, ..base.clone() };
        let half_hp = EditParams { hue_preserve: 50.0, ..full.clone() };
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
        for p in [base, full, color_only, half_hp, grading_only] {
            let c = DevelopConstants::from_params(&p);
            let g = gpu.render(&c).unwrap();
            let cpu = pipeline::render_rgba8_cpu(&data, &c);
            let max_diff = g.iter().zip(&cpu).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
            assert!(max_diff <= 1, "chênh lệch CPU/GPU = {max_diff} ({p:?})");
        }
    }

    #[test]
    fn cpu_and_gpu_agree_with_effects() {
        let Some(mut gpu) = gpu::GpuDevelop::new() else {
            eprintln!("bỏ qua: không có GPU");
            return;
        };
        let (w, h) = (48u32, 32u32);
        let data: Vec<f32> = (0..w * h * 3).map(|i| 0.05 + ((i / 3 * 7919) % 89) as f32 / 89.0 * 0.4).collect();
        gpu.load(&data, w, h).unwrap();
        let mut p = EditParams { contrast: 10.0, ..Default::default() };
        p.vignette = params::PostVignette { amount: -70.0, roundness: 40.0, highlights: 50.0, ..Default::default() };
        p.grain = params::Grain { amount: 70.0, size: 10.0, roughness: 80.0 };
        for (vig, step) in [(-70.0, 1.0), (60.0, 2.5)] {
            p.vignette.amount = vig;
            p.vignette.roundness = -vig;
            let mut c = DevelopConstants::from_params(&p);
            c.place_effects((w as f64 * step) as u32, (h as f64 * step) as u32, 0.0, 0.0, step);
            let g = gpu.render(&c).unwrap();
            let cpu = pipeline::render_rgba8_cpu_local(&data, w as usize, &c, None);
            let max_diff = g.iter().zip(&cpu).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
            assert!(max_diff <= 1, "chênh lệch CPU/GPU = {max_diff} (vignette {vig})");
            let mut plain = c.clone();
            plain.effects = None;
            assert!(pipeline::render_rgba8_cpu_local(&data, w as usize, &plain, None) != cpu);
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
        let geom = params::Geometry {
            rotate90: 1,
            perspective: params::Perspective { vertical: -40.0, horizontal: 20.0, ..Default::default() },
            ..Default::default()
        };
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
