//! Toán học của pipeline màu, dùng chung cho đường CPU (xuất file, dự phòng)
//! và đường GPU (WGSL trong `shaders/develop.wgsl` phải khớp với file này).
//!
//! Thứ tự xử lý trên dữ liệu tuyến tính Rec.2020:
//!   1. Ma trận "develop" = cân bằng trắng (thích nghi Bradford) × phơi sáng 2^EV
//!   2. Tone mapping sigmoid theo từng kênh (độ tương phản điều khiển độ dốc,
//!      thanh Trắng âm nới điểm trắng cảnh để cứu vùng cháy)
//!   3. LUT tông theo từng kênh (tra theo thang cảm nhận y^(1/2.2)):
//!      vùng sáng/tối/trắng/đen tham số + đường cong RGB + đường cong R/G/B
//!   4. HSL theo 8 dải màu trong không gian Oklab (giữ độ sáng cảm nhận khi đổi sắc)
//!   5. Ra màn hình/xuất file: Rec.2020 -> sRGB (LittleCMS khi xuất, ma trận + OETF khi xem trước)

use crate::masks::{display_adjust, Locals, PixelMap, FLAG_ACTIVE, FLAG_DISPLAY, FLAG_SCENE, LUMA_REC2020, MAX_MASKS};
use crate::params::{EditParams, HSL_BANDS};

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

/// Số mẫu của LUT tông cho mỗi kênh.
pub const LUT_SIZE: usize = 1024;
/// Thang cảm nhận dùng để tra LUT và cho toạ độ đường cong: p = y^(1/2.2).
pub const PERCEPTUAL_GAMMA: f32 = 2.2;

/// Tâm các dải HSL, độ sắc (hue) trong Oklch: đỏ, cam, vàng, lục, lơ, lam, tím, đỏ tía.
pub const HSL_CENTERS_DEG: [f32; HSL_BANDS] = [29.0, 58.0, 105.0, 142.0, 195.0, 258.0, 295.0, 330.0];
/// Xoay sắc tối đa (độ) khi thanh Sắc độ ở ±100.
pub const HSL_MAX_HUE_SHIFT_DEG: f32 = 30.0;

/// Oklab (Björn Ottosson): sRGB tuyến tính -> LMS.
const OKLAB_M1_SRGB: Mat3 = [
    [0.4122214708, 0.5363325363, 0.0514459929],
    [0.2119034982, 0.6806995451, 0.1073969566],
    [0.0883024619, 0.2817188376, 0.6299787005],
];
/// Oklab: LMS^(1/3) -> Lab.
pub const OKLAB_M2: Mat3 = [
    [0.2104542553, 0.7936177850, -0.0040720468],
    [1.9779984951, -2.4285922050, 0.4505937099],
    [0.0259040371, 0.7827717662, -0.8086757660],
];

fn to_f32(m: &Mat3) -> [[f32; 3]; 3] {
    m.map(|r| r.map(|v| v as f32))
}

