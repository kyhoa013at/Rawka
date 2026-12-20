//! Khử viền tím / viền lục (quang sai màu dọc) và chỉnh ống kính bằng tay (tối góc, méo hình).
//!
//! Khử viền: trên ảnh tuyến tính cảnh (trước sửa ống kính theo hồ sơ), điểm gần cạnh tương phản
//! cao (độ dốc độ sáng lớn trong bán kính vài điểm ảnh gốc) có sắc độ Oklch nằm trong dải chọn thì
//! bị giảm độ đậm, giữ độ sáng. Vùng xa cạnh (hoa tím, lá xanh) không bị đụng tới.

use crate::filters;
use crate::masks::LUMA_REC2020;
use crate::params::{Defringe, EditParams, LensManual};
use crate::pipeline::{invert, mul, OKLAB_M1_SRGB, OKLAB_M2, REC2020_TO_SRGB};
use rayon::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DefringeOp {
    pub d: Defringe,
    /// Bán kính tìm cạnh theo điểm ảnh của mức đang xử lý.
    radius: usize,
}

impl DefringeOp {
    pub fn from_params(p: &EditParams, factor: f64) -> Option<Self> {
        let d = p.defringe;
        if d.purple_amount <= 0.0 && d.green_amount <= 0.0 {
            return None;
        }
        Some(DefringeOp { d, radius: (4.0 / factor.max(1e-6)).round().max(1.0) as usize })
    }

    pub fn margin(&self) -> i32 {
        self.radius as i32 + 3
    }
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Trọng số 0..1 của sắc độ `h` trong dải [lo, hi] (độ), mép mềm 12°.
#[inline]
fn band(h: f32, lo: f32, hi: f32) -> f32 {
    const SOFT: f32 = 12.0;
    let inside = |h: f32| smoothstep(lo - SOFT, lo, h) * (1.0 - smoothstep(hi, hi + SOFT, h));
    inside(h).max(inside(h + 360.0)).max(inside(h - 360.0))
}

fn mat32(m: &crate::pipeline::Mat3) -> [[f32; 3]; 3] {
    m.map(|r| r.map(|v| v as f32))
}

#[inline]
fn mv(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

/// Khử viền tại chỗ trên ảnh RGB tuyến tính `w`×`h`.
pub fn apply(rgb: &mut [f32], w: usize, h: usize, op: &DefringeOp) {
    if w < 3 || h < 3 {
        return;
    }
    let l: Vec<f32> = rgb
        .par_chunks(3)
        .map(|p| (LUMA_REC2020[0] * p[0] + LUMA_REC2020[1] * p[1] + LUMA_REC2020[2] * p[2]).max(0.0).powf(1.0 / 2.2))
        .collect();
    // Độ dốc (âm để dùng lọc min làm lọc max).
    let neg_grad: Vec<f32> = (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let gx = l[y * w + (x + 1).min(w - 1)] - l[y * w + x.saturating_sub(1)];
            let gy = l[(y + 1).min(h - 1) * w + x] - l[y.saturating_sub(1) * w + x];
            -(gx * gx + gy * gy).sqrt() * 0.5
        })
        .collect();
    let edge = filters::min_filter(&neg_grad, w, h, op.radius);
    let m1 = mat32(&mul(&OKLAB_M1_SRGB, &REC2020_TO_SRGB));
    let m1i = mat32(&invert(&mul(&OKLAB_M1_SRGB, &REC2020_TO_SRGB)));
    let m2 = mat32(&OKLAB_M2);
    let m2i = mat32(&invert(&OKLAB_M2));
    let d = op.d;
    rgb.par_chunks_mut(3).zip(edge.par_iter()).for_each(|(p, e)| {
        let we = smoothstep(0.03, 0.12, -e);
        if we <= 0.0 {
            return;
        }
        let lms = mv(&m1, [p[0], p[1], p[2]]).map(|v| v.max(0.0).cbrt());
        let lab = mv(&m2, lms);
        if lab[0] <= 1e-4 {
            return;
        }
        let c = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
        // Độ đậm tương đối theo độ sáng: viền tối và sáng đều bắt được.
        let wc = smoothstep(0.02, 0.08, c / lab[0]);
        if wc <= 0.0 {
            return;
        }
        let mut hue = lab[2].atan2(lab[1]).to_degrees();
        if hue < 0.0 {
            hue += 360.0;
        }
        let k = d.purple_amount / 100.0 * band(hue, d.purple_hue_lo, d.purple_hue_hi)
            + d.green_amount / 100.0 * band(hue, d.green_hue_lo, d.green_hue_hi);
        let r = (k.min(1.0) * we * wc).clamp(0.0, 1.0);
        if r <= 0.0 {
            return;
        }
        let lab2 = [lab[0], lab[1] * (1.0 - r), lab[2] * (1.0 - r)];
        let out = mv(&m1i, mv(&m2i, lab2).map(|v| v * v * v));
        p.copy_from_slice(&out.map(|v| v.max(0.0)));
    });
}

/// Chỉnh ống kính bằng tay, đã biên dịch cho ảnh gốc `full_w`×`full_h`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Manual {
    cx: f64,
    cy: f64,
    /// 1 / bán kính chuẩn (nửa đường chéo).
    inv_r: f64,
    /// Hệ số méo k: nguồn = tâm + (đích − tâm)·(1 − k·r²).
    k: f64,
    /// EV ở góc ảnh.
    vig_ev: f32,
    vig_start: f32,
}

