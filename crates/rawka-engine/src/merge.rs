//! Gộp ảnh: HDR (nhiều mức phơi sáng) và panorama (ghép nhiều khung), ra DNG tuyến tính
//! (xem `dng`) kèm sidecar chỉnh sẵn độ sáng, để chỉnh tiếp như một file RAW.
//!
//! HDR: căn chỉnh dịch chuyển bằng bitmap ngưỡng trung vị (MTB, Ward 2003), ước lượng tỉ lệ phơi
//! sáng từ chính dữ liệu, trộn bức xạ theo trọng số (bỏ điểm gần cháy, ưu tiên khung sáng hơn vì
//! ít nhiễu), tuỳ chọn khử bóng ma (vật chuyển động) theo khung tham chiếu.
//!
//! Panorama: góc Harris + mô tả mảng ảnh chuẩn hoá, so khớp hai chiều có kiểm tra tỉ lệ, RANSAC
//! homography; tiêu cự ước lượng từ homography (máy xoay quanh tâm), cây khung lớn nhất để khởi
//! tạo phép quay, tinh chỉnh chung (bundle adjustment) phép quay + tiêu cự, nắn thẳng đường chân
//! trời, bù sáng giữa các khung, chiếu trụ / cầu / phối cảnh, trộn mềm theo khoảng cách tới mép,
//! tự cắt hình chữ nhật lớn nhất không có vùng trống.

use crate::dng::{self, DngMeta};
use crate::params::EditParams;
use crate::pipeline::{invert, mul, Mat3};
use crate::{EngineError, Result};
use rawka_sys::{DecodeOptions, LinearImage, Metadata};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Báo tiến độ và kiểm tra huỷ.
pub struct Progress<'a> {
    pub cancel: &'a AtomicBool,
    /// (mô tả bước, 0..1)
    pub report: &'a (dyn Fn(&str, f32) + Sync),
}

impl Progress<'_> {
    fn step(&self, msg: &str, frac: f32) -> Result<()> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(EngineError::Invalid("đã huỷ".into()));
        }
        (self.report)(msg, frac.clamp(0.0, 1.0));
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MergeResult {
    pub path: String,
    pub width: u32,
    pub height: u32,
    /// Phơi sáng bù (EV) đã ghi vào sidecar.
    pub exposure: f32,
    pub ms: u128,
}

struct Frame {
    img: LinearImage,
    meta: Metadata,
}

fn load(path: &Path, reconstruct: bool) -> Result<Frame> {
    let raw = crate::vcopy::raw_file(path);
    let s = raw.to_str().ok_or_else(|| EngineError::Invalid("đường dẫn không phải UTF-8".into()))?;
    let opts = DecodeOptions { half_size: false, demosaic: Default::default(), reconstruct_highlights: reconstruct };
    let (img, meta) = rawka_sys::decode_file(s, opts)?;
    Ok(Frame { img, meta })
}

/// Sửa ống kính (méo, viền màu, tối góc) theo Lensfun, nếu có hồ sơ.
fn lens_correct(img: LinearImage, meta: &Metadata) -> Result<LinearImage> {
    let p = EditParams { lens_correction: true, nr_luma: 0.0, nr_chroma: 0.0, sharpen: 0.0, ..Default::default() };
    if crate::render::lens_flags(&p) == 0 {
        return Ok(img);
    }
    let lvl = crate::render::Level { img: &img, factor: 1.0, noise: [0.0; 3], airlight: None };
    let r = crate::render::Region { x: 0.0, y: 0.0, out_w: img.width, out_h: img.height, scale: 1.0 };
    crate::render::render_linear(&lvl, img.width, img.height, meta, &p, r)
}

#[inline]
fn luma(p: &[f32]) -> f32 {
    0.2627 * p[0] + 0.6780 * p[1] + 0.0593 * p[2]
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn dng_meta(m: &Metadata, baseline_ev: f32, datetime: Option<String>) -> DngMeta {
    DngMeta {
        make: m.make.clone(),
        model: m.model.clone(),
        lens: m.lens.clone(),
        iso: m.iso,
        shutter_s: m.shutter_s,
        aperture: m.aperture,
        focal_mm: m.focal_mm,
        datetime,
        xyz_to_cam: m.xyz_to_cam,
        wb_as_shot: m.wb_as_shot,
        baseline_ev,
    }
}

/// Đường dẫn chưa dùng cạnh ảnh đầu tiên: `<tên>-<hậu tố>.dng`.
pub fn output_path(first: &Path, suffix: &str) -> PathBuf {
    let raw = crate::vcopy::raw_file(first);
    let dir = raw.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = first.file_stem().map(|s| s.to_string_lossy().replace('#', "_vc")).unwrap_or_else(|| "anh".into());
    let mut out = dir.join(format!("{stem}-{suffix}.dng"));
    let mut k = 2;
    while out.exists() {
        out = dir.join(format!("{stem}-{suffix}-{k}.dng"));
        k += 1;
    }
    out
}

/// Ghi DNG (từ ảnh Rec.2020 tuyến tính đã cân trắng của khung tham chiếu) và sidecar.
fn path_refs(paths: &[PathBuf]) -> Vec<&Path> {
    paths.iter().map(PathBuf::as_path).collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn finish(
    mut rgb: Vec<f32>,
    w: u32,
    h: u32,
    reference: &Metadata,
    sources: &[&Path],
    out: &Path,
    mut params: EditParams,
    prog: &Progress,
) -> Result<f32> {
    prog.step("Ghi DNG", 0.95)?;
    dng::rec2020_to_camera(&mut rgb, &reference.cam_to_rec2020, &reference.wb_as_shot);
    // Bỏ 0,001% điểm sáng nhất: điểm nóng không chiếm hết dải 16-bit.
    let scale = dng::white_scale(&rgb, &reference.wb_as_shot, 0.99999);
    // Ảnh đọc lại = (giá trị / scale) qua cùng ma trận: bù log2(scale) EV để sáng như gốc.
    let ev = scale.log2();
    dng::write_linear_dng(out, w, h, &rgb, scale, &dng_meta(reference, ev, crate::shot_datetime(sources.iter().copied())))?;
    params.exposure = (params.exposure + ev).clamp(-5.0, 5.0);
    crate::params::save_sidecar(out, &params.sanitized())?;
    Ok(params.exposure)
}

// ---------------------------------------------------------------- HDR

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HdrOptions {
    /// Tự căn chỉnh khi chụp cầm tay.
    pub align: bool,
    /// Khử bóng ma (vật chuyển động giữa các khung).
    pub deghost: bool,
}

impl Default for HdrOptions {
    fn default() -> Self {
        HdrOptions { align: true, deghost: true }
    }
}

/// Ảnh xám (gamma 2.2) thu nhỏ `f` lần bằng lọc hộp.
fn gray_level(img: &LinearImage, f: usize) -> (Vec<f32>, usize, usize) {
    let (w, h) = (img.width as usize / f, img.height as usize / f);
    let iw = img.width as usize;
    let out: Vec<f32> = (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let mut acc = 0.0;
            for yy in 0..f {
                for xx in 0..f {
                    let o = ((y * f + yy) * iw + x * f + xx) * 3;
                    acc += luma(&img.data[o..o + 3]);
                }
            }
            (acc / (f * f) as f32).max(0.0).powf(1.0 / 2.2)
        })
        .collect();
    (out, w, h)
}

fn half(v: &[f32], w: usize, h: usize) -> (Vec<f32>, usize, usize) {
    let (w2, h2) = (w / 2, h / 2);
    let out = (0..w2 * h2)
        .map(|i| {
            let (x, y) = (i % w2 * 2, i / w2 * 2);
            0.25 * (v[y * w + x] + v[y * w + x + 1] + v[(y + 1) * w + x] + v[(y + 1) * w + x + 1])
        })
        .collect();
    (out, w2, h2)
}

fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let k = v.len() / 2;
    *v.select_nth_unstable_by(k, f32::total_cmp).1
}

