//! Kết xuất tuyến tính theo vùng: bù tối góc tay -> giảm nhiễu -> khử viền -> Dehaze/Clarity/Texture
//! -> làm nét -> sửa ống kính -> xoá vết -> hình học (xoay/cắt)
//! -> lấy mẫu.
//!
//! Mọi đường kết xuất (ảnh xem trước, vùng 100%, xuất file theo dải) đều đi qua
//! `render_linear`, chỉ khác mức phân giải nguồn và vùng đầu ra. Nhờ vậy xem 100% khớp với
//! file xuất từng điểm ảnh, còn tham số "develop" (cân trắng, tông, màu) áp dụng sau trên
//! GPU hoặc CPU.

use crate::defringe::{DefringeOp, Manual};
use crate::denoise::{self, NoiseSigma};
use crate::geometry::GeomMap;
use crate::heal::HealOp;
use crate::localcontrast::LocalContrast;
use crate::params::EditParams;
use crate::sharpen::Sharpen;
use crate::Result;
use rawka_sys::{has_lensfun, LinearImage, Metadata, Rect};
use rayon::prelude::*;

/// Một mức phân giải của ảnh nguồn.
pub struct Level<'a> {
    pub img: &'a LinearImage,
    /// Tỉ lệ kích thước gốc / kích thước mức này (1 = ảnh gốc).
    pub factor: f64,
    pub noise: NoiseSigma,
    /// Ánh sáng khí quyển của cả ảnh cho Dehaze (`localcontrast::estimate_airlight`); `None` = chưa
    /// ước lượng (bỏ qua Dehaze).
    pub airlight: Option<[f32; 3]>,
}

/// Vùng cần kết xuất, theo toạ độ đầu ra ở độ phân giải gốc.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    /// Góc trên-trái (đơn vị điểm ảnh gốc của ảnh đầu ra).
    pub x: f64,
    pub y: f64,
    /// Kích thước kết quả (điểm ảnh).
    pub out_w: u32,
    pub out_h: u32,
    /// Số điểm ảnh kết quả trên một điểm ảnh gốc (1 = 100%).
    pub scale: f64,
}

/// Cờ Lensfun theo tham số (0 = không sửa).
pub fn lens_flags(p: &EditParams) -> i32 {
    use rawka_sys::ffi::{RK_LENS_DISTORTION, RK_LENS_TCA, RK_LENS_VIGNETTING};
    if !p.lens_correction || !has_lensfun() {
        return 0;
    }
    let mut f = 0;
    if p.lens_distortion {
        f |= RK_LENS_DISTORTION;
    }
    if p.lens_tca {
        f |= RK_LENS_TCA;
    }
    if p.lens_vignetting {
        f |= RK_LENS_VIGNETTING;
    }
    f
}

fn crop_window(img: &LinearImage, r: Rect) -> Vec<f32> {
    let w = img.width as usize;
    let mut out = Vec::with_capacity(r.w as usize * r.h as usize * 3);
    for y in r.y..r.y + r.h {
        let start = (y as usize * w + r.x as usize) * 3;
        out.extend_from_slice(&img.data[start..start + r.w as usize * 3]);
    }
    out
}

fn clamp_rect(r: Rect, w: u32, h: u32) -> Rect {
    let x0 = r.x.clamp(0, w as i32 - 1);
    let y0 = r.y.clamp(0, h as i32 - 1);
    let x1 = (r.x + r.w).clamp(x0 + 1, w as i32);
    let y1 = (r.y + r.h).clamp(y0 + 1, h as i32);
    Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
}

fn expand(r: Rect, m: i32) -> Rect {
    Rect { x: r.x - m, y: r.y - m, w: r.w + 2 * m, h: r.h + 2 * m }
}

#[inline]
fn bilinear(buf: &[f32], w: usize, h: usize, x: f64, y: f64, out: &mut [f32; 3]) {
    let x = x.clamp(0.0, (w - 1) as f64);
    let y = y.clamp(0.0, (h - 1) as f64);
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
    let (i00, i10, i01, i11) = ((y0 * w + x0) * 3, (y0 * w + x1) * 3, (y1 * w + x0) * 3, (y1 * w + x1) * 3);
    for c in 0..3 {
        let a = buf[i00 + c] + (buf[i10 + c] - buf[i00 + c]) * fx;
        let b = buf[i01 + c] + (buf[i11 + c] - buf[i01 + c]) * fx;
        out[c] += a + (b - a) * fy;
    }
}