impl Manual {
    pub fn new(m: &LensManual, full_w: u32, full_h: u32) -> Option<Self> {
        if m.distortion == 0.0 && m.vignetting == 0.0 {
            return None;
        }
        let (w, h) = (full_w as f64, full_h as f64);
        Some(Manual {
            cx: w / 2.0,
            cy: h / 2.0,
            inv_r: 2.0 / (w * w + h * h).sqrt(),
            k: m.distortion as f64 / 100.0 * 0.12,
            vig_ev: m.vignetting / 100.0 * 1.5,
            vig_start: 0.9 * m.vignetting_midpoint / 100.0,
        })
    }

    pub fn has_distortion(&self) -> bool {
        self.k != 0.0
    }

    /// Toạ độ ảnh gốc đã chỉnh méo -> toạ độ ảnh trước chỉnh (để lấy mẫu).
    #[inline]
    pub fn undistort(&self, x: f64, y: f64) -> (f64, f64) {
        if self.k == 0.0 {
            return (x, y);
        }
        let (dx, dy) = (x - self.cx, y - self.cy);
        let r2 = (dx * dx + dy * dy) * self.inv_r * self.inv_r;
        let s = 1.0 - self.k * r2;
        (self.cx + dx * s, self.cy + dy * s)
    }

    /// Bù tối góc tại chỗ cho cửa sổ ảnh: điểm (i, j) của cửa sổ ở toạ độ gốc
    /// ((x0 + i + 0.5)·f, (y0 + j + 0.5)·f).
    pub fn vignette(&self, rgb: &mut [f32], w: usize, x0: i32, y0: i32, f: f64) {
        if self.vig_ev == 0.0 {
            return;
        }
        rgb.par_chunks_mut(w * 3).enumerate().for_each(|(j, row)| {
            let y = (y0 as f64 + j as f64 + 0.5) * f;
            for (i, p) in row.chunks_mut(3).enumerate() {
                let x = (x0 as f64 + i as f64 + 0.5) * f;
                let (dx, dy) = (x - self.cx, y - self.cy);
                let r = ((dx * dx + dy * dy).sqrt() * self.inv_r) as f32;
                let t = smoothstep(self.vig_start, 1.0, r);
                if t > 0.0 {
                    let g = (self.vig_ev * t * t).exp2();
                    for c in p.iter_mut() {
                        *c *= g;
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_purple_fringe_near_edges_only() {
        let (w, h) = (60, 30);
        // Nửa trái tối, nửa phải sáng; một dải tím ngay cạnh và một mảng tím xa cạnh.
        let purple = [0.12f32, 0.03, 0.2];
        let mut img = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let px = if x == 29 || x == 30 {
                    purple
                } else if x < 14 && y < 14 {
                    purple
                } else if x < 30 {
                    [0.02, 0.02, 0.02]
                } else {
                    [0.8, 0.8, 0.8]
                };
                img.extend_from_slice(&px);
            }
        }
        let p = EditParams { defringe: Defringe { purple_amount: 100.0, ..Default::default() }, ..Default::default() };
        let op = DefringeOp::from_params(&p, 1.0).unwrap();
        let orig = img.clone();
        apply(&mut img, w, h, &op);
        let spread = |v: &[f32]| v[0].max(v[1]).max(v[2]) - v[0].min(v[1]).min(v[2]);
        let at = |v: &[f32], x: usize, y: usize| v[(y * w + x) * 3..(y * w + x) * 3 + 3].to_vec();
        assert!(spread(&at(&img, 29, 15)) < spread(&at(&orig, 29, 15)) * 0.3);
        // Mảng tím xa cạnh giữ nguyên.
        assert_eq!(at(&img, 6, 6), at(&orig, 6, 6));
        // Lục không chọn: không đổi gì ở nền xám.
        assert_eq!(at(&img, 45, 15), at(&orig, 45, 15));
    }

    #[test]
    fn manual_distortion_and_vignetting() {
        let m = Manual::new(&LensManual { distortion: 50.0, vignetting: 60.0, vignetting_midpoint: 20.0 }, 400, 300)
            .unwrap();
        // Tâm không đổi; góc lấy mẫu vào trong (sửa méo thùng).
        assert_eq!(m.undistort(200.0, 150.0), (200.0, 150.0));
        let (x, y) = m.undistort(0.0, 0.0);
        assert!(x > 0.0 && y > 0.0);
        let mut px = vec![0.1f32; 400 * 3];
        m.vignette(&mut px, 400, 0, 150, 1.0);
        assert!(px[0] > 0.1 * 1.2 && (px[200 * 3] - 0.1).abs() < 1e-6);
    }
}