#[inline]
fn mv(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

/// Căn bậc ba giữ dấu, viết giống hệt bản WGSL để hai đường cho cùng kết quả.
#[inline]
fn cbrt_signed(x: f32) -> f32 {
    if x < 0.0 {
        -(-x).powf(1.0 / 3.0)
    } else {
        x.powf(1.0 / 3.0)
    }
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Hằng số HSL đã biên dịch (dùng chung CPU/GPU).
#[derive(Debug, Clone, PartialEq)]
pub struct HslConstants {
    /// Rec.2020 tuyến tính -> LMS, và nghịch đảo.
    pub m1: [[f32; 3]; 3],
    pub m1_inv: [[f32; 3]; 3],
    pub m2: [[f32; 3]; 3],
    pub m2_inv: [[f32; 3]; 3],
    /// Mỗi dải: (xoay sắc theo radian, hệ số bão hoà cộng thêm, độ sáng cộng thêm, tâm dải theo độ).
    pub bands: [[f32; 4]; HSL_BANDS],
}

impl HslConstants {
    fn new(h: &crate::params::Hsl) -> Self {
        let m1 = mul(&OKLAB_M1_SRGB, &REC2020_TO_SRGB);
        let mut bands = [[0f32; 4]; HSL_BANDS];
        for (i, b) in bands.iter_mut().enumerate() {
            *b = [
                (h.hue[i] / 100.0 * HSL_MAX_HUE_SHIFT_DEG).to_radians(),
                h.saturation[i] / 100.0,
                h.luminance[i] / 100.0,
                HSL_CENTERS_DEG[i],
            ];
        }
        HslConstants {
            m1: to_f32(&m1),
            m1_inv: to_f32(&invert(&m1)),
            m2: to_f32(&OKLAB_M2),
            m2_inv: to_f32(&invert(&OKLAB_M2)),
            bands,
        }
    }

    /// Trọng số của dải thứ i và i+1 cho một sắc độ (độ, 0..360): nội suy mượt giữa hai tâm kề nhau.
    #[inline]
    fn band_mix(&self, hue_deg: f32) -> (usize, usize, f32) {
        let n = HSL_BANDS;
        for i in 0..n {
            let c0 = self.bands[i][3];
            let mut c1 = self.bands[(i + 1) % n][3];
            if c1 < c0 {
                c1 += 360.0;
            }
            let mut h = hue_deg;
            if h < c0 {
                h += 360.0;
            }
            if h >= c0 && h < c1 {
                return (i, (i + 1) % n, smoothstep(0.0, 1.0, (h - c0) / (c1 - c0)));
            }
        }
        (0, 1, 0.0)
    }

    pub fn apply(&self, rgb: [f32; 3]) -> [f32; 3] {
        let lms = mv(&self.m1, rgb).map(cbrt_signed);
        let lab = mv(&self.m2, lms);
        let chroma = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
        let mut hue = lab[2].atan2(lab[1]).to_degrees();
        if hue < 0.0 {
            hue += 360.0;
        }
        let (i, j, t) = self.band_mix(hue);
        let (bi, bj) = (self.bands[i], self.bands[j]);
        let dh = bi[0] * (1.0 - t) + bj[0] * t;
        let ds = bi[1] * (1.0 - t) + bj[1] * t;
        let dl = bi[2] * (1.0 - t) + bj[2] * t;
        // Màu gần xám không có sắc rõ ràng: giảm dần tác dụng để xám luôn giữ nguyên.
        let k = smoothstep(0.01, 0.08, chroma);
        let l = lab[0] * (1.0 + 0.5 * dl * k);
        let sat = (1.0 + ds * k).max(0.0);
        let (sn, cs) = (dh * k).sin_cos();
        let a = (lab[1] * cs - lab[2] * sn) * sat;
        let b = (lab[1] * sn + lab[2] * cs) * sat;
        let lms = mv(&self.m2_inv, [l, a, b]).map(|v| v * v * v);
        mv(&self.m1_inv, lms)
    }
}

/// Hệ số chuẩn hoá cho trọng số vùng tối/sáng p(1-p)^3 (đỉnh tại p = 0.25 bằng 1).
const BUMP_NORM: f32 = 1.0 / 0.10546875;

/// Đường cong tham số (vùng sáng/tối/trắng/đen) trên thang cảm nhận p ∈ [0, 1].
fn parametric(p: f32, highlights: f32, shadows: f32, whites: f32, blacks: f32) -> f32 {
    let q = 1.0 - p;
    let w_shadow = p * q * q * q * BUMP_NORM;
    let w_high = p * p * p * q * BUMP_NORM;
    let w_black = q * q * q * q;
    let w_white = p * p * p * p;
    // Trắng âm được xử lý trong sigmoid (cứu dữ liệu thật); ở đây chỉ phần dương.
    p + 0.30 * shadows * w_shadow
        + 0.30 * highlights * w_high
        + 0.15 * blacks * w_black
        + 0.20 * whites.max(0.0) * w_white
}

/// Nội suy spline Hermite đơn điệu (Fritsch–Carlson): đi qua mọi điểm, không vọt lố.
pub struct MonotoneSpline {
    xs: Vec<f32>,
    ys: Vec<f32>,
    ms: Vec<f32>,
}

impl MonotoneSpline {
    pub fn new(points: &[[f32; 2]]) -> Self {
        let pts = crate::params::sanitize_curve(points);
        let n = pts.len();
        let xs: Vec<f32> = pts.iter().map(|p| p[0]).collect();
        let ys: Vec<f32> = pts.iter().map(|p| p[1]).collect();
        let d: Vec<f32> = (0..n - 1).map(|i| (ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i])).collect();
        let mut ms = vec![0f32; n];
        ms[0] = d[0];
        ms[n - 1] = d[n - 2];
        for i in 1..n - 1 {
            ms[i] = if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) / 2.0 };
        }
        for i in 0..n - 1 {
            if d[i] == 0.0 {
                ms[i] = 0.0;
                ms[i + 1] = 0.0;
                continue;
            }
            let (a, b) = (ms[i] / d[i], ms[i + 1] / d[i]);
            let s = a * a + b * b;
            if s > 9.0 {
                let t = 3.0 / s.sqrt();
                ms[i] = t * a * d[i];
                ms[i + 1] = t * b * d[i];
            }
        }
        MonotoneSpline { xs, ys, ms }
    }

    pub fn is_identity(&self) -> bool {
        self.xs.len() == 2 && self.ys[0] == 0.0 && self.ys[1] == 1.0
    }

    pub fn eval(&self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        let i = self.xs.partition_point(|v| *v <= x).clamp(1, self.xs.len() - 1) - 1;
        let h = self.xs[i + 1] - self.xs[i];
        let t = (x - self.xs[i]) / h;
        let (t2, t3) = (t * t, t * t * t);
        let y = (2.0 * t3 - 3.0 * t2 + 1.0) * self.ys[i]
            + (t3 - 2.0 * t2 + t) * h * self.ms[i]
            + (-2.0 * t3 + 3.0 * t2) * self.ys[i + 1]
            + (t3 - t2) * h * self.ms[i + 1];
        y.clamp(0.0, 1.0)
    }
}

