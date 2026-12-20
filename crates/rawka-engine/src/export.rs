//! Xuất file: JPEG 8-bit hoặc TIFF 16-bit, không gian màu sRGB / Display P3 / Adobe RGB /
//! ProPhoto (có nhúng ICC), tuỳ chọn thu nhỏ theo cạnh dài; xuất hàng loạt từ sidecar.
//!
//! Ảnh được kết xuất theo dải `EXPORT_STRIP_ROWS` hàng với cùng toán học như xem trước (CPU).
//! Thu nhỏ: lọc hộp ảnh tuyến tính nguồn xuống hệ số nguyên lớn nhất còn >= kích thước đích,
//! rồi kết xuất ở tỉ lệ đích (giống cách tạo ảnh xem trước), nên vẫn trộn ánh sáng tuyến tính.
//! Làm nét đầu ra (tuỳ chọn) chạy trên ảnh hiển thị ở kích thước đích; mỗi dải được kết xuất
//! dư thêm vài hàng hai bên để không lộ đường nối giữa các dải.
//! File xuất mang EXIF (máy, ống kính, thông số, ngày chụp) và XMP (sao, nhãn) nếu bật.

use crate::exif;
use crate::geometry;
use crate::masks::{Locals, PixelMap};
use crate::params::EditParams;
use crate::pipeline::DevelopConstants;
use crate::render::{self, Level, Region};
use crate::sharpen::{self, Sharpen};
use crate::tiff::{TiffWriter, ROWS_PER_STRIP};
use crate::watermark::{expand_name, NameVars, Watermark};
use crate::{EngineError, ExportSource, Result};
use rawka_sys::{LinearImage, OutputSpace};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

/// Số hàng kết xuất mỗi lần (giới hạn bộ nhớ tạm khi xuất ảnh lớn). Bội của ROWS_PER_STRIP.
const EXPORT_STRIP_ROWS: u32 = 512;
/// Số điểm ảnh mỗi lời gọi LittleCMS (mỗi lời gọi chạy đơn luồng).
const CMS_CHUNK_PIXELS: usize = 32 * 1024;
const _: () = assert!(EXPORT_STRIP_ROWS.is_multiple_of(ROWS_PER_STRIP));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    #[default]
    Jpeg,
    /// TIFF RGB 16-bit, nén Deflate không mất dữ liệu.
    Tiff16,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Jpeg => "jpg",
            ExportFormat::Tiff16 => "tif",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    #[default]
    Srgb,
    DisplayP3,
    AdobeRgb,
    ProPhoto,
}

impl From<ColorSpace> for OutputSpace {
    fn from(c: ColorSpace) -> Self {
        match c {
            ColorSpace::Srgb => OutputSpace::Srgb,
            ColorSpace::DisplayP3 => OutputSpace::DisplayP3,
            ColorSpace::AdobeRgb => OutputSpace::AdobeRgb,
            ColorSpace::ProPhoto => OutputSpace::ProPhoto,
        }
    }
}

/// Làm nét đầu ra (bù độ mềm do thu nhỏ / do màn hình, máy in).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputSharpen {
    #[default]
    None,
    Low,
    Standard,
    High,
}

impl OutputSharpen {
    pub fn settings(self) -> Option<Sharpen> {
        let amount = match self {
            OutputSharpen::None => return None,
            OutputSharpen::Low => 0.35,
            OutputSharpen::Standard => 0.7,
            OutputSharpen::High => 1.1,
        };
        Some(Sharpen { amount, sigma: 0.7, masking: 0.0 })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportOptions {
    pub format: ExportFormat,
    /// Chất lượng JPEG 1..100.
    pub quality: u8,
    pub color_space: ColorSpace,
    /// Cạnh dài tối đa (điểm ảnh); 0 = giữ kích thước đầy đủ. Không bao giờ phóng to.
    pub long_edge: u32,
    pub output_sharpen: OutputSharpen,
    /// Ghi EXIF (máy, ống kính, thông số, ngày chụp) và XMP (sao, nhãn) vào file.
    pub metadata: bool,
    pub watermark: Watermark,
    /// Mẫu tên file khi xuất hàng loạt (xem `watermark::expand_name`).
    pub name_template: String,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            format: ExportFormat::Jpeg,
            quality: 92,
            color_space: ColorSpace::Srgb,
            long_edge: 0,
            output_sharpen: OutputSharpen::None,
            metadata: true,
            watermark: Watermark::default(),
            name_template: "{name}".into(),
        }
    }
}