/// Bitmap ngưỡng trung vị và mặt nạ loại các điểm sát ngưỡng.
fn mtb(v: &[f32]) -> (Vec<bool>, Vec<bool>) {
    let mut s: Vec<f32> = v.iter().step_by(3).cloned().collect();
    let med = median(&mut s);
    (v.iter().map(|x| *x > med).collect(), v.iter().map(|x| (x - med).abs() > 0.016).collect())
}

/// Độ lệch (dx, dy) sao cho `img(x + dx, y + dy)` khớp `reference(x, y)`, tìm theo kim tự tháp.
fn mtb_shift(reference: &[f32], img: &[f32], w: usize, h: usize) -> (i32, i32) {
    let mut pyr_a = vec![(reference.to_vec(), w, h)];
    let mut pyr_b = vec![(img.to_vec(), w, h)];
    while pyr_a.last().unwrap().1 > 40 && pyr_a.last().unwrap().2 > 40 && pyr_a.len() < 8 {
        let (a, aw, ah) = pyr_a.last().unwrap();
        let next_a = half(a, *aw, *ah);
        let (b, bw, bh) = pyr_b.last().unwrap();
        let next_b = half(b, *bw, *bh);
        pyr_a.push(next_a);
        pyr_b.push(next_b);
    }
    let (mut dx, mut dy) = (0i32, 0i32);
    for lvl in (0..pyr_a.len()).rev() {
        dx *= 2;
        dy *= 2;
        let (a, lw, lh) = &pyr_a[lvl];
        let (b, _, _) = &pyr_b[lvl];
        let (ta, ea) = mtb(a);
        let (tb, eb) = mtb(b);
        let (lw, lh) = (*lw as i32, *lh as i32);
        let mut best = (u64::MAX, dx, dy);
        for sy in -1..=1 {
            for sx in -1..=1 {
                let (cx, cy) = (dx + sx, dy + sy);
                let mut err = 0u64;
                for y in 0..lh {
                    let yb = y + cy;
                    if yb < 0 || yb >= lh {
                        continue;
                    }
                    for x in 0..lw {
                        let xb = x + cx;
                        if xb < 0 || xb >= lw {
                            continue;
                        }
                        let (i, j) = ((y * lw + x) as usize, (yb * lw + xb) as usize);
                        if ea[i] && eb[j] && ta[i] != tb[j] {
                            err += 1;
                        }
                    }
                }
                if err < best.0 {
                    best = (err, cx, cy);
                }
            }
        }
        (dx, dy) = (best.1, best.2);
    }
    (dx, dy)
}

pub fn merge_hdr(paths: &[PathBuf], opts: HdrOptions, out: &Path, prog: &Progress) -> Result<MergeResult> {
    let t0 = std::time::Instant::now();
    if paths.len() < 2 {
        return Err(EngineError::Invalid("cần ít nhất 2 ảnh để gộp HDR".into()));
    }
    let n = paths.len();
    if n > 9 {
        return Err(EngineError::Invalid("tối đa 9 ảnh mỗi lần gộp HDR".into()));
    }
    let mut frames = Vec::with_capacity(n);
    for (i, p) in paths.iter().enumerate() {
        prog.step(&format!("Giải mã {}/{}", i + 1, n), 0.05 + 0.4 * i as f32 / n as f32)?;
        frames.push(load(p, false)?);
    }
    let (w, h) = (frames[0].img.width, frames[0].img.height);
    if frames.iter().any(|f| f.img.width != w || f.img.height != h) {
        return Err(EngineError::Invalid("các ảnh HDR phải cùng kích thước (cùng máy, cùng hướng)".into()));
    }
    // Sắp theo độ sáng trung bình; khung giữa làm tham chiếu.
    let mean: Vec<f32> = frames
        .iter()
        .map(|f| f.img.data.par_chunks(3 * 97).map(|c| luma(&c[..3])).sum::<f32>() / (f.img.data.len() / (3 * 97)) as f32)
        .collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|a, b| mean[*a].total_cmp(&mean[*b]));
    let r = order[n / 2];

    // Căn chỉnh.
    let mut shift = vec![(0i32, 0i32); n];
    if opts.align {
        prog.step("Căn chỉnh", 0.5)?;
        let f = 2usize;
        let (gref, gw, gh) = gray_level(&frames[r].img, f);
        for i in 0..n {
            if i != r {
                let (g, _, _) = gray_level(&frames[i].img, f);
                let (dx, dy) = mtb_shift(&gref, &g, gw, gh);
                shift[i] = (dx * f as i32, dy * f as i32);
            }
        }
        log::info!("HDR: lệch {:?}", shift);
    }
    // Vùng chung (theo toạ độ khung tham chiếu).
    let (wi, hi) = (w as i32, h as i32);
    let x0 = shift.iter().map(|s| (-s.0).max(0)).max().unwrap_or(0);
    let y0 = shift.iter().map(|s| (-s.1).max(0)).max().unwrap_or(0);
    let x1 = shift.iter().map(|s| (wi - s.0).min(wi)).min().unwrap_or(wi);
    let y1 = shift.iter().map(|s| (hi - s.1).min(hi)).min().unwrap_or(hi);
    if x1 - x0 < 16 || y1 - y0 < 16 {
        return Err(EngineError::Invalid("các ảnh lệch nhau quá nhiều, không căn được".into()));
    }
    let px = |i: usize, x: i32, y: i32| -> &[f32] {
        let o = (((y + shift[i].1) * wi + x + shift[i].0) * 3) as usize;
        &frames[i].img.data[o..o + 3]
    };

    // Phát hiện cháy trong không gian máy ảnh (đã cân trắng, trước ma trận màu): ở đó mọi kênh
    // cháy cùng một mức; sau ma trận, điểm cháy một phần lệch màu và không còn đúng mức trắng.
    // Mức cháy của khung = giá trị lớn nhất của nó trong không gian này.
    let to_cam: Vec<[[f32; 3]; 3]> = frames
        .iter()
        .map(|f| {
            let m: Mat3 = std::array::from_fn(|i| std::array::from_fn(|j| f.meta.cam_to_rec2020[i * 3 + j] as f64));
            invert(&m).map(|r| r.map(|v| v as f32))
        })
        .collect();
    let cam_max = |k: usize, p: &[f32]| -> f32 {
        let m = &to_cam[k];
        (0..3).map(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2]).fold(0.0, f32::max)
    };
    let clip: Vec<f32> = (0..n)
        .map(|k| frames[k].img.data.par_chunks(3 * 7).map(|c| cam_max(k, &c[..3])).reduce(|| 0.0, f32::max).max(1e-3))
        .collect();
    // Tỉ lệ phơi sáng so với khung tham chiếu, ước lượng từ dữ liệu.
    prog.step("Ước lượng phơi sáng", 0.55)?;
    let mut ratio = vec![1f32; n];
    for i in 0..n {
        if i == r {
            continue;
        }
        let mut v = Vec::new();
        let mut y = y0;
        while y < y1 {
            let mut x = x0;
            while x < x1 {
                let (a, b) = (px(r, x, y), px(i, x, y));
                let (ma, mb) = (cam_max(r, a) / clip[r], cam_max(i, b) / clip[i]);
                if (0.02..0.85).contains(&ma) && (0.02..0.85).contains(&mb) {
                    v.push(luma(b) / luma(a).max(1e-6));
                }
                x += 5;
            }
            y += 5;
        }
        ratio[i] = if v.len() > 200 {
            median(&mut v)
        } else {
            // Ít điểm chung: dùng thông số chụp.
            let ev = |m: &Metadata| (m.shutter_s * m.iso.max(1.0) / m.aperture.max(0.5).powi(2)).max(1e-9);
            ev(&frames[i].meta) / ev(&frames[r].meta)
        };
    }
    log::info!("HDR: thứ tự {:?}, tỉ lệ {:?}", order, ratio);
    let darkest = order[0];

    // Trộn.
    prog.step("Trộn", 0.65)?;
    let (ow, oh) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let mut outv = vec![0f32; ow * oh * 3];
    outv.par_chunks_mut(ow * 3).enumerate().for_each(|(j, row)| {
        let y = y0 + j as i32;
        for i in 0..ow {
            let x = x0 + i as i32;
            let rp = px(r, x, y);
            let rmax = cam_max(r, rp) / clip[r];
            let rl = luma(rp);
            let ref_ok = rmax < 0.85 && rl > 0.004 * clip[r];
            let (mut acc, mut wsum) = ([0f32; 3], 0f32);
            for k in 0..n {
                let p = px(k, x, y);
                let m = cam_max(k, p) / clip[k];
                let mut wk = (1.0 - smoothstep(0.85, 0.97, m)) * ratio[k] * (0.05 + smoothstep(0.0, 0.02, m));
                if opts.deghost && k != r && ref_ok && wk > 0.0 {
                    let d = ((luma(p) / ratio[k] + 1e-5) / (rl + 1e-5)).ln().abs();
                    wk *= 1.0 - smoothstep(0.25, 0.6, d);
                }
                if wk > 0.0 {
                    for c in 0..3 {
                        acc[c] += wk * p[c] / ratio[k];
                    }
                    wsum += wk;
                }
            }
            let o = i * 3;
            if wsum > 1e-6 {
                for c in 0..3 {
                    row[o + c] = acc[c] / wsum;
                }
            } else {
                // Cháy ở mọi khung: lấy khung tối nhất.
                let p = px(darkest, x, y);
                for c in 0..3 {
                    row[o + c] = p[c] / ratio[darkest];
                }
            }
        }
    });
    let reference = frames[r].meta.clone();
    drop(frames);
    // Gợi ý chỉnh ban đầu: kéo vùng sáng xuống, nâng vùng tối (dải tương phản rộng).
    let start = EditParams { highlights: -50.0, shadows: 30.0, ..Default::default() };
    let exposure = finish(outv, ow as u32, oh as u32, &reference, &path_refs(paths), out, start, prog)?;
    Ok(MergeResult {
        path: out.to_string_lossy().into_owned(),
        width: ow as u32,
        height: oh as u32,
        exposure,
        ms: t0.elapsed().as_millis(),
    })
}