/// Kết xuất vùng `region` ra ảnh tuyến tính Rec.2020 (chưa "develop").
///
/// `full_w`/`full_h` là kích thước ảnh gốc (để tính hình học), `level` là mức phân giải dùng
/// làm nguồn (ảnh gốc hoặc ảnh xem trước thu nhỏ).
pub fn render_linear(
    level: &Level,
    full_w: u32,
    full_h: u32,
    meta: &Metadata,
    p: &EditParams,
    region: Region,
) -> Result<LinearImage> {
    let (lw, lh) = (level.img.width, level.img.height);
    let gm = GeomMap::new(full_w, full_h, &p.geometry);
    let f = level.factor;
    let (ow, oh) = (region.out_w.max(1), region.out_h.max(1));

    // Vùng cần trong không gian ảnh đã sửa ống kính (= toạ độ mức nguồn).
    let u1 = region.x + ow as f64 / region.scale;
    let v1 = region.y + oh as f64 / region.scale;
    let (mut bx0, mut by0, mut bx1, mut by1) = gm.source_bounds(region.x, region.y, u1, v1);
    let manual = Manual::new(&p.lens_manual, full_w, full_h);
    if let Some(m) = manual.filter(|m| m.has_distortion()) {
        // Ảnh của hình chữ nhật qua phép chỉnh méo (xuyên tâm, liên tục) bị bao bởi ảnh của biên.
        let (x0, y0, x1, y1) = (bx0, by0, bx1, by1);
        let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for k in 0..=32 {
            let t = k as f64 / 32.0;
            for (x, y) in
                [(x0 + t * (x1 - x0), y0), (x0 + t * (x1 - x0), y1), (x0, y0 + t * (y1 - y0)), (x1, y0 + t * (y1 - y0))]
            {
                let (sx, sy) = m.undistort(x, y);
                b = (b.0.min(sx), b.1.min(sy), b.2.max(sx), b.3.max(sy));
            }
        }
        (bx0, by0, bx1, by1) = b;
    }
    let mut bbox = clamp_rect(
        Rect {
            x: (bx0 / f).floor() as i32 - 2,
            y: (by0 / f).floor() as i32 - 2,
            w: ((bx1 - bx0) / f).ceil() as i32 + 5,
            h: ((by1 - by0) / f).ceil() as i32 + 5,
        },
        lw,
        lh,
    );
    // Xoá vết: vùng đọc phải đủ đĩa nguồn/đích của mọi vết chạm vào vùng.
    let heal = HealOp::from_params(p, full_w, full_h, f);
    if let Some(hop) = &heal {
        bbox = clamp_rect(hop.expand_bounds(bbox), lw, lh);
    }

    // Cửa sổ ảnh nguồn cần đọc.
    let flags = lens_flags(p);
    let mut lens_win = None;
    if flags != 0 {
        lens_win = rawka_sys::lens_source_window(meta, flags, lw, lh, bbox)?;
    }
    let nr = p.nr_luma > 0.0 || p.nr_chroma > 0.0;
    let sharp = Sharpen::from_params(p, f);
    let local = LocalContrast::from_params(p, f, full_w.max(full_h), level.airlight);
    let fringe = DefringeOp::from_params(p, f);
    let margin = if nr { denoise::MARGIN } else { 0 }
        + sharp.map_or(0, |s| s.margin())
        + local.map_or(0, |l| l.margin())
        + fringe.map_or(0, |d| d.margin());
    let win = lens_win.unwrap_or(bbox);
    let win = if margin > 0 { clamp_rect(expand(win, margin), lw, lh) } else { win };
    let mut buf = crop_window(level.img, win);
    if let Some(m) = &manual {
        m.vignette(&mut buf, win.w as usize, win.x, win.y, f);
    }
    if nr {
        denoise::denoise(&mut buf, win.w as usize, win.h as usize, level.noise, p.nr_luma, p.nr_chroma);
    }
    if let Some(d) = &fringe {
        crate::defringe::apply(&mut buf, win.w as usize, win.h as usize, d);
    }
    if let Some(l) = &local {
        crate::localcontrast::apply(&mut buf, win.w as usize, win.h as usize, l);
    }
    if let Some(s) = &sharp {
        crate::sharpen::apply(&mut buf, win.w as usize, win.h as usize, s);
    }

    // Ảnh đã sửa ống kính trên vùng bbox (hoặc chính cửa sổ khi không sửa).
    let (mut base, origin) = match lens_win {
        Some(_) => match rawka_sys::lens_correct_region(&buf, win, lw, lh, meta, flags, bbox)? {
            Some(v) => (v, bbox),
            None => (buf, win),
        },
        None => (buf, win),
    };
    let (bw, bh) = (origin.w as usize, origin.h as usize);
    if let Some(hop) = &heal {
        hop.apply(&mut base, bw, bh, origin.x, origin.y, lw, lh);
    }

    // Lấy mẫu hình học. Thu nhỏ (ít hơn một điểm đầu ra cho mỗi điểm nguồn) thì siêu lấy mẫu 2×2.
    let density = region.scale * f; // điểm đầu ra trên một điểm nguồn
    let ss = if density < 0.75 { 2 } else { 1 };
    let inv = 1.0 / (ss * ss) as f32;
    let mut data = vec![0f32; ow as usize * oh as usize * 3];
    data.par_chunks_mut(ow as usize * 3).enumerate().for_each(|(j, row)| {
        for i in 0..ow as usize {
            let mut acc = [0f32; 3];
            for sy in 0..ss {
                for sx in 0..ss {
                    let u = region.x + (i as f64 + (sx as f64 + 0.5) / ss as f64) / region.scale;
                    let v = region.y + (j as f64 + (sy as f64 + 0.5) / ss as f64) / region.scale;
                    let (x, y) = gm.to_source(u, v);
                    let (x, y) = match &manual {
                        Some(m) => m.undistort(x, y),
                        None => (x, y),
                    };
                    // Ngoài ảnh (góc trống khi xoay tinh, thấy trong chế độ cắt): để đen.
                    if x < -0.5 || y < -0.5 || x > full_w as f64 + 0.5 || y > full_h as f64 + 0.5 {
                        continue;
                    }
                    bilinear(&base, bw, bh, x / f - 0.5 - origin.x as f64, y / f - 0.5 - origin.y as f64, &mut acc);
                }
            }
            row[i * 3..i * 3 + 3].copy_from_slice(&acc.map(|v| v * inv));
        }
    });
    Ok(LinearImage { width: ow, height: oh, data })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{CropRect, Geometry};

    fn gradient(w: u32, h: u32) -> LinearImage {
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(&[x as f32, y as f32, 1.0]);
            }
        }
        LinearImage { width: w, height: h, data }
    }

    fn params(g: Geometry) -> EditParams {
        EditParams { geometry: g, nr_luma: 0.0, nr_chroma: 0.0, sharpen: 0.0, ..Default::default() }
    }

    #[test]
    fn identity_region_copies_pixels() {
        let img = gradient(40, 30);
        let lvl = Level { img: &img, factor: 1.0, noise: [0.0; 3], airlight: None };
        let r = Region { x: 5.0, y: 7.0, out_w: 10, out_h: 4, scale: 1.0 };
        let out = render_linear(&lvl, 40, 30, &Metadata::default(), &params(Geometry::default()), r).unwrap();
        assert_eq!((out.width, out.height), (10, 4));
        assert_eq!(&out.data[0..3], &[5.0, 7.0, 1.0]);
        assert_eq!(&out.data[(3 * 10 + 9) * 3..(3 * 10 + 9) * 3 + 2], &[14.0, 10.0]);
    }

    #[test]
    fn crop_on_downscaled_level_matches_full() {
        // Mức thu nhỏ 2 lần: điểm ảnh (i) của mức chứa trung bình 2 điểm gốc -> giá trị 2i+0.5.
        let full = gradient(40, 30);
        let half = crate::downscale(&full, 20);
        assert_eq!(half.width, 20);
        let g = Geometry { crop: CropRect { x: 0.5, y: 0.0, w: 0.5, h: 1.0 }, ..Default::default() };
        let lvl = Level { img: &half, factor: 2.0, noise: [0.0; 3], airlight: None };
        let r = Region { x: 0.0, y: 0.0, out_w: 10, out_h: 15, scale: 0.5 };
        let out = render_linear(&lvl, 40, 30, &Metadata::default(), &params(g), r).unwrap();
        // Điểm đầu ra đầu tiên phủ x gốc 20..22 -> trung bình 20.5.
        assert!((out.data[0] - 20.5).abs() < 1e-4, "{}", out.data[0]);
    }

    #[test]
    fn sharpened_region_matches_full_render() {
        // Ảnh có cạnh và chi tiết: vùng con kết xuất riêng phải trùng với phần tương ứng của ảnh
        // kết xuất toàn bộ (lề quanh vùng đủ cho làm nét).
        let (w, h) = (60u32, 40u32);
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let v = 0.05 + 0.3 * (((x / 5 + y / 7) % 2) as f32) + 0.01 * ((x * 31 + y * 17) % 7) as f32;
                data.extend_from_slice(&[v, v * 0.9, v * 0.8]);
            }
        }
        let img = LinearImage { width: w, height: h, data };
        let lvl = Level { img: &img, factor: 1.0, noise: [0.0; 3], airlight: None };
        let p = EditParams { sharpen: 100.0, sharpen_radius: 1.5, ..params(Geometry::default()) };
        let full = render_linear(
            &lvl,
            w,
            h,
            &Metadata::default(),
            &p,
            Region { x: 0.0, y: 0.0, out_w: w, out_h: h, scale: 1.0 },
        )
        .unwrap();
        let sub = render_linear(
            &lvl,
            w,
            h,
            &Metadata::default(),
            &p,
            Region { x: 20.0, y: 10.0, out_w: 15, out_h: 12, scale: 1.0 },
        )
        .unwrap();
        for j in 0..12usize {
            for i in 0..15usize {
                let a = &sub.data[(j * 15 + i) * 3..][..3];
                let b = &full.data[((j + 10) * w as usize + i + 20) * 3..][..3];
                assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5), "({i},{j}) {a:?} {b:?}");
            }
        }
        let plain = render_linear(
            &lvl,
            w,
            h,
            &Metadata::default(),
            &params(Geometry::default()),
            Region { x: 0.0, y: 0.0, out_w: w, out_h: h, scale: 1.0 },
        )
        .unwrap();
        assert!(plain.data.iter().zip(&full.data).any(|(a, b)| (a - b).abs() > 0.01));
    }

    #[test]
    fn local_contrast_region_matches_full_render() {
        let (w, h) = (900u32, 600u32);
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let v = 0.3 + 0.2 * (((x / 4 + y / 6) % 2) as f32) + 0.1 * (x as f32 / w as f32);
                data.extend_from_slice(&[v * 1.1, v, v * 0.9]);
            }
        }
        let img = LinearImage { width: w, height: h, data };
        let air = crate::localcontrast::estimate_airlight(&img);
        let lvl = Level { img: &img, factor: 1.0, noise: [0.0; 3], airlight: Some(air) };
        // Cạnh dài giả định lớn để bán kính Clarity/Dehaze đáng kể so với ảnh thử.
        let p = EditParams { texture: 60.0, clarity: 70.0, dehaze: 50.0, ..params(Geometry::default()) };
        let full = render_linear(
            &lvl,
            w,
            h,
            &Metadata::default(),
            &p,
            Region { x: 0.0, y: 0.0, out_w: w, out_h: h, scale: 1.0 },
        )
        .unwrap();
        let sub = render_linear(
            &lvl,
            w,
            h,
            &Metadata::default(),
            &p,
            Region { x: 400.0, y: 250.0, out_w: 20, out_h: 16, scale: 1.0 },
        )
        .unwrap();
        for j in 0..16usize {
            for i in 0..20usize {
                let a = &sub.data[(j * 20 + i) * 3..][..3];
                let b = &full.data[((j + 250) * w as usize + i + 400) * 3..][..3];
                assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4), "({i},{j}) {a:?} {b:?}");
            }
        }
    }

    #[test]
    fn rotate90_region() {
        let img = gradient(40, 30);
        let lvl = Level { img: &img, factor: 1.0, noise: [0.0; 3], airlight: None };
        let g = Geometry { rotate90: 1, ..Default::default() };
        let r = Region { x: 0.0, y: 0.0, out_w: 30, out_h: 40, scale: 1.0 };
        let out = render_linear(&lvl, 40, 30, &Metadata::default(), &params(g), r).unwrap();
        // Góc trên-trái đầu ra = điểm (0, 29) của nguồn.
        assert_eq!(&out.data[0..2], &[0.0, 29.0]);
    }

    #[test]
    fn spots_region_matches_full_render() {
        use crate::params::{Spot, SpotMode};
        let (w, h) = (120u32, 80u32);
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let v = 0.1 + 0.3 * x as f32 / w as f32 + 0.02 * ((x * 7 + y * 3) % 5) as f32;
                data.extend_from_slice(&[v, v * 0.9, v * 0.7]);
            }
        }
        let img = LinearImage { width: w, height: h, data };
        let lvl = Level { img: &img, factor: 1.0, noise: [0.0; 3], airlight: None };
        let spot = |x, y, sx, sy, mode| Spot { x, y, sx, sy, radius: 0.06, feather: 40.0, opacity: 100.0, mode };
        let p = EditParams {
            spots: vec![spot(0.5, 0.5, 0.15, 0.3, SpotMode::Heal), spot(0.15, 0.3, 0.85, 0.7, SpotMode::Clone)],
            ..params(Geometry { angle: 2.0, ..Default::default() })
        };
        let render = |r| render_linear(&lvl, w, h, &Metadata::default(), &p, r).unwrap();
        let full = render(Region { x: 0.0, y: 0.0, out_w: w, out_h: h, scale: 1.0 });
        let sub = render(Region { x: 52.0, y: 34.0, out_w: 16, out_h: 12, scale: 1.0 });
        for j in 0..12usize {
            for i in 0..16usize {
                let a = &sub.data[(j * 16 + i) * 3..][..3];
                let b = &full.data[((j + 34) * w as usize + i + 52) * 3..][..3];
                assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5), "({i},{j}) {a:?} {b:?}");
            }
        }
    }
}
