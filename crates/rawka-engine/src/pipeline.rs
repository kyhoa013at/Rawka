//! Toán học của pipeline màu, dùng chung cho đường CPU (xuất file, dự phòng)
//! và đường GPU (WGSL trong `shaders/develop.wgsl` phải khớp với file này).
//!
//! Thứ tự xử lý trên dữ liệu tuyến tính Rec.2020:
//!   1. Ma trận "develop" = cân bằng trắng (thích nghi Bradford) × phơi sáng 2^EV
//!   2. Tone mapping sigmoid theo từng kênh (độ tương phản điều khiển độ dốc)
//!   3. Ra màn hình/xuất file: Rec.2020 -> sRGB (LittleCMS khi xuất, ma trận + OETF khi xem trước)

use crate::params::EditParams;

pub type Mat3 = [[f64; 3]; 3];

pub const REC2020_TO_XYZ: Mat3 =
    [[0.6369580, 0.1446169, 0.1688810], [0.2627002, 0.6779981, 0.0593017], [0.0000000, 0.0280727, 1.0609851]];

pub const REC2020_TO_SRGB: Mat3 =
    [[1.6604910, -0.5876411, -0.0728499], [-0.1245505, 1.1328999, -0.0083494], [-0.0181508, -0.1005789, 1.1187297]];

const BRADFORD: Mat3 = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];

const D65_XY: (f64, f64) = (0.3127, 0.3290);
const D65_CCT: f64 = 6504.0;

/// Mức xám cảnh (sau phơi sáng) được ánh xạ tới xám 18% trên màn hình.
/// 0.12 tương đương "baseline exposure" khoảng +0.6 EV, gần với mặc định của các trình RAW khác.
pub const SCENE_GREY: f64 = 0.12;
pub const DISPLAY_GREY: f64 = 0.18;
/// Giá trị cảnh được ánh xạ tới trắng màn hình (1.0 = điểm bão hoà cảm biến ở 0 EV).
pub const SCENE_WHITE: f64 = 1.0;

pub fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

pub fn mul_vec(a: &Mat3, v: [f64; 3]) -> [f64; 3] {
    [
        a[0][0] * v[0] + a[0][1] * v[1] + a[0][2] * v[2],
        a[1][0] * v[0] + a[1][1] * v[1] + a[1][2] * v[2],
        a[2][0] * v[0] + a[2][1] * v[1] + a[2][2] * v[2],
    ]
}

pub fn invert(m: &Mat3) -> Mat3 {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let inv = 1.0 / det;
    [
        [(e * i - f * h) * inv, (c * h - b * i) * inv, (b * f - c * e) * inv],
        [(f * g - d * i) * inv, (a * i - c * g) * inv, (c * d - a * f) * inv],
        [(d * h - e * g) * inv, (b * g - a * h) * inv, (a * e - b * d) * inv],
    ]
}

/// Toạ độ xy của vật đen tuyệt đối theo nhiệt độ (xấp xỉ Kim et al. 2002, 1667–25000 K).
pub fn planckian_xy(t: f64) -> (f64, f64) {
    let t = t.clamp(1667.0, 25000.0);
    let (t2, t3) = (t * t, t * t * t);
    let x = if t <= 4000.0 {
        -0.2661239e9 / t3 - 0.2343589e6 / t2 + 0.8776956e3 / t + 0.179910
    } else {
        -3.0258469e9 / t3 + 2.1070379e6 / t2 + 0.2226347e3 / t + 0.240390
    };
    let (x2, x3) = (x * x, x * x * x);
    let y = if t <= 2222.0 {
        -1.1063814 * x3 - 1.34811020 * x2 + 2.18555832 * x - 0.20219683
    } else if t <= 4000.0 {
        -0.9549476 * x3 - 1.37418593 * x2 + 2.09137015 * x - 0.16748867
    } else {
        3.0817580 * x3 - 5.87338670 * x2 + 3.75112997 * x - 0.37001483
    };
    (x, y)
}

fn xy_to_xyz((x, y): (f64, f64)) -> [f64; 3] {
    [x / y, 1.0, (1.0 - x - y) / y]
}

/// Ma trận cân bằng trắng tương đối trong không gian Rec.2020 tuyến tính.
///
/// Ảnh đã được LibRaw cân trắng "as shot" nên (0, 0) là ma trận đơn vị.
/// `temperature` > 0: giả định nguồn sáng xanh hơn -> bù sang ấm (giống Lightroom).
pub fn white_balance_matrix(temperature: f32, tint: f32) -> Mat3 {
    // Thang mired: ±100 trên thanh trượt ~ ±100 mired quanh D65.
    let mired = 1.0e6 / D65_CCT - temperature as f64;
    let t = 1.0e6 / mired.max(40.0);
    let (px, py) = planckian_xy(t);
    let (dx, dy) = planckian_xy(D65_CCT);
    // Tint > 0: nguồn sáng xanh lá hơn -> bù sang magenta.
    let src = (D65_XY.0 + (px - dx), D65_XY.1 + (py - dy) + tint as f64 * 0.0005);
    let src_xyz = xy_to_xyz(src);
    let dst_xyz = xy_to_xyz(D65_XY);
    let s = mul_vec(&BRADFORD, src_xyz);
    let d = mul_vec(&BRADFORD, dst_xyz);
    let scale = [[d[0] / s[0], 0.0, 0.0], [0.0, d[1] / s[1], 0.0], [0.0, 0.0, d[2] / s[2]]];
    let adapt_xyz = mul(&invert(&BRADFORD), &mul(&scale, &BRADFORD));
    mul(&invert(&REC2020_TO_XYZ), &mul(&adapt_xyz, &REC2020_TO_XYZ))
}