// ---------------------------------------------------------------- Panorama

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    #[default]
    Cylindrical,
    Spherical,
    Perspective,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanoOptions {
    pub projection: Projection,
    /// Cắt bỏ vùng trống quanh mép.
    pub auto_crop: bool,
    /// Sửa ống kính (Lensfun) từng khung trước khi ghép.
    pub lens_correction: bool,
}

impl Default for PanoOptions {
    fn default() -> Self {
        PanoOptions { projection: Projection::Cylindrical, auto_crop: true, lens_correction: true }
    }
}

/// Ảnh nhỏ để phân tích: xám gamma + độ sáng tuyến tính.
struct Small {
    gray: Vec<f32>,
    lin: Vec<f32>,
    w: usize,
    h: usize,
}

#[derive(Clone)]
struct Feature {
    x: f32,
    y: f32,
    desc: [f32; 64],
}

fn small_of(img: &LinearImage, edge: u32) -> Small {
    let s = crate::downscale(img, edge);
    let lin: Vec<f32> = s.data.chunks(3).map(luma).collect();
    // Chuẩn hoá độ sáng (khung phơi sáng khác nhau vẫn so được).
    let mut v = lin.clone();
    let med = median(&mut v).max(1e-4);
    let gray = lin.iter().map(|l| (l / med * 0.18).max(0.0).powf(1.0 / 2.2)).collect();
    Small { gray, lin, w: s.width as usize, h: s.height as usize }
}

fn harris_features(s: &Small, max_n: usize) -> Vec<Feature> {
    let (w, h) = (s.w, s.h);
    let g = crate::filters::gauss(&s.gray, w, h, 0.8);
    let mut ixx = vec![0f32; w * h];
    let mut iyy = vec![0f32; w * h];
    let mut ixy = vec![0f32; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            let gx = 0.5 * (g[i + 1] - g[i - 1]);
            let gy = 0.5 * (g[i + w] - g[i - w]);
            ixx[i] = gx * gx;
            iyy[i] = gy * gy;
            ixy[i] = gx * gy;
        }
    }
    let a = crate::filters::gauss(&ixx, w, h, 1.5);
    let b = crate::filters::gauss(&iyy, w, h, 1.5);
    let c = crate::filters::gauss(&ixy, w, h, 1.5);
    let resp: Vec<f32> = (0..w * h).map(|i| a[i] * b[i] - c[i] * c[i] - 0.04 * (a[i] + b[i]).powi(2)).collect();
    let border = 12usize;
    // Lấy đều theo ô lưới để điểm phủ khắp ảnh.
    let (gx, gy) = (12usize, 9usize);
    let per = (max_n / (gx * gy)).max(4);
    let mut pts: Vec<(usize, usize)> = Vec::new();
    for cy in 0..gy {
        for cx in 0..gx {
            let (xa, xb) = ((cx * w / gx).max(border), ((cx + 1) * w / gx).min(w - border));
            let (ya, yb) = ((cy * h / gy).max(border), ((cy + 1) * h / gy).min(h - border));
            let mut cand: Vec<(f32, usize, usize)> = Vec::new();
            for y in ya..yb {
                for x in xa..xb {
                    let v = resp[y * w + x];
                    if v <= 1e-7 {
                        continue;
                    }
                    let mut is_max = true;
                    'n: for dy in -2i32..=2 {
                        for dx in -2i32..=2 {
                            if (dx != 0 || dy != 0) && resp[(y as i32 + dy) as usize * w + (x as i32 + dx) as usize] > v {
                                is_max = false;
                                break 'n;
                            }
                        }
                    }
                    if is_max {
                        cand.push((v, x, y));
                    }
                }
            }
            cand.sort_by(|p, q| q.0.total_cmp(&p.0));
            pts.extend(cand.iter().take(per).map(|c| (c.1, c.2)));
        }
    }
    let blur = crate::filters::gauss(&s.gray, w, h, 1.6);
    pts.into_iter()
        .map(|(x, y)| {
            let mut d = [0f32; 64];
            for (k, v) in d.iter_mut().enumerate() {
                let (sx, sy) = (x as i32 + (k % 8) as i32 * 2 - 7, y as i32 + (k / 8) as i32 * 2 - 7);
                *v = blur[sy as usize * w + sx as usize];
            }
            let mean = d.iter().sum::<f32>() / 64.0;
            let sd = (d.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / 64.0).sqrt().max(1e-4);
            d.iter_mut().for_each(|v| *v = (*v - mean) / sd);
            Feature { x: x as f32, y: y as f32, desc: d }
        })
        .collect()
}