/// Kích thước file xuất cho ảnh đầu ra `ow`×`oh` (sau cắt/xoay ở độ phân giải gốc).
pub fn target_dims(ow: u32, oh: u32, opts: &ExportOptions) -> (u32, u32) {
    let long = ow.max(oh);
    if opts.long_edge == 0 || opts.long_edge >= long {
        return (ow, oh);
    }
    let s = opts.long_edge as f64 / long as f64;
    (((ow as f64 * s).round() as u32).max(1), ((oh as f64 * s).round() as u32).max(1))
}

/// Thu nhỏ bằng lọc hộp `f`×`f` (bỏ phần dư ở mép phải/dưới).
pub fn downscale_by(src: &LinearImage, f: usize) -> LinearImage {
    if f <= 1 {
        return LinearImage { width: src.width, height: src.height, data: src.data.clone() };
    }
    let (sw, sh) = (src.width as usize, src.height as usize);
    let (w, h) = ((sw / f).max(1), (sh / f).max(1));
    let mut data = vec![0f32; w * h * 3];
    data.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let mut acc = [0f32; 3];
            let mut cnt = 0usize;
            for dy in 0..f.min(sh - y * f) {
                let base = ((y * f + dy) * sw + x * f) * 3;
                for dx in 0..f.min(sw - x * f) {
                    let i = base + dx * 3;
                    acc[0] += src.data[i];
                    acc[1] += src.data[i + 1];
                    acc[2] += src.data[i + 2];
                    cnt += 1;
                }
            }
            let norm = 1.0 / cnt.max(1) as f32;
            row[x * 3..x * 3 + 3].copy_from_slice(&acc.map(|v| v * norm));
        }
    });
    LinearImage { width: w as u32, height: h as u32, data }
}

/// Nơi ghi kết quả từng dải.
enum Sink {
    Jpeg { buf: Vec<u8>, pos: usize },
    Tiff(TiffWriter, Vec<u16>),
}

/// Xử lý ảnh theo dải rồi ghi file theo `opts`.
pub fn export(src: &ExportSource, params: &EditParams, out: &Path, opts: &ExportOptions) -> Result<()> {
    export_strips(src, params, out, opts, EXPORT_STRIP_ROWS)
}