/// LUT tông 3 kênh (R, G, B nối tiếp, mỗi kênh `LUT_SIZE` mẫu). Chỉ số = thang cảm nhận,
/// giá trị = tuyến tính hiển thị. Trả `None` khi mọi điều chỉnh đều trung tính.
fn build_tone_lut(p: &EditParams) -> Option<Vec<f32>> {
    let master = MonotoneSpline::new(&p.curve.rgb);
    let chans = [&p.curve.red, &p.curve.green, &p.curve.blue].map(|c| MonotoneSpline::new(c));
    let (hl, sh, wh, bl) = (p.highlights / 100.0, p.shadows / 100.0, p.whites / 100.0, p.blacks / 100.0);
    let neutral_param = hl == 0.0 && sh == 0.0 && wh <= 0.0 && bl == 0.0;
    if neutral_param && master.is_identity() && chans.iter().all(|c| c.is_identity()) {
        return None;
    }
    // Đường cong tham số, ép đơn điệu tăng để không bao giờ đảo tông.
    let mut base = vec![0f32; LUT_SIZE];
    let mut run = 0f32;
    for (i, v) in base.iter_mut().enumerate() {
        let x = i as f32 / (LUT_SIZE - 1) as f32;
        run = run.max(parametric(x, hl, sh, wh, bl).clamp(0.0, 1.0));
        *v = master.eval(run);
    }
    let mut lut = vec![0f32; LUT_SIZE * 3];
    for (c, spline) in chans.iter().enumerate() {
        for i in 0..LUT_SIZE {
            lut[c * LUT_SIZE + i] = spline.eval(base[i]).powf(PERCEPTUAL_GAMMA);
        }
    }
    Some(lut)
}

/// Hằng số đã biên dịch từ `EditParams`, dùng cho cả CPU và GPU.
#[derive(Debug, Clone, PartialEq)]
pub struct DevelopConstants {
    /// Ma trận develop (hàng trước) = WB × 2^EV.
    pub matrix: [[f32; 3]; 3],
    /// Sigmoid: y = a · x^c / (x^c + k)
    pub contrast_c: f32,
    pub sig_a: f32,
    pub sig_k: f32,
    /// LUT tông (xem `build_tone_lut`); `None` = bỏ qua bước này.
    pub tone_lut: Option<Vec<f32>>,
    /// HSL; `None` = bỏ qua.
    pub hsl: Option<HslConstants>,
}

impl DevelopConstants {
    pub fn from_params(p: &EditParams) -> Self {
        Self::from_sanitized(&p.sanitized())
    }