fn ssd(a: &[f32; 64], b: &[f32; 64]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

/// So khớp hai chiều, kiểm tra tỉ lệ khoảng cách gần nhất / nhì.
fn match_features(a: &[Feature], b: &[Feature]) -> Vec<(usize, usize)> {
    let best = |p: &Feature, set: &[Feature]| -> Option<(usize, f32, f32)> {
        let (mut b1, mut d1, mut d2) = (0usize, f32::MAX, f32::MAX);
        for (k, q) in set.iter().enumerate() {
            let d = ssd(&p.desc, &q.desc);
            if d < d1 {
                d2 = d1;
                d1 = d;
                b1 = k;
            } else if d < d2 {
                d2 = d;
            }
        }
        (d1 < f32::MAX).then_some((b1, d1, d2))
    };
    let ab: Vec<Option<(usize, f32, f32)>> = a.par_iter().map(|p| best(p, b)).collect();
    let ba: Vec<Option<usize>> = b.par_iter().map(|q| best(q, a).map(|x| x.0)).collect();
    ab.iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let (j, d1, d2) = (*m)?;
            (d1 < 0.64 * d2 && ba[j] == Some(i)).then_some((i, j))
        })
        .collect()
}

/// Giải hệ tuyến tính n×n (khử Gauss, chọn trụ). `None` nếu suy biến.
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for c in 0..n {
        let p = (c..n).max_by(|i, j| a[*i][c].abs().total_cmp(&a[*j][c].abs()))?;
        if a[p][c].abs() < 1e-12 {
            return None;
        }
        a.swap(c, p);
        b.swap(c, p);
        for r in c + 1..n {
            let f = a[r][c] / a[c][c];
            if f != 0.0 {
                for k in c..n {
                    a[r][k] -= f * a[c][k];
                }
                b[r] -= f * b[c];
            }
        }
    }
    let mut x = vec![0.0; n];
    for r in (0..n).rev() {
        let s: f64 = (r + 1..n).map(|k| a[r][k] * x[k]).sum();
        x[r] = (b[r] - s) / a[r][r];
    }
    Some(x)
}

/// Homography (h33 = 1) bình phương tối thiểu từ các cặp điểm p -> q.
fn homography(p: &[(f64, f64)], q: &[(f64, f64)]) -> Option<Mat3> {
    let mut ata = vec![vec![0.0; 8]; 8];
    let mut atb = vec![0.0; 8];
    for (&(x, y), &(u, v)) in p.iter().zip(q) {
        for (row, rhs) in [([x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y], u), ([0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y], v)] {
            for i in 0..8 {
                atb[i] += row[i] * rhs;
                for j in 0..8 {
                    ata[i][j] += row[i] * row[j];
                }
            }
        }
    }
    let h = solve(ata, atb)?;
    Some([[h[0], h[1], h[2]], [h[3], h[4], h[5]], [h[6], h[7], 1.0]])
}

fn project(m: &Mat3, x: f64, y: f64) -> (f64, f64) {
    let w = m[2][0] * x + m[2][1] * y + m[2][2];
    let w = if w.abs() < 1e-12 { 1e-12 } else { w };
    ((m[0][0] * x + m[0][1] * y + m[0][2]) / w, (m[1][0] * x + m[1][1] * y + m[1][2]) / w)
}

struct PairMatch {
    i: usize,
    j: usize,
    /// H: điểm (toạ độ lấy tâm ảnh làm gốc) của ảnh i -> ảnh j.
    h: Mat3,
    pts: Vec<((f64, f64), (f64, f64))>,
}

/// RANSAC homography giữa hai tập điểm (toạ độ lấy tâm làm gốc). Trả về (H, chỉ số điểm khớp).
fn ransac(p: &[(f64, f64)], q: &[(f64, f64)], thresh: f64, seed: u64) -> Option<(Mat3, Vec<usize>)> {
    let n = p.len();
    if n < 8 {
        return None;
    }
    let mut rng = seed | 1;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng % n as u64) as usize
    };
    // Chuẩn hoá toạ độ cho ổn định số.
    let s = p.iter().chain(q).map(|(x, y)| x.abs().max(y.abs())).fold(1.0, f64::max);
    let pn: Vec<(f64, f64)> = p.iter().map(|(x, y)| (x / s, y / s)).collect();
    let qn: Vec<(f64, f64)> = q.iter().map(|(x, y)| (x / s, y / s)).collect();
    let t2 = (thresh / s).powi(2);
    let inliers_of = |h: &Mat3| -> Vec<usize> {
        (0..n)
            .filter(|&k| {
                let (u, v) = project(h, pn[k].0, pn[k].1);
                (u - qn[k].0).powi(2) + (v - qn[k].1).powi(2) < t2
            })
            .collect()
    };
    let mut best: Vec<usize> = Vec::new();
    for _ in 0..1500 {
        let idx = [next(), next(), next(), next()];
        if idx.iter().enumerate().any(|(a, x)| idx[..a].contains(x)) {
            continue;
        }
        let (sp, sq): (Vec<_>, Vec<_>) = idx.iter().map(|&k| (pn[k], qn[k])).unzip();
        let Some(h) = homography(&sp, &sq) else { continue };
        let inl = inliers_of(&h);
        if inl.len() > best.len() {
            best = inl;
        }
    }
    if best.len() < 8 {
        return None;
    }
    // Tinh chỉnh bằng mọi điểm khớp (hai vòng).
    let mut h = None;
    for _ in 0..2 {
        let (sp, sq): (Vec<_>, Vec<_>) = best.iter().map(|&k| (pn[k], qn[k])).unzip();
        let hh = homography(&sp, &sq)?;
        best = inliers_of(&hh);
        h = Some(hh);
    }
    let hn = h?;
    // Bỏ chuẩn hoá: H = S · Hn · S⁻¹.
    let sm: Mat3 = [[s, 0.0, 0.0], [0.0, s, 0.0], [0.0, 0.0, 1.0]];
    let si: Mat3 = [[1.0 / s, 0.0, 0.0], [0.0, 1.0 / s, 0.0], [0.0, 0.0, 1.0]];
    let hfull = mul(&sm, &mul(&hn, &si));
    let k = hfull[2][2];
    Some((hfull.map(|r| r.map(|v| v / k)), best))
}

/// Sai số chiếu lại (trung vị, điểm ảnh) của cặp khi coi máy chỉ xoay với tiêu cự `f`.
fn rotation_error(pm: &PairMatch, f: f64) -> f64 {
    let k: Mat3 = [[f, 0.0, 0.0], [0.0, f, 0.0], [0.0, 0.0, 1.0]];
    let ki: Mat3 = [[1.0 / f, 0.0, 0.0], [0.0, 1.0 / f, 0.0], [0.0, 0.0, 1.0]];
    let r = orthonormalize(&mul(&ki, &mul(&pm.h, &k)));
    let hr = mul(&k, &mul(&r, &ki));
    let step = (pm.pts.len() / 100).max(1);
    let mut e: Vec<f32> = pm
        .pts
        .iter()
        .step_by(step)
        .map(|(a, b)| {
            let (u, v) = project(&hr, a.0, a.1);
            ((u - b.0).powi(2) + (v - b.1).powi(2)).sqrt() as f32
        })
        .collect();
    median(&mut e) as f64
}

/// Tiêu cự chung (điểm ảnh) cho mọi cặp: tìm theo lưới log rồi thu hẹp. Công thức đóng (từ các
/// phần tử của H) suy biến khi máy chỉ xoay ngang, trường hợp hay gặp nhất của panorama.
fn estimate_focal(pairs: &[PairMatch], size: f64) -> f64 {
    if pairs.is_empty() {
        return size;
    }
    let total = |f: f64| -> f64 { pairs.iter().map(|p| rotation_error(p, f) * p.pts.len() as f64).sum() };
    let (mut lo, mut hi) = ((0.25 * size).ln(), (12.0 * size).ln());
    let mut best = size.ln();
    for _ in 0..4 {
        let steps = 24;
        let mut bc = f64::MAX;
        for k in 0..=steps {
            let lf = lo + (hi - lo) * k as f64 / steps as f64;
            let c = total(lf.exp());
            if c < bc {
                bc = c;
                best = lf;
            }
        }
        let d = (hi - lo) / steps as f64;
        lo = best - 2.0 * d;
        hi = best + 2.0 * d;
    }
    best.exp()
}