/// Như `export`, kết xuất mỗi lần `strip_rows` hàng (bội của `ROWS_PER_STRIP`).
fn export_strips(
    src: &ExportSource,
    params: &EditParams,
    out: &Path,
    opts: &ExportOptions,
    strip_rows: u32,
) -> Result<()> {
    debug_assert!(strip_rows.is_multiple_of(ROWS_PER_STRIP));
    let p = params.sanitized();
    let full = &src.full;
    let (ow, oh) = geometry::output_dims(full.width, full.height, &p.geometry);
    let (tw, th) = target_dims(ow, oh, opts);
    if opts.format == ExportFormat::Jpeg && (tw > u16::MAX as u32 || th > u16::MAX as u32) {
        return Err(EngineError::Invalid(format!("JPEG tối đa 65535 điểm mỗi cạnh, ảnh là {tw}×{th}")));
    }
    let scale = tw as f64 / ow as f64;
    let space: OutputSpace = opts.color_space.into();

    // Mức ảnh nguồn: ảnh gốc, hoặc bản thu nhỏ theo hệ số nguyên khi xuất nhỏ hơn nhiều.
    let f = ((1.0 / scale).floor() as usize).max(1);
    let small;
    let lvl = if f >= 2 {
        small = downscale_by(full, f);
        let noise = if src.noise == [0.0; 3] {
            [0.0; 3]
        } else {
            crate::denoise::estimate_noise(&small.data, small.width as usize, small.height as usize)
        };
        Level { img: &small, factor: full.width as f64 / small.width as f64, noise, airlight: src.airlight }
    } else {
        Level { img: full, factor: 1.0, noise: src.noise, airlight: src.airlight }
    };

    let mut consts = DevelopConstants::from_sanitized(&p);
    let gm = geometry::GeomMap::new(full.width, full.height, &p.geometry);
    let locals = Locals::new(&p.masks, full.width, full.height, &src.mask_rasters, None);

    let mut sink = match opts.format {
        ExportFormat::Jpeg => Sink::Jpeg { buf: vec![0u8; tw as usize * th as usize * 3], pos: 0 },
        ExportFormat::Tiff16 => Sink::Tiff(TiffWriter::create(out, tw, th)?, Vec::new()),
    };
    let row_vals = tw as usize * 3;
    let wm = opts.watermark.render(tw, th)?;
    let out_sharp = opts.output_sharpen.settings();
    // Số hàng dư mỗi bên của dải cho làm nét đầu ra.
    let overlap = out_sharp.map_or(0, |s| s.margin() as u32);
    let mut y0 = 0u32;
    while y0 < th {
        let rows = strip_rows.min(th - y0);
        let (r0, r1) = (y0.saturating_sub(overlap), (y0 + rows + overlap).min(th));
        let ry = r0 as f64 / scale;
        let region = Region { x: 0.0, y: ry, out_w: tw, out_h: r1 - r0, scale };
        let mut lin = render::render_linear(&lvl, full.width, full.height, &src.meta, &p, region)?;
        consts.place_effects(ow, oh, 0.0, ry, 1.0 / scale);
        let consts = &consts;
        if locals.is_empty() {
            lin.data.par_chunks_mut(row_vals).enumerate().for_each(|(j, row)| {
                for (i, px) in row.chunks_mut(3).enumerate() {
                    let d = consts.effects_at(consts.apply([px[0], px[1], px[2]]), i, j);
                    px.copy_from_slice(&d);
                }
            });
        } else {
            let map = PixelMap::for_region(&gm, 0.0, ry, scale);
            lin.data.par_chunks_mut(row_vals).enumerate().for_each(|(j, row)| {
                for (i, px) in row.chunks_mut(3).enumerate() {
                    let (sx, sy) = map.at(i, j);
                    let (d, _) = consts.apply_local([px[0], px[1], px[2]], &locals, sx, sy);
                    px.copy_from_slice(&consts.effects_at(d, i, j));
                }
            });
        }
        if let Some(s) = &out_sharp {
            sharpen::apply(&mut lin.data, tw as usize, (r1 - r0) as usize, s);
            lin.data.par_iter_mut().for_each(|v| *v = v.clamp(0.0, 1.0));
        }
        if let Some(l) = &wm {
            l.composite(&mut lin.data, tw as usize, r0 as i64);
        }
        let n = rows as usize * row_vals;
        let skip = (y0 - r0) as usize * row_vals;
        let strip = &lin.data[skip..skip + n];
        // LittleCMS chạy đơn luồng trong mỗi lời gọi: chia dải thành khối cho nhiều luồng.
        match &mut sink {
            Sink::Jpeg { buf, pos } => {
                strip
                    .par_chunks(CMS_CHUNK_PIXELS * 3)
                    .zip(buf[*pos..*pos + n].par_chunks_mut(CMS_CHUNK_PIXELS * 3))
                    .try_for_each(|(s, d)| rawka_sys::rec2020_to_output8_into(s, d, space))?;
                *pos += n;
            }
            Sink::Tiff(w, tmp) => {
                tmp.resize(n, 0);
                strip
                    .par_chunks(CMS_CHUNK_PIXELS * 3)
                    .zip(tmp.par_chunks_mut(CMS_CHUNK_PIXELS * 3))
                    .try_for_each(|(s, d)| rawka_sys::rec2020_to_output16_into(s, d, space))?;
                w.write_rows(tmp)?;
            }
        }
        y0 += rows;
    }

    let icc = rawka_sys::output_icc(space);
    let srgb = opts.color_space == ColorSpace::Srgb;
    let meta = opts.metadata.then_some(&src.photo);
    match sink {
        Sink::Jpeg { buf, .. } => {
            // jpeg-encoder (SIMD) nhanh hơn bộ mã hoá của crate `image` ~40% với cùng chất lượng.
            // Không giảm mẫu màu (4:4:4).
            let file = std::fs::File::create(out)?;
            let mut writer = std::io::BufWriter::new(file);
            let mut enc = jpeg_encoder::Encoder::new(&mut writer, opts.quality.clamp(1, 100));
            enc.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
            if let Some(m) = meta {
                enc.add_app_segment(1, exif::jpeg_exif_segment(m, srgb))?;
                enc.add_app_segment(1, exif::jpeg_xmp_segment(m))?;
            }
            enc.add_icc_profile(&icc)?;
            enc.encode(&buf, tw as u16, th as u16, jpeg_encoder::ColorType::Rgb)?;
            std::io::Write::flush(&mut writer)?;
        }
        Sink::Tiff(w, _) => w.finish(&icc, meta.map(|m| (m, srgb)))?,
    }
    Ok(())
}

