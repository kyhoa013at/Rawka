//! Làm nét unsharp mask trên độ sáng (không đổi màu, không viền màu).
//!
//! Làm trên thang cảm nhận p = Y^(1/2.2) để vùng tối và vùng sáng được làm nét đều tay, rồi nhân
//! cả ba kênh với cùng một hệ số nên sắc độ giữ nguyên. Dùng ở hai chỗ:
//!   - làm nét "chụp" (thanh Độ nét): trên ảnh tuyến tính cảnh, trong `render::render_linear`,
//!     bán kính theo điểm ảnh gốc nên xem 100% và file xuất giống nhau;
//!   - làm nét đầu ra khi xuất (`export`): trên ảnh hiển thị đã thu nhỏ.

use crate::masks::LUMA_REC2020;
use crate::params::EditParams;
use rayon::prelude::*;

const GAMMA: f32 = 2.2;
/// Bán kính (theo điểm ảnh của mức đang xử lý) dưới mức này thì làm nét không còn thấy được.
const MIN_SIGMA: f32 = 0.2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sharpen {
    /// Hệ số khuếch chi tiết (0 = tắt).
    pub amount: f32,
    /// Độ lệch chuẩn của Gauss, theo điểm ảnh của ảnh được xử lý.
    pub sigma: f32,
    /// Che mép 0..1: 0 = làm nét mọi chỗ, 1 = chỉ ở cạnh rõ.
    pub masking: f32,
}

impl Sharpen {
    /// Làm nét chụp theo tham số, cho ảnh nguồn thu nhỏ `factor` lần so với ảnh gốc.
    /// `None` khi tắt hoặc khi bán kính quá nhỏ ở mức này để thấy được (ảnh xem trước vừa khung).
    pub fn from_params(p: &EditParams, factor: f64) -> Option<Self> {
        if p.sharpen <= 0.0 {
            return None;
        }
        let sigma = p.sharpen_radius / factor.max(1e-6) as f32;
        (sigma >= MIN_SIGMA).then_some(Sharpen {
            amount: p.sharpen / 100.0 * 1.5,
            sigma,
            masking: p.sharpen_masking / 100.0,
        })
    }

    /// Số điểm ảnh lân cận cần có quanh vùng cần làm nét.
    pub fn margin(&self) -> i32 {
        kernel_radius(self.sigma) as i32 + 2
    }
}

fn kernel_radius(sigma: f32) -> usize {
    (3.0 * sigma).ceil().max(1.0) as usize
}

fn gaussian_kernel(sigma: f32) -> Vec<f32> {
    let r = kernel_radius(sigma) as i32;
    let k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = k.iter().sum();
    k.into_iter().map(|v| v / sum).collect()
}