fn transpose(m: &Mat3) -> Mat3 {
    std::array::from_fn(|i| std::array::from_fn(|j| m[j][i]))
}

fn det(m: &Mat3) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

/// Ma trận quay gần nhất (phân tích cực, lặp Newton).
fn orthonormalize(m: &Mat3) -> Mat3 {
    let d = det(m);
    let mut x = m.map(|r| r.map(|v| v / d.abs().cbrt().max(1e-12) * d.signum()));
    for _ in 0..20 {
        let it = transpose(&invert(&x));
        x = std::array::from_fn(|i| std::array::from_fn(|j| 0.5 * (x[i][j] + it[i][j])));
    }
    x
}

/// Ma trận quay từ véc-tơ quay (Rodrigues).
fn rodrigues(w: [f64; 3]) -> Mat3 {
    let t = (w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt();
    if t < 1e-12 {
        return [[1.0, -w[2], w[1]], [w[2], 1.0, -w[0]], [-w[1], w[0], 1.0]];
    }
    let k = [w[0] / t, w[1] / t, w[2] / t];
    let (s, c) = t.sin_cos();
    let kx: Mat3 = [[0.0, -k[2], k[1]], [k[2], 0.0, -k[0]], [-k[1], k[0], 0.0]];
    let kk = mul(&kx, &kx);
    std::array::from_fn(|i| std::array::from_fn(|j| (i == j) as i32 as f64 + s * kx[i][j] + (1.0 - c) * kk[i][j]))
}

fn mv(m: &Mat3, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-12);
    [v[0] / n, v[1] / n, v[2] / n]
}

/// Tia thế giới của điểm (toạ độ lấy tâm làm gốc) trong ảnh có phép quay `r`, tiêu cự `f`.
fn ray(r: &Mat3, f: f64, x: f64, y: f64) -> [f64; 3] {
    normalize3(mv(&transpose(r), [x / f, y / f, 1.0]))
}

/// Tinh chỉnh chung phép quay (trừ ảnh tham chiếu) và tiêu cự: Levenberg–Marquardt, Jacobian số.
fn bundle_adjust(rots: &mut [Mat3], f: &mut f64, pairs: &[PairMatch], reference: usize) {
    let n = rots.len();
    let free: Vec<usize> = (0..n).filter(|&i| i != reference).collect();
    let np = free.len() * 3 + 1;
    // Mỗi cặp tối đa 150 điểm.
    let obs: Vec<(usize, usize, (f64, f64), (f64, f64))> = pairs
        .iter()
        .flat_map(|pm| {
            let step = (pm.pts.len() / 150).max(1);
            pm.pts.iter().step_by(step).map(move |(a, b)| (pm.i, pm.j, *a, *b))
        })
        .collect();
    if obs.is_empty() {
        return;
    }
    let base: Vec<Mat3> = rots.to_vec();
    let eval = |params: &[f64]| -> Vec<f64> {
        let ff = params[np - 1].exp();
        let mut rs = base.clone();
        for (k, &i) in free.iter().enumerate() {
            rs[i] = mul(&rodrigues([params[k * 3], params[k * 3 + 1], params[k * 3 + 2]]), &base[i]);
        }
        let mut res = Vec::with_capacity(obs.len() * 3);
        for (i, j, a, b) in &obs {
            let ra = ray(&rs[*i], ff, a.0, a.1);
            let rb = ray(&rs[*j], ff, b.0, b.1);
            for c in 0..3 {
                res.push((ra[c] - rb[c]) * ff);
            }
        }
        res
    };
    let mut x = vec![0.0; np];
    x[np - 1] = f.ln();
    let cost = |r: &[f64]| -> f64 {
        // Huber, ngưỡng 2 điểm ảnh.
        r.iter().map(|v| if v.abs() < 2.0 { v * v } else { 4.0 * v.abs() - 4.0 }).sum()
    };
    let mut r0 = eval(&x);
    let mut c0 = cost(&r0);
    let mut lambda = 1e-3;
    for _ in 0..30 {
        // Jacobian số (sai phân tiến).
        let cols: Vec<Vec<f64>> = (0..np)
            .into_par_iter()
            .map(|k| {
                let eps = if k == np - 1 { 1e-4 } else { 1e-5 };
                let mut xp = x.clone();
                xp[k] += eps;
                eval(&xp).iter().zip(&r0).map(|(a, b)| (a - b) / eps).collect()
            })
            .collect();
        let wts: Vec<f64> = r0.iter().map(|v| if v.abs() < 2.0 { 1.0 } else { 2.0 / v.abs() }).collect();
        let mut jtj = vec![vec![0.0; np]; np];
        let mut jtr = vec![0.0; np];
        for a in 0..np {
            for b in a..np {
                let s: f64 = cols[a].iter().zip(&cols[b]).zip(&wts).map(|((p, q), w)| p * q * w).sum();
                jtj[a][b] = s;
                jtj[b][a] = s;
            }
            jtr[a] = -cols[a].iter().zip(&r0).zip(&wts).map(|((p, q), w)| p * q * w).sum::<f64>();
        }
        let mut improved = false;
        for _ in 0..8 {
            let mut m = jtj.clone();
            for (k, row) in m.iter_mut().enumerate() {
                row[k] += lambda * (jtj[k][k] + 1e-9);
            }
            let Some(dx) = solve(m, jtr.clone()) else { break };
            let xn: Vec<f64> = x.iter().zip(&dx).map(|(a, b)| a + b).collect();
            let rn = eval(&xn);
            let cn = cost(&rn);
            if cn < c0 {
                x = xn;
                r0 = rn;
                lambda = (lambda * 0.3).max(1e-9);
                improved = c0 - cn > 1e-6 * c0;
                c0 = cn;
                break;
            }
            lambda *= 10.0;
        }
        if !improved {
            break;
        }
    }
    *f = x[np - 1].exp();
    for (k, &i) in free.iter().enumerate() {
        rots[i] = mul(&rodrigues([x[k * 3], x[k * 3 + 1], x[k * 3 + 2]]), &base[i]);
    }
    log::info!("panorama: tinh chỉnh xong, sai số trung bình {:.2} px", (c0 / (obs.len() * 3) as f64).sqrt());
}