/// Đường dẫn chưa tồn tại trong `dir` (và chưa nằm trong `taken`) cho ảnh `raw`: `<tên>.<đuôi>`,
/// trùng thì `<tên>-2.<đuôi>`... Bản sao ảo `ANH#2.CR3` -> `ANH_vc2.<đuôi>` (dấu `#` trong tên
/// file gây lỗi khi đưa lên web).
fn free_output_path(dir: &Path, stem: &str, format: ExportFormat, taken: &HashSet<PathBuf>) -> PathBuf {
    let ext = format.extension();
    let mut out = dir.join(format!("{stem}.{ext}"));
    let mut k = 2;
    while out.exists() || taken.contains(&out) {
        out = dir.join(format!("{stem}-{k}.{ext}"));
        k += 1;
    }
    out
}

/// Đường dẫn chưa tồn tại trong `dir` cho ảnh `raw`.
pub fn unique_output_path(dir: &Path, raw: &Path, format: ExportFormat) -> PathBuf {
    free_output_path(dir, &NameVars::for_raw(raw, 1).name, format, &HashSet::new())
}

/// Xuất một file RAW theo tham số trong sidecar của nó (không có sidecar thì mặc định) ra `out`,
/// dùng một engine riêng không GPU: không đụng tới ảnh đang mở.
pub fn export_file_to(raw: &Path, out: &Path, opts: &ExportOptions) -> Result<()> {
    let params = crate::params::load_sidecar_full(raw).map(|s| s.params).unwrap_or_default();
    let mut engine = crate::Engine::new(false);
    engine.open(raw)?;
    let src = engine.export_source(&params)?;
    engine.close();
    export(&src, &params, out, opts)
}

/// Như `export_file_to`, vào thư mục `out_dir` với tên chưa dùng. Trả về đường dẫn đã ghi.
pub fn export_file(raw: &Path, out_dir: &Path, opts: &ExportOptions) -> Result<PathBuf> {
    let out = unique_output_path(out_dir, raw, opts.format);
    export_file_to(raw, &out, opts)?;
    Ok(out)
}

/// Số ảnh xuất cùng lúc khi xuất hàng loạt. Mỗi ảnh đã chạy đa luồng, nhưng giải mã RAW phần lớn
/// đơn luồng: xuất hai ảnh song song để giải mã ảnh này chồng lên xử lý ảnh kia. Không hơn, vì
/// mỗi ảnh giữ ảnh làm việc float (~12 byte/điểm, ~550 MB với ảnh 45 MP).
pub fn batch_workers() -> usize {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    if cores >= 4 {
        2
    } else {
        1
    }
}

/// Kết quả xuất hàng loạt.
#[derive(Debug, Default)]
pub struct BatchOutcome {
    /// File đã ghi, theo thứ tự ảnh vào.
    pub exported: Vec<PathBuf>,
    /// (file RAW, lỗi)
    pub failed: Vec<(PathBuf, String)>,
    pub cancelled: bool,
}