    /// Như `from_params` cho tham số đã qua `EditParams::sanitized` (không sao chép lại nét cọ).
    pub fn from_sanitized(p: &EditParams) -> Self {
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
        // Trắng âm: điểm trắng cảnh lùi tới +2 EV, kéo dữ liệu trên mức trắng về lại vùng hiển thị.
        let w = SCENE_WHITE * 2f64.powf((-p.whites as f64).max(0.0) / 100.0 * 2.0);
        let (g, gd) = (SCENE_GREY, DISPLAY_GREY);
        let (gc, wc) = (g.powf(c), w.powf(c));
        // Giải hệ: f(g) = gd, f(w) = 1.
        let k = wc * gc * (gd - 1.0) / (gc - gd * wc);
        let a = (wc + k) / wc;
        let tone_lut = build_tone_lut(p);
        let hsl = (!p.hsl.is_neutral()).then(|| HslConstants::new(&p.hsl));
        DevelopConstants { matrix, contrast_c: c as f32, sig_a: a as f32, sig_k: k as f32, tone_lut, hsl }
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
        self.finish(v)
    }

    /// Sau ma trận develop: sigmoid, LUT tông, HSL.
    #[inline]
    fn finish(&self, v: [f32; 3]) -> [f32; 3] {
        let mut d = v.map(|x| self.tone(x));
        if let Some(lut) = &self.tone_lut {
            for (c, x) in d.iter_mut().enumerate() {
                *x = lut_lookup(&lut[c * LUT_SIZE..(c + 1) * LUT_SIZE], *x);
            }
        }
        if let Some(h) = &self.hsl {
            d = h.apply(d).map(|x| x.clamp(0.0, 1.0));
        }
        d
    }

    /// Như `apply` nhưng có mặt nạ cục bộ; (sx, sy) là toạ độ điểm ảnh nguồn.
    /// Trả về (giá trị hiển thị, trọng số của mặt nạ đang tô lớp phủ).
    #[inline]
    #[allow(clippy::needless_range_loop)]
    pub fn apply_local(&self, rgb: [f32; 3], loc: &Locals, sx: f32, sy: f32) -> ([f32; 3], f32) {
        let m = mv(&self.matrix, rgb);
        let n = loc.masks.len().min(MAX_MASKS);
        // Độ sáng cảm nhận sau chỉnh toàn cục (xấp xỉ bằng sigmoid của Y) cho giới hạn độ sáng.
        let y = LUMA_REC2020[0] * m[0] + LUMA_REC2020[1] * m[1] + LUMA_REC2020[2] * m[2];
        let lum = self.tone(y).powf(1.0 / PERCEPTUAL_GAMMA);
        let mut w = [0f32; MAX_MASKS];
        for (k, wk) in w.iter_mut().enumerate().take(n) {
            *wk = loc.weight(k, sx, sy, lum);
        }
        let mut v = m;
        for k in 0..n {
            let c = &loc.masks[k];
            if c.flags & (FLAG_ACTIVE | FLAG_SCENE) == FLAG_ACTIVE | FLAG_SCENE && w[k] > 0.0 {
                let l = mv(&c.scene, v);
                v = [v[0] + (l[0] - v[0]) * w[k], v[1] + (l[1] - v[1]) * w[k], v[2] + (l[2] - v[2]) * w[k]];
            }
        }
        let mut d = self.finish(v);
        for k in 0..n {
            let c = &loc.masks[k];
            if c.flags & (FLAG_ACTIVE | FLAG_DISPLAY) == FLAG_ACTIVE | FLAG_DISPLAY && w[k] > 0.0 {
                let a = display_adjust(d, c.disp);
                d = [d[0] + (a[0] - d[0]) * w[k], d[1] + (a[1] - d[1]) * w[k], d[2] + (a[2] - d[2]) * w[k]];
            }
        }
        (d, loc.overlay.map_or(0.0, |k| w[k]))
    }

    #[inline]
    pub fn tone(&self, x: f32) -> f32 {
        let x = x.max(0.0);
        let xc = x.powf(self.contrast_c);
        (self.sig_a * xc / (xc + self.sig_k)).min(1.0)
    }
}