/// Nắn thẳng: quay cả hệ sao cho trục ngang của mọi khung nằm trong mặt phẳng ngang.
fn wave_correct(rots: &mut [Mat3]) {
    // Trục x của mỗi khung trong hệ thế giới: hàng 0 của R.
    let mut cov = [[0.0f64; 3]; 3];
    for r in rots.iter() {
        let x = r[0];
        for i in 0..3 {
            for j in 0..3 {
                cov[i][j] += x[i] * x[j];
            }
        }
    }
    // Véc-tơ riêng ứng với trị riêng nhỏ nhất (Jacobi).
    let (vals, vecs) = jacobi_eigen(cov);
    let k = (0..3).min_by(|a, b| vals[*a].total_cmp(&vals[*b])).unwrap_or(1);
    let mut up = [vecs[0][k], vecs[1][k], vecs[2][k]];
    // Hướng "xuống" (y ảnh hướng xuống): cùng chiều trung bình trục y các khung.
    let ysum: [f64; 3] = rots.iter().fold([0.0; 3], |a, r| [a[0] + r[1][0], a[1] + r[1][1], a[2] + r[1][2]]);
    if up[0] * ysum[0] + up[1] * ysum[1] + up[2] * ysum[2] < 0.0 {
        up = up.map(|v| -v);
    }
    // Hướng nhìn trung bình (trục z), chiếu lên mặt phẳng vuông góc với up.
    let zsum: [f64; 3] = rots.iter().fold([0.0; 3], |a, r| [a[0] + r[2][0], a[1] + r[2][1], a[2] + r[2][2]]);
    let d = zsum[0] * up[0] + zsum[1] * up[1] + zsum[2] * up[2];
    let z = normalize3([zsum[0] - d * up[0], zsum[1] - d * up[1], zsum[2] - d * up[2]]);
    let x = normalize3([up[1] * z[2] - up[2] * z[1], up[2] * z[0] - up[0] * z[2], up[0] * z[1] - up[1] * z[0]]);
    // Hệ mới: hàng là (x, up, z). R_i' = R_i · Wᵀ.
    let w: Mat3 = [x, up, z];
    if det(&w) <= 0.0 {
        return;
    }
    let wt = transpose(&w);
    for r in rots.iter_mut() {
        *r = mul(r, &wt);
    }
}

fn jacobi_eigen(mut a: Mat3) -> ([f64; 3], Mat3) {
    let mut v: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..50 {
        let (mut p, mut q, mut big) = (0, 1, 0.0);
        for i in 0..3 {
            for j in i + 1..3 {
                if a[i][j].abs() > big {
                    big = a[i][j].abs();
                    p = i;
                    q = j;
                }
            }
        }
        if big < 1e-15 {
            break;
        }
        let th = 0.5 * (2.0 * a[p][q]).atan2(a[q][q] - a[p][p]);
        let (s, c) = th.sin_cos();
        let mut j: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        j[p][p] = c;
        j[q][q] = c;
        j[p][q] = s;
        j[q][p] = -s;
        a = mul(&transpose(&j), &mul(&a, &j));
        v = mul(&v, &j);
    }
    ([a[0][0], a[1][1], a[2][2]], v)
}

/// Toạ độ chiếu (đơn vị tiêu cự = 1) của tia thế giới.
fn to_proj(p: Projection, r: [f64; 3]) -> Option<(f64, f64)> {
    match p {
        Projection::Cylindrical => {
            let t = r[0].atan2(r[2]);
            let rho = (r[0] * r[0] + r[2] * r[2]).sqrt();
            (rho > 1e-9).then(|| (t, r[1] / rho))
        }
        Projection::Spherical => Some((r[0].atan2(r[2]), r[1].clamp(-1.0, 1.0).asin())),
        Projection::Perspective => (r[2] > 1e-3).then(|| (r[0] / r[2], r[1] / r[2])),
    }
}

fn from_proj(p: Projection, u: f64, v: f64) -> [f64; 3] {
    match p {
        Projection::Cylindrical => normalize3([u.sin(), v, u.cos()]),
        Projection::Spherical => [u.sin() * v.cos(), v.sin(), u.cos() * v.cos()],
        Projection::Perspective => normalize3([u, v, 1.0]),
    }
}

/// Hình chữ nhật lớn nhất toàn ô `true` trong lưới (thuật toán biểu đồ cột). (x, y, w, h).
fn largest_rect(mask: &[bool], w: usize, h: usize) -> (usize, usize, usize, usize) {
    let mut heights = vec![0usize; w];
    let mut best = (0, 0, 0, 0, 0usize);
    for y in 0..h {
        for x in 0..w {
            heights[x] = if mask[y * w + x] { heights[x] + 1 } else { 0 };
        }
        let mut stack: Vec<usize> = Vec::new();
        for x in 0..=w {
            let cur = if x < w { heights[x] } else { 0 };
            while let Some(&top) = stack.last() {
                if heights[top] <= cur {
                    break;
                }
                stack.pop();
                let hh = heights[top];
                let left = stack.last().map_or(0, |l| l + 1);
                let area = hh * (x - left);
                if area > best.4 {
                    best = (left, y + 1 - hh, x - left, hh, area);
                }
            }
            stack.push(x);
        }
    }
    (best.0, best.1, best.2, best.3)
}

#[inline]
fn bilinear(img: &LinearImage, x: f64, y: f64) -> [f32; 3] {
    let (w, h) = (img.width as usize, img.height as usize);
    let (x0, y0) = (x.floor().max(0.0) as usize, y.floor().max(0.0) as usize);
    let (x0, y0) = (x0.min(w - 1), y0.min(h - 1));
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = ((x - x0 as f64).clamp(0.0, 1.0) as f32, (y - y0 as f64).clamp(0.0, 1.0) as f32);
    let p = |xx: usize, yy: usize| &img.data[(yy * w + xx) * 3..(yy * w + xx) * 3 + 3];
    let (a, b, c, d) = (p(x0, y0), p(x1, y0), p(x0, y1), p(x1, y1));
    std::array::from_fn(|k| {
        let t = a[k] + (b[k] - a[k]) * fx;
        let u = c[k] + (d[k] - c[k]) * fx;
        t + (u - t) * fy
    })
}

/// Giới hạn kích thước ảnh panorama (điểm ảnh).
const PANO_MAX_PIXELS: f64 = 160e6;

