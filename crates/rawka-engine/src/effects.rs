//! Hiệu ứng sau cùng, theo toạ độ ảnh đầu ra (sau cắt): làm tối góc sau khi cắt và hạt film.
//!
//! Áp trên giá trị hiển thị tuyến tính (sau tông, màu, mặt nạ), trước khi đổi sang không gian
//! màu đầu ra. Toạ độ tính theo điểm ảnh gốc của ảnh đầu ra nên vị trí và cỡ hạt như nhau ở
//! xem trước, xem 100% và file xuất. Khi một điểm kết quả phủ nhiều điểm gốc (xem trước thu nhỏ,
//! xuất nhỏ), biên độ hạt giảm theo, gần với việc lấy trung bình hạt.
//!
//! PHẢI khớp `effects` trong `shaders/develop.wgsl`.

use crate::params::EditParams;

/// Hằng số hiệu ứng (đã biên dịch từ tham số + kích thước đầu ra).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Effects {
    /// x = lượng (-1..1), y = bán kính bắt đầu, z = độ rộng vùng chuyển, w = số mũ siêu elip.
    pub vig: [f32; 4],
    /// x = độ tròn (0..1: elip theo khung -> tròn), y = giữ vùng sáng (0..1).
    pub vig2: [f32; 4],
    /// x = biên độ (thang cảm nhận), y = cỡ hạt (điểm ảnh gốc), z = độ thô (0..1).
    pub grain: [f32; 4],
    /// x, y = kích thước ảnh đầu ra (điểm ảnh gốc); z = nửa đường chéo / √2.
    pub out: [f32; 4],
    /// Điểm kết quả (i, j) -> toạ độ đầu ra: (x0 + i·step, y0 + j·step) là tâm điểm; z = step.
    pub map: [f32; 4],
}

impl Effects {
    /// `None` khi không có hiệu ứng nào.
    pub fn new(p: &EditParams) -> Option<Self> {
        let v = &p.vignette;
        let g = &p.grain;
        if v.amount == 0.0 && g.amount == 0.0 {
            return None;
        }
        let d0 = 0.1 + 0.85 * v.midpoint / 100.0;
        let width = (0.05 + 1.2 * v.feather / 100.0) * (1.5 - d0).max(0.2);
        let round = v.roundness / 100.0;
        Some(Effects {
            vig: [v.amount / 100.0, d0, width, 2.0 + 4.0 * (-round).max(0.0)],
            vig2: [round.max(0.0), v.highlights / 100.0, 0.0, 0.0],
            grain: [g.amount / 100.0 * 0.11, 1.0 + g.size / 100.0 * 4.0, g.roughness / 100.0, 0.0],
            out: [0.0; 4],
            map: [0.0; 4],
        })
    }

    /// Đặt kích thước ảnh đầu ra `ow`×`oh` và ánh xạ điểm kết quả: điểm (i, j) có góc trên-trái
    /// tại (x0 + i·step, y0 + j·step) theo điểm ảnh gốc của ảnh đầu ra.
    pub fn place(&mut self, ow: u32, oh: u32, x0: f64, y0: f64, step: f64) {
        let (w, h) = (ow.max(1) as f32, oh.max(1) as f32);
        self.out = [w, h, (w * w + h * h).sqrt() / 2f32.sqrt(), 0.0];
        self.map = [(x0 + 0.5 * step) as f32, (y0 + 0.5 * step) as f32, step as f32, 0.0];
    }

    pub fn is_placed(&self) -> bool {
        self.out[0] > 0.0
    }

    /// Áp cho điểm kết quả (i, j), `d` = Rec.2020 tuyến tính hiển thị 0..1.
    #[inline]
    pub fn apply(&self, d: [f32; 3], i: usize, j: usize) -> [f32; 3] {
        let ox = self.map[0] + i as f32 * self.map[2];
        let oy = self.map[1] + j as f32 * self.map[2];
        let mut d = d;
        if self.vig[0] != 0.0 {
            d = self.vignette(d, ox, oy);
        }
        if self.grain[0] > 0.0 {
            d = self.add_grain(d, ox, oy);
        }
        d
    }

    #[inline]
    fn vignette(&self, d: [f32; 3], ox: f32, oy: f32) -> [f32; 3] {
        let [w, h, half_diag, _] = self.out;
        // Toạ độ elip theo khung (góc = (±1, ±1)) và toạ độ tròn (cùng thang theo đường chéo).
        let (u, v) = ((ox / w - 0.5) * 2.0, (oy / h - 0.5) * 2.0);
        let (cu, cv) = (u * w / (2.0 * half_diag) * 2f32.sqrt(), v * h / (2.0 * half_diag) * 2f32.sqrt());
        let r = self.vig2[0];
        let (x, y) = ((u + (cu - u) * r).abs(), (v + (cv - v) * r).abs());
        let n = self.vig[3];
        // Siêu elip, chuẩn hoá để góc luôn ở khoảng cách √2 như elip thường.
        let dist = (x.powf(n) + y.powf(n)).powf(1.0 / n) * 2f32.sqrt() / 2f32.powf(1.0 / n);
        let t = smoothstep(self.vig[1], self.vig[1] + self.vig[2], dist);
        let mut a = self.vig[0] * t;
        if a < 0.0 && self.vig2[1] > 0.0 {
            // Giữ vùng sáng: chỗ rất sáng tối đi ít hơn.
            let y = 0.2627 * d[0] + 0.6780 * d[1] + 0.0593 * d[2];
            a *= 1.0 - self.vig2[1] * smoothstep(0.35, 0.9, y.max(0.0).powf(1.0 / 2.2));
        }
        if a < 0.0 {
            d.map(|c| c * (1.0 + a))
        } else {
            d.map(|c| c + (1.0 - c) * a)
        }
    }