/// Xuất nhiều file RAW vào `out_dir`, `workers` ảnh cùng lúc. `cancel` được kiểm tra trước mỗi ảnh;
/// `progress(số ảnh đã xong, file RAW vừa xong)` được gọi sau mỗi ảnh (từ luồng xuất).
pub fn export_batch(
    paths: &[PathBuf],
    out_dir: &Path,
    opts: &ExportOptions,
    workers: usize,
    cancel: &AtomicBool,
    progress: impl Fn(usize, &Path) + Sync,
) -> BatchOutcome {
    // Chọn tên trước, tuần tự: hai luồng không thể cùng chọn một tên.
    let mut taken = HashSet::new();
    let template = if opts.name_template.trim().is_empty() { "{name}" } else { opts.name_template.as_str() };
    let outs: Vec<PathBuf> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let stem = expand_name(template, &NameVars::for_raw(p, i + 1));
            let o = free_output_path(out_dir, &stem, opts.format, &taken);
            taken.insert(o.clone());
            o
        })
        .collect();
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Result<()>>>> = Mutex::new((0..paths.len()).map(|_| None).collect());
    std::thread::scope(|sc| {
        for _ in 0..workers.clamp(1, paths.len().max(1)) {
            sc.spawn(|| loop {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= paths.len() {
                    return;
                }
                let r = export_file_to(&paths[i], &outs[i], opts);
                if r.is_err() {
                    // Không để lại file dở dang.
                    let _ = std::fs::remove_file(&outs[i]);
                }
                results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(r);
                progress(done.fetch_add(1, Ordering::SeqCst) + 1, &paths[i]);
            });
        }
    });
    let mut res = BatchOutcome::default();
    for (i, r) in results.into_inner().unwrap_or_else(|e| e.into_inner()).into_iter().enumerate() {
        match r {
            Some(Ok(())) => res.exported.push(outs[i].clone()),
            Some(Err(e)) => res.failed.push((paths[i].clone(), e.to_string())),
            None => res.cancelled = true,
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_dims_never_upscale() {
        let o = |e| ExportOptions { long_edge: e, ..Default::default() };
        assert_eq!(target_dims(6000, 4000, &o(0)), (6000, 4000));
        assert_eq!(target_dims(6000, 4000, &o(8000)), (6000, 4000));
        assert_eq!(target_dims(6000, 4000, &o(2048)), (2048, 1365));
        assert_eq!(target_dims(4000, 6000, &o(2048)), (1365, 2048));
    }

    #[test]
    fn downscale_by_keeps_edges() {
        let src = LinearImage { width: 5, height: 3, data: (0..45).map(|v| v as f32).collect() };
        let d = downscale_by(&src, 2);
        assert_eq!((d.width, d.height), (2, 1));
        // (0,0): trung bình điểm (0,0),(1,0),(0,1),(1,1) -> kênh R: (0+3+15+18)/4
        assert_eq!(d.data[0], 9.0);
    }

    fn synthetic_source(w: u32, h: u32) -> ExportSource {
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let v = 0.04 + 0.25 * (((x / 3 + y / 5) % 2) as f32) + 0.002 * ((x * 13 + y * 7) % 11) as f32;
                data.extend_from_slice(&[v * 1.1, v, v * 0.8]);
            }
        }
        ExportSource {
            full: std::sync::Arc::new(LinearImage { width: w, height: h, data }),
            meta: rawka_sys::Metadata::default(),
            noise: [0.0; 3],
            airlight: None,
            mask_rasters: Vec::new(),
            photo: exif::PhotoMeta {
                make: "Fujifilm".into(),
                model: "X-T5".into(),
                iso: 200.0,
                shutter_s: 0.01,
                library: crate::params::LibraryMeta { rating: 3, ..Default::default() },
                ..Default::default()
            },
        }
    }

    #[test]
    fn output_sharpening_has_no_strip_seams() {
        let src = synthetic_source(48, 300);
        let dir = std::env::temp_dir().join(format!("rawka-exp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = EditParams { sharpen: 60.0, nr_chroma: 0.0, ..Default::default() };
        let opts =
            ExportOptions { format: ExportFormat::Tiff16, output_sharpen: OutputSharpen::High, ..Default::default() };
        let (a, b, c) = (dir.join("a.tif"), dir.join("b.tif"), dir.join("c.tif"));
        export_strips(&src, &p, &a, &opts, ROWS_PER_STRIP).unwrap();
        export_strips(&src, &p, &b, &opts, 512).unwrap();
        export_strips(&src, &p, &c, &ExportOptions { output_sharpen: OutputSharpen::None, ..opts }, 512).unwrap();
        let (fa, fb, fc) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap(), std::fs::read(&c).unwrap());
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(fa, fb, "xuất theo dải nhỏ phải giống hệt dải lớn");
        assert_ne!(fb, fc, "làm nét đầu ra phải đổi ảnh");
    }

    #[test]
    fn jpeg_carries_exif_and_xmp_unless_disabled() {
        let src = synthetic_source(40, 30);
        let dir = std::env::temp_dir().join(format!("rawka-expj-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.jpg"), dir.join("b.jpg"));
        export(&src, &EditParams::default(), &a, &ExportOptions::default()).unwrap();
        export(&src, &EditParams::default(), &b, &ExportOptions { metadata: false, ..Default::default() }).unwrap();
        let (fa, fb) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        std::fs::remove_dir_all(&dir).ok();
        let has = |f: &[u8], n: &[u8]| f.windows(n.len()).any(|w| w == n);
        assert!(has(&fa, b"Exif\0\0II*\0") && has(&fa, b"X-T5") && has(&fa, b"xmp:Rating=\"3\""));
        assert!(!has(&fb, b"Exif\0\0") && !has(&fb, b"xmp:Rating"));
        // Vẫn là JPEG hợp lệ, giải mã được.
        let img = image::load_from_memory(&fa).unwrap();
        assert_eq!((img.width(), img.height()), (40, 30));
    }

    #[test]
    fn batch_reports_failures_and_unique_names() {
        let dir = std::env::temp_dir().join(format!("rawka-batch-{}", std::process::id()));
        let (src, out) = (dir.join("src"), dir.join("out"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        // Không phải RAW thật: giải mã lỗi, nhưng tên đầu ra vẫn phải khác nhau và không để lại file.
        let paths: Vec<PathBuf> = ["A.CR2", "A.NEF", "B.ARW"].iter().map(|n| src.join(n)).collect();
        for p in &paths {
            std::fs::write(p, b"not a raw").unwrap();
        }
        std::fs::write(out.join("A.jpg"), b"x").unwrap();
        let calls = AtomicUsize::new(0);
        let r = export_batch(&paths, &out, &ExportOptions::default(), 2, &AtomicBool::new(false), |_, _| {
            calls.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!((r.exported.len(), r.failed.len(), r.cancelled), (0, 3, false));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1, "chỉ còn file có sẵn");
        let mut taken = HashSet::new();
        let a = free_output_path(&out, "A", ExportFormat::Jpeg, &taken);
        taken.insert(a.clone());
        let b = free_output_path(&out, "A", ExportFormat::Jpeg, &taken);
        assert_eq!((a.file_name().unwrap(), b.file_name().unwrap()), ("A-2.jpg".as_ref(), "A-3.jpg".as_ref()));
        // Huỷ trước khi bắt đầu: không ảnh nào được xử lý.
        let r = export_batch(&paths, &out, &ExportOptions::default(), 2, &AtomicBool::new(true), |_, _| {});
        assert!(r.cancelled && r.exported.is_empty() && r.failed.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn options_json() {
        let o: ExportOptions = serde_json::from_str(r#"{"format":"tiff16","color_space":"display_p3"}"#).unwrap();
        assert_eq!(o.format, ExportFormat::Tiff16);
        assert_eq!(o.color_space, ColorSpace::DisplayP3);
        assert_eq!(o.quality, 92);
        assert_eq!(o.long_edge, 0);
        assert_eq!(o.output_sharpen, OutputSharpen::None);
        assert!(o.metadata);
        let o: ExportOptions = serde_json::from_str(r#"{"output_sharpen":"standard","metadata":false}"#).unwrap();
        assert_eq!((o.output_sharpen, o.metadata), (OutputSharpen::Standard, false));
    }
}