/// Làm mờ Gauss tách hai chiều, mép lặp lại điểm biên.
fn blur(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let k = gaussian_kernel(sigma);
    let r = k.len() / 2;
    let mut tmp = vec![0f32; w * h];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let s = &src[y * w..(y + 1) * w];
        for (x, o) in row.iter_mut().enumerate() {
            let mut acc = 0.0;
            for (i, kv) in k.iter().enumerate() {
                let xx = (x + i).saturating_sub(r).min(w - 1);
                acc += kv * s[xx];
            }
            *o = acc;
        }
    });
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (i, kv) in k.iter().enumerate() {
            let yy = (y + i).saturating_sub(r).min(h - 1);
            let s = &tmp[yy * w..(yy + 1) * w];
            for (o, v) in row.iter_mut().zip(s) {
                *o += kv * v;
            }
        }
    });
    out
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Làm nét tại chỗ ảnh RGB tuyến tính Rec.2020 xen kẽ, kích thước `w`×`h`.
pub fn apply(rgb: &mut [f32], w: usize, h: usize, s: &Sharpen) {
    if s.amount <= 0.0 || w < 3 || h < 3 {
        return;
    }
    assert_eq!(rgb.len(), w * h * 3, "kích thước ảnh không khớp");
    let luma: Vec<f32> = rgb
        .par_chunks(3)
        .map(|p| {
            let y = LUMA_REC2020[0] * p[0] + LUMA_REC2020[1] * p[1] + LUMA_REC2020[2] * p[2];
            y.max(0.0).powf(1.0 / GAMMA)
        })
        .collect();
    let blurred = blur(&luma, w, h, s.sigma);
    // Ngưỡng độ dốc (thang cảm nhận trên một điểm ảnh) để coi là cạnh khi che mép.
    let thr = 0.03 * s.masking;
    rgb.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        for (x, px) in row.chunks_mut(3).enumerate() {
            let i = y * w + x;
            let l = luma[i];
            if l <= 1e-4 {
                continue;
            }
            let mut weight = s.amount;
            if thr > 0.0 {
                let b = |xx: usize, yy: usize| blurred[yy * w + xx];
                let gx = (b((x + 1).min(w - 1), y) - b(x.saturating_sub(1), y)) * 0.5;
                let gy = (b(x, (y + 1).min(h - 1)) - b(x, y.saturating_sub(1))) * 0.5;
                weight *= smoothstep(0.25 * thr, thr, (gx * gx + gy * gy).sqrt());
            }
            if weight <= 0.0 {
                continue;
            }
            let l2 = (l + weight * (l - blurred[i])).max(0.0);
            // Cùng hệ số cho cả ba kênh: chỉ đổi độ sáng, giữ màu. Giới hạn để không nổ ở điểm
            // rất tối cạnh điểm rất sáng.
            let k = ((l2 / l).powf(GAMMA)).min(4.0);
            for c in px.iter_mut() {
                *c *= k;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(w: usize, h: usize) -> Vec<f32> {
        let mut v = Vec::with_capacity(w * h * 3);
        for _ in 0..h {
            for x in 0..w {
                let l = if x < w / 2 { 0.05 } else { 0.4 };
                v.extend_from_slice(&[l * 1.2, l, l * 0.7]);
            }
        }
        v
    }

    #[test]
    fn sharpening_raises_edge_contrast_and_keeps_flat_and_colour() {
        let (w, h) = (32, 8);
        let mut img = edge(w, h);
        let orig = img.clone();
        apply(&mut img, w, h, &Sharpen { amount: 1.0, sigma: 1.0, masking: 0.0 });
        let at = |v: &[f32], x: usize| v[(3 * w + x) * 3 + 1];
        // Ngay hai bên cạnh: tối hơn / sáng hơn (vọt lố của unsharp mask).
        assert!(at(&img, w / 2 - 1) < at(&orig, w / 2 - 1) * 0.95);
        assert!(at(&img, w / 2) > at(&orig, w / 2) * 1.05);
        // Xa cạnh: phẳng, không đổi.
        assert!((at(&img, 2) - at(&orig, 2)).abs() < 1e-5);
        assert!((at(&img, w - 3) - at(&orig, w - 3)).abs() < 1e-5);
        // Tỉ lệ kênh (màu) giữ nguyên.
        let i = (3 * w + w / 2) * 3;
        assert!((img[i] / img[i + 1] - 1.2).abs() < 1e-4 && (img[i + 2] / img[i + 1] - 0.7).abs() < 1e-4);
    }

    #[test]
    fn masking_skips_flat_noise() {
        let (w, h) = (24, 24);
        // Nhiễu nhỏ trên nền phẳng.
        let mut img: Vec<f32> = (0..w * h * 3).map(|i| 0.2 + ((i / 3 * 7919) % 13) as f32 * 0.0005).collect();
        let orig = img.clone();
        apply(&mut img, w, h, &Sharpen { amount: 1.5, sigma: 1.0, masking: 1.0 });
        let max = img.iter().zip(&orig).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(max < 1e-4, "{max}");
    }

    #[test]
    fn from_params_scales_radius_and_skips_tiny() {
        let p = EditParams { sharpen: 40.0, sharpen_radius: 1.0, ..Default::default() };
        assert_eq!(Sharpen::from_params(&p, 1.0).unwrap().sigma, 1.0);
        assert_eq!(Sharpen::from_params(&p, 2.0).unwrap().sigma, 0.5);
        assert!(Sharpen::from_params(&p, 8.0).is_none());
        assert!(Sharpen::from_params(&EditParams { sharpen: 0.0, ..p }, 1.0).is_none());
    }
}