    #[inline]
    fn add_grain(&self, d: [f32; 3], ox: f32, oy: f32) -> [f32; 3] {
        let [amp, cs, rough, _] = self.grain;
        let n1 = value_noise(ox / cs, oy / cs);
        let fine = cs * 0.5;
        let n2 = value_noise(ox / fine + 17.31, oy / fine + 5.17);
        let n = (n1 * (1.0 - 0.6 * rough) + n2 * 0.6 * rough) * 1.6;
        // Một điểm kết quả phủ `step` điểm gốc: hạt nhỏ hơn thì trung bình làm biên độ giảm.
        let a = amp * (cs / self.map[2]).min(1.0);
        let p = d.map(|c| c.clamp(0.0, 1.0).powf(1.0 / 2.2));
        let y = 0.2627 * p[0] + 0.6780 * p[1] + 0.0593 * p[2];
        let k = a * n * (0.25 + 3.0 * y * (1.0 - y));
        p.map(|c| (c + k).clamp(0.0, 1.0).powf(2.2))
    }
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Băm số nguyên -> -1..1 (khớp `hash2` trong WGSL).
#[inline]
pub fn hash2(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(0x8da6_b343) ^ y.wrapping_mul(0xd816_3841);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    (h >> 8) as f32 / 16_777_215.0 * 2.0 - 1.0
}

/// Nhiễu giá trị (value noise) nội suy mượt, toạ độ không âm.
#[inline]
pub fn value_noise(x: f32, y: f32) -> f32 {
    let (fx0, fy0) = (x.max(0.0).floor(), y.max(0.0).floor());
    let (xi, yi) = (fx0 as u32, fy0 as u32);
    let (tx, ty) = (x - fx0, y - fy0);
    let (sx, sy) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
    let a = hash2(xi, yi);
    let b = hash2(xi + 1, yi);
    let c = hash2(xi, yi + 1);
    let e = hash2(xi + 1, yi + 1);
    let top = a + (b - a) * sx;
    let bot = c + (e - c) * sx;
    top + (bot - top) * sy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{Grain, PostVignette};

    #[test]
    fn vignette_darkens_corners_only() {
        let p = EditParams { vignette: PostVignette { amount: -80.0, ..Default::default() }, ..Default::default() };
        let mut e = Effects::new(&p).unwrap();
        e.place(300, 200, 0.0, 0.0, 1.0);
        let grey = [0.2f32; 3];
        let centre = e.apply(grey, 150, 100);
        let corner = e.apply(grey, 0, 0);
        assert!((centre[0] - 0.2).abs() < 1e-6, "{centre:?}");
        assert!(corner[0] < 0.1, "{corner:?}");
        // Dương: sáng góc.
        let p = EditParams { vignette: PostVignette { amount: 80.0, ..Default::default() }, ..Default::default() };
        let mut e = Effects::new(&p).unwrap();
        e.place(300, 200, 0.0, 0.0, 1.0);
        assert!(e.apply(grey, 0, 0)[0] > 0.5);
        // Ảnh xem trước thu nhỏ một nửa: cùng vị trí trên ảnh cho cùng kết quả.
        let mut half = e;
        half.place(300, 200, 0.0, 0.0, 2.0);
        assert!((half.apply(grey, 10, 7)[0] - e.apply(grey, 20, 14)[0]).abs() < 0.01);
    }

    #[test]
    fn grain_is_deterministic_zero_mean_and_fades_when_downscaled() {
        let p = EditParams { grain: Grain { amount: 60.0, ..Default::default() }, ..Default::default() };
        let mut e = Effects::new(&p).unwrap();
        e.place(400, 400, 0.0, 0.0, 1.0);
        let grey = [0.18f32; 3];
        let vals: Vec<f32> = (0..400).map(|i| e.apply(grey, i % 40 * 7, i / 40 * 9)[1]).collect();
        let mean = vals.iter().sum::<f32>() / vals.len() as f32;
        let sd = (vals.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / vals.len() as f32).sqrt();
        assert!((mean - 0.18).abs() < 0.01 && sd > 0.01, "{mean} {sd}");
        assert_eq!(e.apply(grey, 3, 4), e.apply(grey, 3, 4));
        // Hạt đơn sắc: ba kênh đổi cùng chiều.
        let c = e.apply(grey, 5, 5);
        assert!((c[0] - c[1]).abs() < 1e-6 && (c[1] - c[2]).abs() < 1e-6);
        let mut small = e;
        small.place(400, 400, 0.0, 0.0, 8.0);
        let sd_small = {
            let v: Vec<f32> = (0..400).map(|i| small.apply(grey, i % 40, i / 40)[1]).collect();
            let m = v.iter().sum::<f32>() / v.len() as f32;
            (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt()
        };
        assert!(sd_small < sd * 0.6, "{sd_small} {sd}");
        assert!(Effects::new(&EditParams::default()).is_none());
    }
}
