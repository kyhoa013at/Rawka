//! Texture, Clarity, Dehaze: chỉnh tương phản cục bộ trên ảnh tuyến tính cảnh (trong
//! `render::render_linear`, trước làm nét).
//!
//! - **Dehaze** (dark channel prior, He et al. 2009): kênh tối d = min_c(I_c / A_c) lấy min theo
//!   cửa sổ, làm mượt bằng lọc dẫn hướng theo độ sáng, độ truyền t = 1 − ω·d, rồi
//!   J = (I − A)/t + A. "Ánh sáng khí quyển" A ước lượng **một lần** trên toàn ảnh
//!   (`estimate_airlight`) để xem trước, xem 100% và file xuất giống nhau. Âm = trộn thêm A.
//! - **Clarity**: trên log2 độ sáng, tách lớp nền bằng lọc dẫn hướng (giữ cạnh nên không quầng),
//!   khuếch / giảm phần chi tiết thang lớn (~0,6% cạnh dài ảnh).
//! - **Texture**: dải tần giữa (Gauss ~1 px trừ Gauss ~3,5 px theo ảnh gốc) của log2 độ sáng,
//!   có giới hạn mềm để không làm nổi cạnh mạnh.
//!
//! Clarity và Texture chỉ đổi độ sáng (nhân cả ba kênh cùng hệ số), giữ sắc độ.
//! Bán kính tính theo điểm ảnh gốc rồi chia cho hệ số thu nhỏ của mức nguồn.

use crate::filters;
use crate::masks::LUMA_REC2020;
use crate::params::EditParams;
use rawka_sys::LinearImage;
use rayon::prelude::*;

/// Mức sàn khi lấy log độ sáng (≈ -14 EV dưới điểm trắng cảm biến).
const LOG_FLOOR: f32 = 1.0 / 16384.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalContrast {
    /// -1..1
    pub texture: f32,
    pub clarity: f32,
    pub dehaze: f32,
    /// Ánh sáng khí quyển (Rec.2020 tuyến tính cảnh).
    pub airlight: [f32; 3],
    // Bán kính theo điểm ảnh của mức đang xử lý.
    clarity_r: usize,
    texture_s1: f32,
    texture_s2: f32,
    dehaze_r: usize,
    dehaze_g: usize,
}

impl LocalContrast {
    /// `factor`: kích thước gốc / kích thước mức nguồn; `long_edge`: cạnh dài ảnh gốc.
    pub fn from_params(p: &EditParams, factor: f64, long_edge: u32, airlight: Option<[f32; 3]>) -> Option<Self> {
        let (t, c) = (p.texture / 100.0, p.clarity / 100.0);
        let d = if airlight.is_some() { p.dehaze / 100.0 } else { 0.0 };
        if t == 0.0 && c == 0.0 && d == 0.0 {
            return None;
        }
        let f = factor.max(1e-6);
        let long = long_edge.max(1) as f64;
        let px = |full: f64| full / f;
        Some(LocalContrast {
            texture: t,
            clarity: c,
            dehaze: d,
            airlight: airlight.unwrap_or([1.0; 3]),
            clarity_r: px(0.006 * long).round().max(1.0) as usize,
            texture_s1: px(1.0) as f32,
            texture_s2: px(3.5) as f32,
            dehaze_r: px(0.003 * long).round().max(1.0) as usize,
            dehaze_g: px(0.009 * long).round().max(2.0) as usize,
        })
    }

    /// Số điểm ảnh lân cận cần quanh vùng xử lý.
    pub fn margin(&self) -> i32 {
        let mut m = 2usize;
        if self.dehaze != 0.0 {
            m += self.dehaze_r + 2 * self.dehaze_g;
        }
        if self.clarity != 0.0 {
            m += 2 * self.clarity_r;
        }
        if self.texture != 0.0 {
            m += filters::gauss_support(self.texture_s2) + 1;
        }
        m as i32
    }
}