/// Hằng số đã biên dịch từ `EditParams`, dùng cho cả CPU và GPU.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DevelopConstants {
    /// Ma trận develop (hàng trước) = WB × 2^EV.
    pub matrix: [[f32; 3]; 3],
    /// Sigmoid: y = a · x^c / (x^c + k)
    pub contrast_c: f32,
    pub sig_a: f32,
    pub sig_k: f32,
}

impl DevelopConstants {
    pub fn from_params(p: &EditParams) -> Self {
        let p = p.sanitized();
        let gain = 2f64.powf(p.exposure as f64);
        let wb = white_balance_matrix(p.temperature, p.tint);
        let mut matrix = [[0f32; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                matrix[i][j] = (wb[i][j] * gain) as f32;
            }
        }
        // Độ dốc sigmoid: 1.5 ở 0, ~0.86..2.6 trên toàn dải thanh trượt.
        let c = (1.5 * 2f64.powf(0.8 * p.contrast as f64 / 100.0)).max(0.9);
        let (g, gd, w) = (SCENE_GREY, DISPLAY_GREY, SCENE_WHITE);
        let (gc, wc) = (g.powf(c), w.powf(c));
        // Giải hệ: f(g) = gd, f(w) = 1.
        let k = wc * gc * (gd - 1.0) / (gc - gd * wc);
        let a = (wc + k) / wc;
        DevelopConstants { matrix, contrast_c: c as f32, sig_a: a as f32, sig_k: k as f32 }
    }

    /// Xử lý một điểm ảnh: Rec.2020 tuyến tính cảnh -> Rec.2020 tuyến tính hiển thị (0..1).
    #[inline]
    pub fn apply(&self, rgb: [f32; 3]) -> [f32; 3] {
        let m = &self.matrix;
        let v = [
            m[0][0] * rgb[0] + m[0][1] * rgb[1] + m[0][2] * rgb[2],
            m[1][0] * rgb[0] + m[1][1] * rgb[1] + m[1][2] * rgb[2],
            m[2][0] * rgb[0] + m[2][1] * rgb[1] + m[2][2] * rgb[2],
        ];
        v.map(|x| self.tone(x))
    }

    #[inline]
    pub fn tone(&self, x: f32) -> f32 {
        let x = x.max(0.0);
        let xc = x.powf(self.contrast_c);
        (self.sig_a * xc / (xc + self.sig_k)).min(1.0)
    }
}

/// OETF sRGB (tuyến tính -> mã hoá gamma).
#[inline]
pub fn srgb_oetf(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

/// Đường xem trước trên CPU (dự phòng khi không có GPU): ra RGBA8 sRGB.
pub fn render_rgba8_cpu(src: &[f32], c: &DevelopConstants) -> Vec<u8> {
    use rayon::prelude::*;
    let to_srgb: [[f32; 3]; 3] = REC2020_TO_SRGB.map(|r| r.map(|v| v as f32));
    let mut out = vec![0u8; src.len() / 3 * 4];
    out.par_chunks_mut(4).zip(src.par_chunks(3)).for_each(|(o, s)| {
        let d = c.apply([s[0], s[1], s[2]]);
        for i in 0..3 {
            let lin = to_srgb[i][0] * d[0] + to_srgb[i][1] * d[1] + to_srgb[i][2] * d[2];
            o[i] = (srgb_oetf(lin) * 255.0 + 0.5) as u8;
        }
        o[3] = 255;
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() < eps
    }

    #[test]
    fn neutral_wb_is_identity() {
        let m = white_balance_matrix(0.0, 0.0);
        for i in 0..3 {
            for j in 0..3 {
                assert!(approx(m[i][j], if i == j { 1.0 } else { 0.0 }, 1e-6), "{m:?}");
            }
        }
    }

    #[test]
    fn warmer_temperature_boosts_red_over_blue() {
        let m = white_balance_matrix(50.0, 0.0);
        let v = mul_vec(&m, [1.0, 1.0, 1.0]);
        assert!(v[0] > v[2], "{v:?}");
    }

    #[test]
    fn positive_tint_is_magenta() {
        let m = white_balance_matrix(0.0, 50.0);
        let v = mul_vec(&m, [1.0, 1.0, 1.0]);
        assert!(v[1] < v[0] && v[1] < v[2], "{v:?}");
    }

    #[test]
    fn tone_curve_anchors() {
        for contrast in [-100.0, -50.0, 0.0, 50.0, 100.0] {
            let c = DevelopConstants::from_params(&EditParams { contrast, ..Default::default() });
            assert!(approx(c.tone(SCENE_GREY as f32) as f64, DISPLAY_GREY, 1e-4), "grey @ {contrast}");
            assert!(approx(c.tone(SCENE_WHITE as f32) as f64, 1.0, 1e-4), "white @ {contrast}");
            assert_eq!(c.tone(0.0), 0.0);
            // Đơn điệu tăng.
            let mut prev = 0.0;
            for i in 1..=100 {
                let y = c.tone(i as f32 / 100.0);
                assert!(y >= prev);
                prev = y;
            }
        }
    }

    #[test]
    fn exposure_doubles_linear_input() {
        let c0 = DevelopConstants::from_params(&EditParams::default());
        let c1 = DevelopConstants::from_params(&EditParams { exposure: 1.0, ..Default::default() });
        assert!(approx(c1.matrix[0][0] as f64, 2.0 * c0.matrix[0][0] as f64, 1e-5));
    }

    #[test]
    fn invert_roundtrip() {
        let p = mul(&REC2020_TO_XYZ, &invert(&REC2020_TO_XYZ));
        for i in 0..3 {
            for j in 0..3 {
                assert!(approx(p[i][j], if i == j { 1.0 } else { 0.0 }, 1e-9));
            }
        }
    }
}