pub fn merge_panorama(paths: &[PathBuf], opts: PanoOptions, out: &Path, prog: &Progress) -> Result<MergeResult> {
    let t0 = std::time::Instant::now();
    let n = paths.len();
    if n < 2 {
        return Err(EngineError::Invalid("cần ít nhất 2 ảnh để ghép panorama".into()));
    }
    if n > 20 {
        return Err(EngineError::Invalid("tối đa 20 ảnh mỗi panorama".into()));
    }
    let mut frames = Vec::with_capacity(n);
    for (i, p) in paths.iter().enumerate() {
        prog.step(&format!("Giải mã {}/{}", i + 1, n), 0.02 + 0.35 * i as f32 / n as f32)?;
        let mut f = load(p, true)?;
        if opts.lens_correction {
            f.img = lens_correct(f.img, &f.meta)?;
        }
        frames.push(f);
    }
    let (fw, fh) = (frames[0].img.width, frames[0].img.height);
    if frames.iter().any(|f| f.img.width != fw || f.img.height != fh) {
        return Err(EngineError::Invalid("các ảnh panorama phải cùng kích thước và cùng hướng".into()));
    }

    // Điểm đặc trưng trên ảnh nhỏ.
    prog.step("Tìm điểm đặc trưng", 0.4)?;
    let smalls: Vec<Small> = frames.par_iter().map(|f| small_of(&f.img, 1400)).collect();
    let (sw, sh) = (smalls[0].w, smalls[0].h);
    let down = fw as f64 / sw as f64;
    let feats: Vec<Vec<Feature>> = smalls.par_iter().map(|s| harris_features(s, 1200)).collect();
    let (cx, cy) = (sw as f64 / 2.0, sh as f64 / 2.0);

    // So khớp mọi cặp.
    prog.step("So khớp", 0.48)?;
    let pairs_idx: Vec<(usize, usize)> = (0..n).flat_map(|i| (i + 1..n).map(move |j| (i, j))).collect();
    let pairs: Vec<PairMatch> = pairs_idx
        .par_iter()
        .filter_map(|&(i, j)| {
            let m = match_features(&feats[i], &feats[j]);
            if m.len() < 15 {
                return None;
            }
            let p: Vec<(f64, f64)> = m.iter().map(|(a, _)| (feats[i][*a].x as f64 - cx, feats[i][*a].y as f64 - cy)).collect();
            let q: Vec<(f64, f64)> = m.iter().map(|(_, b)| (feats[j][*b].x as f64 - cx, feats[j][*b].y as f64 - cy)).collect();
            let (h, inl) = ransac(&p, &q, 2.5, 0x9e37_79b9 ^ (i * 31 + j) as u64)?;
            let ok = inl.len() >= 20 && inl.len() as f64 >= 0.25 * m.len() as f64;
            ok.then(|| PairMatch { i, j, h, pts: inl.iter().map(|&k| (p[k], q[k])).collect() })
        })
        .collect();
    for pm in &pairs {
        log::info!("panorama: cặp {}–{}: {} điểm khớp", pm.i, pm.j, pm.pts.len());
    }

    // Cây khung lớn nhất (Prim) từ ảnh có nhiều liên kết nhất.
    let score = |i: usize| pairs.iter().filter(|p| p.i == i || p.j == i).map(|p| p.pts.len()).sum::<usize>();
    let reference = (0..n).max_by_key(|&i| score(i)).unwrap_or(0);
    let mut f = estimate_focal(&pairs, sw.max(sh) as f64);
    let kmat = |f: f64| -> (Mat3, Mat3) {
        ([[f, 0.0, 0.0], [0.0, f, 0.0], [0.0, 0.0, 1.0]], [[1.0 / f, 0.0, 0.0], [0.0, 1.0 / f, 0.0], [0.0, 0.0, 1.0]])
    };
    let mut rots: Vec<Option<Mat3>> = vec![None; n];
    rots[reference] = Some([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    loop {
        // Cạnh tốt nhất nối cây với một ảnh mới.
        let next = pairs
            .iter()
            .filter(|p| rots[p.i].is_some() != rots[p.j].is_some())
            .max_by_key(|p| p.pts.len());
        let Some(pm) = next else { break };
        let (k, ki) = kmat(f);
        // H: i -> j; R_j = (K⁻¹ H K) R_i.
        let rel = orthonormalize(&mul(&ki, &mul(&pm.h, &k)));
        if let Some(ri) = rots[pm.i] {
            rots[pm.j] = Some(mul(&rel, &ri));
        } else if let Some(rj) = rots[pm.j] {
            rots[pm.i] = Some(mul(&transpose(&rel), &rj));
        }
    }
    let missing: Vec<String> = (0..n)
        .filter(|i| rots[*i].is_none())
        .map(|i| paths[i].file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
        .collect();
    if !missing.is_empty() {
        return Err(EngineError::Invalid(format!(
            "không ghép được: {} (thiếu vùng chồng lên ảnh khác, nên chồng 25–50%)",
            missing.join(", ")
        )));
    }
    let mut rots: Vec<Mat3> = rots.into_iter().map(|r| r.unwrap()).collect();
    prog.step("Tinh chỉnh", 0.55)?;
    bundle_adjust(&mut rots, &mut f, &pairs, reference);
    wave_correct(&mut rots);
    log::info!("panorama: tiêu cự {:.1} px (ảnh nhỏ), tham chiếu {reference}", f);

    // Bù sáng giữa các khung (log, bình phương tối thiểu, khung tham chiếu = 0).
    let gains: Vec<f32> = {
        let lum_at = |s: &Small, x: f64, y: f64| -> f64 {
            let (xi, yi) = ((x + cx).round() as isize, (y + cy).round() as isize);
            let mut acc = 0.0;
            let mut c = 0;
            for dy in -2..=2 {
                for dx in -2..=2 {
                    let (xx, yy) = (xi + dx, yi + dy);
                    if xx >= 0 && yy >= 0 && (xx as usize) < s.w && (yy as usize) < s.h {
                        acc += s.lin[yy as usize * s.w + xx as usize] as f64;
                        c += 1;
                    }
                }
            }
            acc / c.max(1) as f64
        };
        let mut a = vec![vec![0.0; n]; n];
        let mut b = vec![0.0; n];
        for pm in &pairs {
            let (mut si, mut sj) = (0.0, 0.0);
            for (p, q) in &pm.pts {
                si += lum_at(&smalls[pm.i], p.0, p.1);
                sj += lum_at(&smalls[pm.j], q.0, q.1);
            }
            if si <= 0.0 || sj <= 0.0 {
                continue;
            }
            let r = (si / sj).ln();
            let wgt = pm.pts.len() as f64;
            // (g_i − g_j + r)² → hệ chuẩn.
            a[pm.i][pm.i] += wgt;
            a[pm.j][pm.j] += wgt;
            a[pm.i][pm.j] -= wgt;
            a[pm.j][pm.i] -= wgt;
            b[pm.i] -= wgt * r;
            b[pm.j] += wgt * r;
        }
        for (i, row) in a.iter_mut().enumerate() {
            row[i] += 1.0; // kéo về 0 nhẹ
        }
        let g = solve(a, b).unwrap_or(vec![0.0; n]);
        let g0 = g[reference];
        g.iter().map(|v| ((v - g0).clamp(-3.0, 3.0)).exp() as f32).collect()
    };
    log::info!("panorama: bù sáng {:?}", gains);
    drop(smalls);

    // Biên vùng chiếu.
    prog.step("Tính khung", 0.6)?;
    let ff = f * down; // tiêu cự ở độ phân giải gốc
    let (fcx, fcy) = (fw as f64 / 2.0, fh as f64 / 2.0);
    let mut bounds = Vec::with_capacity(n);
    for r in &rots {
        let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for k in 0..=64 {
            let t = k as f64 / 64.0;
            for (x, y) in [(t * fw as f64, 0.0), (t * fw as f64, fh as f64), (0.0, t * fh as f64), (fw as f64, t * fh as f64)] {
                if let Some((u, v)) = to_proj(opts.projection, ray(r, ff, x - fcx, y - fcy)) {
                    b = (b.0.min(u), b.1.min(v), b.2.max(u), b.3.max(v));
                }
            }
        }
        bounds.push(b);
    }
    let (u0, v0, u1, v1) =
        bounds.iter().fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)));
    let (mut ow, mut oh) = ((u1 - u0) * ff, (v1 - v0) * ff);
    if !(ow.is_finite() && oh.is_finite()) || ow > 200.0 * fw as f64 || oh > 200.0 * fh as f64 {
        return Err(EngineError::Invalid("vùng chiếu quá lớn; thử phép chiếu Trụ hoặc Cầu".into()));
    }
    let mut s_out = 1.0;
    if ow * oh > PANO_MAX_PIXELS {
        s_out = (PANO_MAX_PIXELS / (ow * oh)).sqrt();
        ow *= s_out;
        oh *= s_out;
    }
    let (ow, oh) = (ow.ceil() as usize, oh.ceil() as usize);
    let fo = ff * s_out; // điểm ảnh đầu ra trên một đơn vị chiếu
    log::info!("panorama: {ow}×{oh} điểm ảnh");
    let boxes: Vec<(f64, f64, f64, f64)> =
        bounds.iter().map(|b| ((b.0 - u0) * fo - 2.0, (b.1 - v0) * fo - 2.0, (b.2 - u0) * fo + 2.0, (b.3 - v0) * fo + 2.0)).collect();
    // Ma trận chiếu tia -> ảnh: K R.
    let fwf = fw as f64;
    let fhf = fh as f64;
    let half_min = 0.5 * fwf.min(fhf);

    prog.step("Ghép ảnh", 0.65)?;
    let mut outv = vec![0f32; ow * oh * 3];
    let mut cover = vec![false; ow * oh];
    let rows_done = std::sync::atomic::AtomicUsize::new(0);
    outv.par_chunks_mut(ow * 3).zip(cover.par_chunks_mut(ow)).enumerate().for_each(|(j, (row, cov))| {
        let v = (j as f64 + 0.5) / fo + v0;
        for i in 0..ow {
            let (x, y) = (i as f64 + 0.5, j as f64 + 0.5);
            let u = x / fo + u0;
            let w3 = from_proj(opts.projection, u, v);
            let (mut acc, mut wsum) = ([0f32; 3], 0f32);
            for k in 0..n {
                let bx = boxes[k];
                if x < bx.0 || x > bx.2 || y < bx.1 || y > bx.3 {
                    continue;
                }
                let p = mv(&rots[k], w3);
                if p[2] <= 1e-6 {
                    continue;
                }
                let (sx, sy) = (ff * p[0] / p[2] + fcx, ff * p[1] / p[2] + fcy);
                if sx < 0.0 || sy < 0.0 || sx > fwf - 1.0 || sy > fhf - 1.0 {
                    continue;
                }
                // Trọng số mềm: nhỏ dần về mép khung (mũ 3 cho vùng chuyển hẹp, ít bóng ma).
                let dx = (sx.min(fwf - 1.0 - sx) / half_min).min(1.0);
                let dy = (sy.min(fhf - 1.0 - sy) / half_min).min(1.0);
                let wk = ((dx * dy).powi(3) as f32).max(1e-8);
                let px = bilinear(&frames[k].img, sx - 0.5, sy - 0.5);
                for c in 0..3 {
                    acc[c] += wk * px[c] * gains[k];
                }
                wsum += wk;
            }
            if wsum > 0.0 {
                for c in 0..3 {
                    row[i * 3 + c] = acc[c] / wsum;
                }
                cov[i] = true;
            }
        }
        let d = rows_done.fetch_add(1, Ordering::Relaxed);
        if d % 256 == 0 {
            (prog.report)("Ghép ảnh", 0.65 + 0.25 * d as f32 / oh as f32);
        }
    });
    if prog.cancel.load(Ordering::SeqCst) {
        return Err(EngineError::Invalid("đã huỷ".into()));
    }
    let reference_meta = frames[reference].meta.clone();
    drop(frames);

    // Tự cắt.
    let (mut cx0, mut cy0, mut cw, mut ch) = (0usize, 0usize, ow, oh);
    if opts.auto_crop {
        let cell = 4usize;
        let (gw, gh) = (ow / cell, oh / cell);
        let grid: Vec<bool> = (0..gw * gh)
            .into_par_iter()
            .map(|k| {
                let (gx, gy) = (k % gw, k / gw);
                (0..cell).all(|yy| (0..cell).all(|xx| cover[(gy * cell + yy) * ow + gx * cell + xx]))
            })
            .collect();
        let (rx, ry, rw, rh) = largest_rect(&grid, gw, gh);
        if rw * rh > 0 {
            (cx0, cy0, cw, ch) = (rx * cell, ry * cell, rw * cell, rh * cell);
        }
    }
    let rgb: Vec<f32> = if (cx0, cy0, cw, ch) == (0, 0, ow, oh) {
        outv
    } else {
        let mut v = Vec::with_capacity(cw * ch * 3);
        for y in cy0..cy0 + ch {
            v.extend_from_slice(&outv[(y * ow + cx0) * 3..(y * ow + cx0 + cw) * 3]);
        }
        v
    };
    // Đã sửa ống kính khi ghép: tắt sửa lần nữa cho file mới.
    let start = EditParams { lens_correction: !opts.lens_correction, ..Default::default() };
    let exposure = finish(rgb, cw as u32, ch as u32, &reference_meta, &path_refs(paths), out, start, prog)?;
    Ok(MergeResult {
        path: out.to_string_lossy().into_owned(),
        width: cw as u32,
        height: ch as u32,
        exposure,
        ms: t0.elapsed().as_millis(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn homography_ransac_and_focal() {
        // Máy xoay 12° quanh trục dọc, tiêu cự 800: H = K R K⁻¹.
        let f = 800.0;
        let r = rodrigues([0.0, 12f64.to_radians(), 0.0]);
        let k: Mat3 = [[f, 0.0, 0.0], [0.0, f, 0.0], [0.0, 0.0, 1.0]];
        let ki = invert(&k);
        let h = mul(&k, &mul(&r, &ki));
        let mut p = Vec::new();
        let mut q = Vec::new();
        for i in 0..200 {
            let (x, y) = (((i * 37) % 600) as f64 - 300.0, ((i * 53) % 400) as f64 - 200.0);
            let (u, v) = project(&h, x, y);
            p.push((x, y));
            // 20% điểm sai.
            q.push(if i % 5 == 0 { (u + 50.0, v - 30.0) } else { (u, v) });
        }
        let (he, inl) = ransac(&p, &q, 1.0, 7).unwrap();
        assert!(inl.len() >= 155 && inl.len() <= 165, "{}", inl.len());
        let pm = PairMatch { i: 0, j: 1, h: he, pts: inl.iter().map(|&k| (p[k], q[k])).collect() };
        let fe = estimate_focal(std::slice::from_ref(&pm), 600.0);
        assert!((fe - f).abs() < 40.0, "{fe}");
        let rel = orthonormalize(&mul(&ki, &mul(&he, &k)));
        assert!((rel[0][2] - r[0][2]).abs() < 0.01);
    }

    #[test]
    fn largest_rectangle() {
        #[rustfmt::skip]
        let m = [
            0, 1, 1, 0, 0,
            1, 1, 1, 1, 0,
            1, 1, 1, 1, 1,
            0, 1, 1, 1, 0,
        ].map(|v| v == 1);
        assert_eq!(largest_rect(&m, 5, 4), (1, 1, 3, 3));
    }

    #[test]
    fn mtb_finds_shift() {
        let (w, h) = (256usize, 192usize);
        // Nhiễu giá trị (không tuần hoàn), làm mượt bằng nội suy ô 8 px.
        let hash = |x: i32, y: i32| -> f32 {
            let mut v = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77);
            v ^= v >> 15;
            v = v.wrapping_mul(0x2C1B_3C6D);
            v ^= v >> 12;
            (v & 0xffff) as f32 / 65535.0
        };
        let scene = |x: i32, y: i32| -> f32 {
            let (gx, gy) = (x.div_euclid(8), y.div_euclid(8));
            let (fx, fy) = (x.rem_euclid(8) as f32 / 8.0, y.rem_euclid(8) as f32 / 8.0);
            let a = hash(gx, gy) + (hash(gx + 1, gy) - hash(gx, gy)) * fx;
            let b = hash(gx, gy + 1) + (hash(gx + 1, gy + 1) - hash(gx, gy + 1)) * fx;
            0.1 + 0.8 * (a + (b - a) * fy)
        };
        let a: Vec<f32> = (0..w * h).map(|i| scene((i % w) as i32, (i / w) as i32)).collect();
        // b(x + 5, y − 3) = a(x, y), và tối hơn (khác phơi sáng).
        let b: Vec<f32> = (0..w * h).map(|i| 0.5 * scene((i % w) as i32 - 5, (i / w) as i32 + 3)).collect();
        assert_eq!(mtb_shift(&a, &b, w, h), (5, -3));
    }

    #[test]
    fn wave_correction_levels_horizontal_sweep() {
        // Quét ngang nhưng cả hệ bị nghiêng 10° quanh trục nhìn.
        let tilt = rodrigues([0.0, 0.0, 10f64.to_radians()]);
        let mut rots: Vec<Mat3> = (0..4).map(|i| mul(&rodrigues([0.0, (i as f64 * 20.0).to_radians(), 0.0]), &tilt)).collect();
        wave_correct(&mut rots);
        // Trục x của các khung nằm ngang: thành phần y ≈ 0.
        for r in &rots {
            assert!(r[0][1].abs() < 1e-6, "{:?}", r[0]);
        }
    }
}