#[inline]
fn luma(p: &[f32]) -> f32 {
    LUMA_REC2020[0] * p[0] + LUMA_REC2020[1] * p[1] + LUMA_REC2020[2] * p[2]
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Ước lượng ánh sáng khí quyển trên toàn ảnh: trung bình màu của 0,1% điểm có kênh tối sáng
/// nhất (ảnh thu nhỏ ≤ 1024 px, cửa sổ 15 px).
pub fn estimate_airlight(full: &LinearImage) -> [f32; 3] {
    let small = crate::downscale(full, 1024);
    let (w, h) = (small.width as usize, small.height as usize);
    if w == 0 || h == 0 {
        return [1.0; 3];
    }
    let mins: Vec<f32> = small.data.par_chunks(3).map(|p| p[0].min(p[1]).min(p[2]).max(0.0)).collect();
    let dark = filters::min_filter(&mins, w, h, 7);
    let mut idx: Vec<usize> = (0..w * h).collect();
    let n = ((w * h) / 1000).max(1);
    idx.select_nth_unstable_by(n - 1, |a, b| dark[*b].total_cmp(&dark[*a]));
    let mut acc = [0f64; 3];
    for &i in &idx[..n] {
        for c in 0..3 {
            acc[c] += small.data[i * 3 + c].max(0.0) as f64;
        }
    }
    let a = acc.map(|v| (v / n as f64) as f32);
    let m = a.iter().cloned().fold(0.0, f32::max);
    if m <= 1e-6 {
        return [1.0; 3];
    }
    // Không để một kênh gần 0 (chia cho A).
    a.map(|v| v.max(0.05 * m))
}

/// Áp Dehaze, Clarity, Texture tại chỗ trên ảnh RGB tuyến tính xen kẽ `w`×`h`.
pub fn apply(rgb: &mut [f32], w: usize, h: usize, lc: &LocalContrast) {
    if w < 2 || h < 2 {
        return;
    }
    if lc.dehaze != 0.0 {
        dehaze(rgb, w, h, lc);
    }
    if lc.clarity == 0.0 && lc.texture == 0.0 {
        return;
    }
    let l: Vec<f32> = rgb.par_chunks(3).map(|p| (luma(p).max(0.0) + LOG_FLOOR).log2()).collect();
    let mut delta = vec![0f32; w * h];
    if lc.clarity != 0.0 {
        // eps theo đơn vị EV²: cạnh chênh hơn ~0,5 EV được giữ (không quầng).
        let base = filters::guided(&l, &l, w, h, lc.clarity_r, 0.25);
        let k = if lc.clarity > 0.0 { 0.8 * lc.clarity } else { 0.7 * lc.clarity };
        delta.par_iter_mut().enumerate().for_each(|(i, d)| {
            let detail = l[i] - base[i];
            // Vùng rất tối (nhiễu) không khuếch.
            let wgt = if k > 0.0 { smoothstep(-13.0, -9.0, l[i]) } else { 1.0 };
            *d += k * wgt * detail;
        });
    }
    if lc.texture != 0.0 {
        let fine = if lc.texture_s1 >= 1.2 { filters::gauss(&l, w, h, lc.texture_s1) } else { l.clone() };
        let coarse = filters::gauss(&l, w, h, lc.texture_s2.max(0.7));
        let k = if lc.texture > 0.0 { 1.2 * lc.texture } else { 0.9 * lc.texture };
        delta.par_iter_mut().enumerate().for_each(|(i, d)| {
            let band = fine[i] - coarse[i];
            // Giới hạn mềm: chi tiết lớn (cạnh mạnh) gần như không bị khuếch thêm.
            let band = band / (1.0 + (band / 0.35).abs());
            let wgt = if k > 0.0 { smoothstep(-13.0, -9.0, l[i]) } else { 1.0 };
            *d += k * wgt * band;
        });
    }
    rgb.par_chunks_mut(3).zip(delta.par_iter()).for_each(|(p, d)| {
        if *d != 0.0 {
            let g = d.clamp(-4.0, 4.0).exp2();
            for c in p.iter_mut() {
                *c *= g;
            }
        }
    });
}

fn dehaze(rgb: &mut [f32], w: usize, h: usize, lc: &LocalContrast) {
    let a = lc.airlight;
    let inv = a.map(|v| 1.0 / v);
    let mins: Vec<f32> =
        rgb.par_chunks(3).map(|p| (p[0] * inv[0]).min(p[1] * inv[1]).min(p[2] * inv[2]).max(0.0)).collect();
    let dark = filters::min_filter(&mins, w, h, lc.dehaze_r);
    drop(mins);
    let guide: Vec<f32> = rgb.par_chunks(3).map(|p| luma(p).max(0.0).powf(1.0 / 2.2)).collect();
    let dark = filters::guided(&guide, &dark, w, h, lc.dehaze_g, 1e-3);
    let s = lc.dehaze;
    rgb.par_chunks_mut(3).zip(dark.par_iter()).for_each(|(p, d)| {
        let d = d.clamp(0.0, 1.0);
        if s > 0.0 {
            let t = (1.0 - 0.92 * s * d).max(0.12);
            for c in 0..3 {
                p[c] = ((p[c] - a[c]) / t + a[c]).max(0.0);
            }
        } else {
            let k = -s * (0.15 + 0.6 * d);
            for c in 0..3 {
                p[c] += (a[c] - p[c]) * k;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hazy(w: usize, h: usize) -> Vec<f32> {
        // Cảnh: sọc tối/sáng xen kẽ, phủ sương (trộn với A = 0.8 xám).
        let mut v = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                let j = if (x / 8 + y / 8) % 2 == 0 { [0.05, 0.08, 0.03] } else { [0.3, 0.25, 0.2] };
                let t = 0.4;
                for c in 0..3 {
                    v.push(j[c] * t + 0.8 * (1.0 - t));
                }
            }
        }
        v
    }

    fn contrast(v: &[f32], w: usize) -> f32 {
        // Chênh độ sáng giữa hai ô kề nhau ở giữa ảnh.
        let at = |x: usize, y: usize| luma(&v[(y * w + x) * 3..]);
        (at(20, 20) - at(28, 20)).abs()
    }

    #[test]
    fn dehaze_restores_contrast_and_negative_adds_haze() {
        let (w, h) = (64, 48);
        let base = hazy(w, h);
        let img = LinearImage { width: w as u32, height: h as u32, data: base.clone() };
        let a = estimate_airlight(&img);
        assert!(a.iter().all(|v| (*v - 0.68).abs() < 0.15), "{a:?}");
        let p = EditParams { dehaze: 80.0, ..Default::default() };
        let lc = LocalContrast::from_params(&p, 1.0, 64, Some(a)).unwrap();
        let mut out = base.clone();
        apply(&mut out, w, h, &lc);
        assert!(contrast(&out, w) > contrast(&base, w) * 1.5, "{} {}", contrast(&out, w), contrast(&base, w));
        let p = EditParams { dehaze: -80.0, ..Default::default() };
        let lc = LocalContrast::from_params(&p, 1.0, 64, Some(a)).unwrap();
        let mut out = base.clone();
        apply(&mut out, w, h, &lc);
        assert!(contrast(&out, w) < contrast(&base, w) * 0.9);
    }

    #[test]
    fn clarity_and_texture_change_local_contrast_keep_colour() {
        let (w, h) = (96, 64);
        let mut base = Vec::new();
        for y in 0..h {
            for x in 0..w {
                // Chi tiết vừa (chu kỳ 6 px) trên nền chuyển dần.
                let v = 0.05 + 0.15 * x as f32 / w as f32 + 0.03 * (((x / 3 + y / 3) % 2) as f32);
                base.extend_from_slice(&[v * 1.1, v, v * 0.8]);
            }
        }
        // Năng lượng chi tiết: log độ sáng trừ bản làm mờ của nó.
        let var = |v: &[f32]| {
            let ls: Vec<f32> = v.chunks(3).map(|p| luma(p).log2()).collect();
            let b = filters::gauss(&ls, w, h, 6.0);
            ls.iter().zip(&b).map(|(l, m)| (l - m).powi(2)).sum::<f32>()
        };
        for (key, sign) in [("texture", 1.0), ("texture", -1.0), ("clarity", 1.0)] {
            let mut p = EditParams::default();
            if key == "texture" {
                p.texture = 80.0 * sign;
            } else {
                p.clarity = 80.0 * sign;
            }
            let lc = LocalContrast::from_params(&p, 1.0, 1000, None).unwrap();
            let mut out = base.clone();
            apply(&mut out, w, h, &lc);
            if sign > 0.0 {
                assert!(var(&out) > var(&base) * 1.02, "{key}");
            } else {
                assert!(var(&out) < var(&base) * 0.98, "{key}");
            }
            let i = (30 * w + 40) * 3;
            assert!((out[i] / out[i + 1] - 1.1).abs() < 1e-4 && (out[i + 2] / out[i + 1] - 0.8).abs() < 1e-4);
        }
        assert!(LocalContrast::from_params(&EditParams::default(), 1.0, 1000, None).is_none());
        // Dehaze không có A (chưa ước lượng) thì bỏ qua.
        let p = EditParams { dehaze: 50.0, ..Default::default() };
        assert!(LocalContrast::from_params(&p, 1.0, 1000, None).is_none());
    }
}