/// Tra LUT một kênh: chỉ số theo thang cảm nhận, nội suy tuyến tính (khớp với WGSL).
#[inline]
pub fn lut_lookup(lut: &[f32], y: f32) -> f32 {
    let p = y.clamp(0.0, 1.0).powf(1.0 / PERCEPTUAL_GAMMA);
    let pos = p * (LUT_SIZE - 1) as f32;
    let i = (pos.floor() as usize).min(LUT_SIZE - 2);
    let t = pos - i as f32;
    lut[i] + (lut[i + 1] - lut[i]) * t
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
    render_rgba8_cpu_local(src, (src.len() / 3).max(1), c, None)
}

/// Màu lớp phủ xem vùng mặt nạ (sRGB tuyến tính) và độ đậm tối đa.
pub const OVERLAY_RGB: [f32; 3] = [1.0, 0.08, 0.08];
pub const OVERLAY_ALPHA: f32 = 0.55;

/// Như `render_rgba8_cpu`, có mặt nạ cục bộ. `width` = số điểm mỗi hàng của `src`.
pub fn render_rgba8_cpu_local(
    src: &[f32],
    width: usize,
    c: &DevelopConstants,
    loc: Option<(&Locals, &PixelMap)>,
) -> Vec<u8> {
    let mut out = vec![0u8; src.len() / 3 * 4];
    render_rgba8_cpu_into(src, width, c, loc, &mut out);
    out
}

