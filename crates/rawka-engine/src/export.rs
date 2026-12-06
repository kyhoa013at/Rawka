//! Xuất file: JPEG 8-bit hoặc TIFF 16-bit, không gian màu sRGB / Display P3 / Adobe RGB /
//! ProPhoto (có nhúng ICC), tuỳ chọn thu nhỏ theo cạnh dài; xuất hàng loạt từ sidecar.
//!
//! Ảnh được kết xuất theo dải `EXPORT_STRIP_ROWS` hàng với cùng toán học như xem trước (CPU).
//! Thu nhỏ: lọc hộp ảnh tuyến tính nguồn xuống hệ số nguyên lớn nhất còn >= kích thước đích,
//! rồi kết xuất ở tỉ lệ đích (giống cách tạo ảnh xem trước), nên vẫn trộn ánh sáng tuyến tính.

use crate::geometry;
use crate::masks::{Locals, PixelMap};
use crate::params::EditParams;
use crate::pipeline::DevelopConstants;
use crate::render::{self, Level, Region};
use crate::tiff::{TiffWriter, ROWS_PER_STRIP};
use crate::{EngineError, ExportSource, Result};
use rawka_sys::{LinearImage, OutputSpace};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportOptions {
    pub format: ExportFormat,
    /// Chất lượng JPEG 1..100.
    pub quality: u8,
    pub color_space: ColorSpace,
    /// Cạnh dài tối đa (điểm ảnh); 0 = giữ kích thước đầy đủ. Không bao giờ phóng to.
    pub long_edge: u32,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions { format: ExportFormat::Jpeg, quality: 92, color_space: ColorSpace::Srgb, long_edge: 0 }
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
        Level { img: &small, factor: full.width as f64 / small.width as f64, noise }
    } else {
        Level { img: full, factor: 1.0, noise: src.noise }
    };

    let consts = DevelopConstants::from_sanitized(&p);
    let gm = geometry::GeomMap::new(full.width, full.height, &p.geometry);
    let locals = Locals::new(&p.masks, full.width, full.height, &src.mask_rasters, None);

    let mut sink = match opts.format {
        ExportFormat::Jpeg => Sink::Jpeg { buf: vec![0u8; tw as usize * th as usize * 3], pos: 0 },
        ExportFormat::Tiff16 => Sink::Tiff(TiffWriter::create(out, tw, th)?, Vec::new()),
    };
    let row_vals = tw as usize * 3;
    let mut y0 = 0u32;
    while y0 < th {
        let rows = EXPORT_STRIP_ROWS.min(th - y0);
        let ry = y0 as f64 / scale;
        let region = Region { x: 0.0, y: ry, out_w: tw, out_h: rows, scale };
        let mut lin = render::render_linear(&lvl, full.width, full.height, &src.meta, &p, region)?;
        if locals.is_empty() {
            lin.data.par_chunks_mut(3).for_each(|px| {
                let d = consts.apply([px[0], px[1], px[2]]);
                px.copy_from_slice(&d);
            });
        } else {
            let map = PixelMap::for_region(&gm, 0.0, ry, scale);
            lin.data.par_chunks_mut(row_vals).enumerate().for_each(|(j, row)| {
                for (i, px) in row.chunks_mut(3).enumerate() {
                    let (sx, sy) = map.at(i, j);
                    let (d, _) = consts.apply_local([px[0], px[1], px[2]], &locals, sx, sy);
                    px.copy_from_slice(&d);
                }
            });
        }
        let n = rows as usize * row_vals;
        // LittleCMS chạy đơn luồng trong mỗi lời gọi: chia dải thành khối cho nhiều luồng.
        match &mut sink {
            Sink::Jpeg { buf, pos } => {
                lin.data
                    .par_chunks(CMS_CHUNK_PIXELS * 3)
                    .zip(buf[*pos..*pos + n].par_chunks_mut(CMS_CHUNK_PIXELS * 3))
                    .try_for_each(|(s, d)| rawka_sys::rec2020_to_output8_into(s, d, space))?;
                *pos += n;
            }
            Sink::Tiff(w, tmp) => {
                tmp.resize(n, 0);
                lin.data
                    .par_chunks(CMS_CHUNK_PIXELS * 3)
                    .zip(tmp.par_chunks_mut(CMS_CHUNK_PIXELS * 3))
                    .try_for_each(|(s, d)| rawka_sys::rec2020_to_output16_into(s, d, space))?;
                w.write_rows(tmp)?;
            }
        }
        y0 += rows;
    }

    let icc = rawka_sys::output_icc(space);
    match sink {
        Sink::Jpeg { buf, .. } => {
            // jpeg-encoder (SIMD) nhanh hơn bộ mã hoá của crate `image` ~40% với cùng chất lượng.
            // Không giảm mẫu màu (4:4:4).
            let file = std::fs::File::create(out)?;
            let mut writer = std::io::BufWriter::new(file);
            let mut enc = jpeg_encoder::Encoder::new(&mut writer, opts.quality.clamp(1, 100));
            enc.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
            enc.add_icc_profile(&icc)?;
            enc.encode(&buf, tw as u16, th as u16, jpeg_encoder::ColorType::Rgb)?;
            std::io::Write::flush(&mut writer)?;
        }
        Sink::Tiff(w, _) => w.finish(&icc)?,
    }
    Ok(())
}

/// Đường dẫn chưa tồn tại trong `dir` cho ảnh `raw`: `<tên>.<đuôi>`, trùng thì `<tên>-2.<đuôi>`...
pub fn unique_output_path(dir: &Path, raw: &Path, format: ExportFormat) -> PathBuf {
    let stem = raw.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "anh".into());
    let ext = format.extension();
    let mut out = dir.join(format!("{stem}.{ext}"));
    let mut k = 2;
    while out.exists() {
        out = dir.join(format!("{stem}-{k}.{ext}"));
        k += 1;
    }
    out
}

/// Xuất một file RAW theo tham số trong sidecar của nó (không có sidecar thì mặc định), dùng một
/// engine riêng không GPU: không đụng tới ảnh đang mở. Trả về đường dẫn đã ghi.
pub fn export_file(raw: &Path, out_dir: &Path, opts: &ExportOptions) -> Result<PathBuf> {
    let params = crate::params::load_sidecar_full(raw).map(|s| s.params).unwrap_or_default();
    let mut engine = crate::Engine::new(false);
    engine.open(raw)?;
    let src = engine.export_source(&params)?;
    engine.close();
    let out = unique_output_path(out_dir, raw, opts.format);
    export(&src, &params, &out, opts)?;
    Ok(out)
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

    #[test]
    fn options_json() {
        let o: ExportOptions = serde_json::from_str(r#"{"format":"tiff16","color_space":"display_p3"}"#).unwrap();
        assert_eq!(o.format, ExportFormat::Tiff16);
        assert_eq!(o.color_space, ColorSpace::DisplayP3);
        assert_eq!(o.quality, 92);
        assert_eq!(o.long_edge, 0);
    }
}