/// Như `render_rgba8_cpu_local`, ghi vào `out` (`src.len() / 3 * 4` byte).
pub fn render_rgba8_cpu_into(
    src: &[f32],
    width: usize,
    c: &DevelopConstants,
    loc: Option<(&Locals, &PixelMap)>,
    out: &mut [u8],
) {
    use rayon::prelude::*;
    assert_eq!(out.len(), src.len() / 3 * 4, "kích thước bộ đệm RGBA không khớp");
    let to_srgb: [[f32; 3]; 3] = REC2020_TO_SRGB.map(|r| r.map(|v| v as f32));
    let loc = loc.filter(|(l, _)| !l.is_empty());
    out.par_chunks_mut(width * 4).zip(src.par_chunks(width * 3)).enumerate().for_each(|(j, (orow, srow))| {
        for (i, (o, s)) in orow.chunks_mut(4).zip(srow.chunks(3)).enumerate() {
            let (d, ov) = match loc {
                Some((l, map)) => {
                    let (sx, sy) = map.at(i, j);
                    c.apply_local([s[0], s[1], s[2]], l, sx, sy)
                }
                None => (c.apply([s[0], s[1], s[2]]), 0.0),
            };
            let a = ov * OVERLAY_ALPHA;
            for k in 0..3 {
                let mut lin = to_srgb[k][0] * d[0] + to_srgb[k][1] * d[1] + to_srgb[k][2] * d[2];
                if a > 0.0 {
                    lin = lin.clamp(0.0, 1.0);
                    lin += (OVERLAY_RGB[k] - lin) * a;
                }
                o[k] = (srgb_oetf(lin) * 255.0 + 0.5) as u8;
            }
            o[3] = 255;
        }
    });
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
    fn neutral_params_skip_lut_and_hsl() {
        let c = DevelopConstants::from_params(&EditParams::default());
        assert!(c.tone_lut.is_none() && c.hsl.is_none());
    }

    #[test]
    fn shadows_lift_darks_and_highlights_pull_brights() {
        let c0 = DevelopConstants::from_params(&EditParams::default());
        let sh = DevelopConstants::from_params(&EditParams { shadows: 80.0, ..Default::default() });
        let hl = DevelopConstants::from_params(&EditParams { highlights: -80.0, ..Default::default() });
        let dark = [0.01f32; 3];
        let bright = [0.6f32; 3];
        assert!(sh.apply(dark)[0] > c0.apply(dark)[0] * 1.3);
        assert!((sh.apply(bright)[0] - c0.apply(bright)[0]).abs() < 0.05);
        assert!(hl.apply(bright)[0] < c0.apply(bright)[0] - 0.03);
        assert!((hl.apply(dark)[0] - c0.apply(dark)[0]).abs() < 0.005);
    }

    #[test]
    fn negative_whites_recover_clipped_highlights() {
        let c0 = DevelopConstants::from_params(&EditParams::default());
        let w = DevelopConstants::from_params(&EditParams { whites: -100.0, ..Default::default() });
        // 1.0 và 2.0 (trên mức trắng cảm biến ở 0 EV) đều cháy khi mặc định, nhưng tách được khi Trắng = -100.
        assert_eq!(c0.tone(1.0), c0.tone(2.0));
        assert!(w.tone(2.0) > w.tone(1.0) + 0.05);
        // Xám giữa vẫn neo đúng.
        assert!(approx(w.tone(SCENE_GREY as f32) as f64, DISPLAY_GREY, 1e-4));
    }

    #[test]
    fn blacks_and_tone_lut_are_monotonic() {
        for (hl, sh, wh, bl) in
            [(100.0, 100.0, 100.0, 100.0), (-100.0, -100.0, -100.0, -100.0), (-100.0, 100.0, 50.0, -60.0)]
        {
            let mut p = EditParams { highlights: hl, shadows: sh, whites: wh, blacks: bl, ..Default::default() };
            p.curve.rgb = vec![[0.0, 0.1], [0.3, 0.2], [0.7, 0.85], [1.0, 0.95]];
            let c = DevelopConstants::from_params(&p);
            let lut = c.tone_lut.as_ref().unwrap();
            for ch in lut.chunks(LUT_SIZE) {
                assert!(ch.windows(2).all(|w| w[1] >= w[0] - 1e-6), "{hl} {sh} {wh} {bl}");
            }
        }
    }

    #[test]
    fn spline_passes_through_points_without_overshoot() {
        let pts = [[0.0, 0.0], [0.25, 0.1], [0.5, 0.5], [0.75, 0.9], [1.0, 1.0]];
        let s = MonotoneSpline::new(&pts);
        for p in pts {
            assert!((s.eval(p[0]) - p[1]).abs() < 1e-5);
        }
        let mut prev = -1.0;
        for i in 0..=1000 {
            let y = s.eval(i as f32 / 1000.0);
            assert!(y >= prev);
            prev = y;
        }
        assert!(MonotoneSpline::new(&[[0.0, 0.0], [1.0, 1.0]]).is_identity());
    }

    #[test]
    fn identity_curve_lut_matches_no_lut() {
        // Một điểm giữa nằm đúng trên đường chéo: LUT bật nhưng kết quả phải gần như không đổi.
        let mut p = EditParams::default();
        p.curve.rgb = vec![[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]];
        let c = DevelopConstants::from_params(&p);
        assert!(c.tone_lut.is_some());
        let c0 = DevelopConstants::from_params(&EditParams::default());
        for i in 0..=50 {
            let x = i as f32 / 40.0;
            let (a, b) = (c.apply([x; 3])[0], c0.apply([x; 3])[0]);
            assert!((a - b).abs() < 2e-4, "{x}: {a} vs {b}");
        }
    }

    #[test]
    fn hsl_leaves_grey_and_other_bands_alone() {
        let mut p = EditParams::default();
        p.hsl.saturation = [-100.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        p.hsl.luminance[0] = 100.0;
        let h = HslConstants::new(&p.hsl);
        let grey = [0.3f32; 3];
        let g = h.apply(grey);
        assert!(g.iter().all(|v| (v - 0.3).abs() < 1e-4), "{g:?}");
        // Màu lam (Rec.2020) không thuộc dải đỏ: gần như không đổi.
        let blue = mv(&to_f32(&invert(&REC2020_TO_SRGB)), [0.05, 0.1, 0.6]);
        let b = h.apply(blue);
        assert!(blue.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3), "{blue:?} {b:?}");
        // Màu đỏ: mất bão hoà (các kênh xích lại gần nhau).
        let red = mv(&to_f32(&invert(&REC2020_TO_SRGB)), [0.6, 0.08, 0.06]);
        let r = h.apply(red);
        assert!(r[0] - r[1] < (red[0] - red[1]) * 0.2, "{red:?} {r:?}");
    }

    #[test]
    fn hsl_hue_shift_rotates_green_towards_yellow() {
        let mut p = EditParams::default();
        p.hsl.hue[3] = -100.0; // lục -> về phía vàng
        let h = HslConstants::new(&p.hsl);
        let green = mv(&to_f32(&invert(&REC2020_TO_SRGB)), [0.1, 0.5, 0.1]);
        let out = mv(&to_f32(&REC2020_TO_SRGB), h.apply(green));
        assert!(out[0] > 0.15 && out[1] > 0.3, "{out:?}");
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
