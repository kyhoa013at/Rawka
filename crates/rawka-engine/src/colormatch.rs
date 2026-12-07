//! Học màu từ ảnh mẫu: ước lượng các thanh trượt sẵn có (cân trắng, đường cong, bão hoà, HSL) để
//! ảnh RAW có màu giống một ảnh mẫu (JPEG/PNG, ảnh RAW khác, hoặc JPEG máy ảnh nhúng trong file).
//!
//! Ảnh develop và ảnh mẫu được so trong Oklab (đo trên sRGB đã kẹp, giống file xuất). Nếu ảnh mẫu
//! là cùng một cảnh (JPEG máy ảnh, kể cả bị xoay) thì hai ảnh được ghép khớp từng điểm và so theo
//! từng cặp điểm ảnh; nếu không thì so thống kê toàn ảnh. Mỗi bước chạy lại pipeline thật trên
//! ảnh nhỏ nên kết quả khớp với ảnh người dùng thấy:
//!   1. cân trắng: nhiệt độ + tint để ánh màu trung bình của vùng gần xám bằng nhau;
//!   2. tông: khớp phân vị độ sáng -> đường cong RGB;
//!   3. ám màu theo vùng tối/giữa/sáng (split toning) -> đường cong R, G, B;
//!   4. bão hoà chung, rồi sắc/bão hoà/độ sáng của 8 dải HSL. Dải nào ít điểm ảnh ở một trong hai
//!      ảnh thì chỉnh nhẹ dần tới không, để ảnh mẫu toàn trời xanh không "dạy" màu da.
//!
//! Kết quả là tham số bình thường: chỉnh tiếp, lưu preset hay áp hàng loạt như mọi chỉnh sửa khác.

use crate::params::{identity_curve, sanitize_curve, EditParams, Hsl, ToneCurve, HSL_BANDS};
use crate::pipeline::{self, DevelopConstants, HSL_CENTERS_DEG, HSL_MAX_HUE_SHIFT_DEG, PERCEPTUAL_GAMMA};
use crate::{EngineError, Result};
use rawka_sys::{EmbeddedPreview, LinearImage};
use rayon::prelude::*;
use std::path::Path;

/// Cạnh dài của ảnh dùng để học (đủ cho thống kê màu, mỗi lần develop chỉ vài ms).
pub const LEARN_EDGE: u32 = 256;

/// Phân vị độ sáng dùng để khớp tông.
const QUANTILES: [f32; 9] = [0.01, 0.05, 0.15, 0.3, 0.5, 0.7, 0.85, 0.95, 0.99];
/// Vùng tối / giữa / sáng (độ sáng cảm nhận) cho ám màu theo vùng.
const ZONES: [(f32, f32); 3] = [(0.04, 0.35), (0.35, 0.65), (0.65, 0.97)];
/// Khác cảnh: chỉ khớp vài phân vị (chỉ số trong `QUANTILES`) để đường cong không bắt chước
/// phân bố độ sáng của nội dung khác.
const LOOSE_QUANTILES: [usize; 5] = [0, 2, 4, 6, 8];
/// Dải cam (chứa tông da).
const SKIN_BAND: usize = 1;

/// Giới hạn khi học. Cùng cảnh thì số đo tin được nên nới rộng; khác cảnh thì chặt để ảnh mẫu
/// không đẩy thanh trượt tới mức vô lý.
struct Limits {
    temp: (f32, f32),
    tint: f32,
    sat: f32,
    /// Độ dốc nhỏ nhất / lớn nhất của đường cong tông.
    slope: (f32, f32),
    /// (sắc, bão hoà, độ sáng) cho dải thường và dải tông da.
    band: (f32, f32, f32),
    skin: (f32, f32, f32),
    /// Độ phủ (tỉ lệ điểm ảnh) từ đó một dải bắt đầu / được chỉnh hết mức.
    cover: (f32, f32),
}

const PAIRED: Limits = Limits {
    temp: (-200.0, 100.0),
    tint: 60.0,
    sat: 60.0,
    slope: (0.25, 4.0),
    band: (60.0, 60.0, 50.0),
    skin: (60.0, 60.0, 50.0),
    cover: (0.005, 0.04),
};
const LOOSE: Limits = Limits {
    // Khác cảnh thì "trung bình vùng gần xám" chỉ là phỏng đoán (tường kem, ánh đèn có chủ ý…).
    temp: (-30.0, 30.0),
    tint: 15.0,
    sat: 40.0,
    slope: (0.5, 2.0),
    band: (35.0, 40.0, 25.0),
    skin: (12.0, 25.0, 15.0),
    cover: (0.02, 0.08),
};

/// Ảnh mẫu: điểm ảnh RGB Rec.2020 tuyến tính hiển thị (0..1), xen kẽ, `width`×`height`.
#[derive(Debug, Clone)]
pub struct Reference {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<f32>,
}

impl Reference {
    /// Từ ảnh đã giải mã: thu nhỏ, cắt viền đen (ảnh nhúng dạng letterbox), đổi màu theo hồ sơ ICC.
    pub fn from_image(img: image::DynamicImage, icc: Option<&[u8]>) -> Result<Self> {
        let small = if img.width().max(img.height()) > LEARN_EDGE {
            img.thumbnail(LEARN_EDGE, LEARN_EDGE).to_rgb8()
        } else {
            img.to_rgb8()
        };
        let small = trim_black_border(small);
        if small.width() < 8 || small.height() < 8 {
            return Err(EngineError::Invalid("ảnh mẫu quá nhỏ".into()));
        }
        Ok(Reference {
            width: small.width(),
            height: small.height(),
            rgb: rawka_sys::rgb8_to_rec2020(icc, small.as_raw())?,
        })
    }

    /// Từ file ảnh JPEG/PNG trong bộ nhớ (dùng hồ sơ ICC nhúng nếu có, ví dụ Display P3).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        use image::ImageDecoder;
        let mut dec = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?.into_decoder()?;
        let icc = dec.icc_profile().ok().flatten();
        let img = image::DynamicImage::from_decoder(dec)?;
        Self::from_image(img, icc.as_deref())
    }

    /// Ảnh JPEG máy ảnh nhúng trong file RAW.
    pub fn embedded(raw: &Path) -> Result<Self> {
        let raw = crate::vcopy::raw_file(raw);
        let path = raw.to_str().ok_or_else(|| EngineError::Invalid("đường dẫn không phải UTF-8".into()))?;
        let none = || EngineError::Invalid("file RAW này không có ảnh JPEG nhúng đủ lớn".into());
        let (_, preview) = rawka_sys::read_thumbnail(path, LEARN_EDGE)?;
        let img = match preview.ok_or_else(none)? {
            EmbeddedPreview::Jpeg(bytes) => return Self::from_bytes(&bytes).and_then(|r| r.check_size(none)),
            EmbeddedPreview::Pixels { width, height, channels: 3, data } => {
                image::RgbImage::from_raw(width, height, data).map(image::DynamicImage::ImageRgb8)
            }
            EmbeddedPreview::Pixels { width, height, data, .. } => {
                image::GrayImage::from_raw(width, height, data).map(image::DynamicImage::ImageLuma8)
            }
        };
        Self::from_image(img.ok_or_else(none)?, None)?.check_size(none)
    }

    fn check_size(self, err: impl Fn() -> EngineError) -> Result<Self> {
        // Vài máy chỉ nhúng ảnh 160×120: vẫn đủ cho thống kê, nhưng nhỏ hơn nữa thì không tin được.
        if self.rgb.len() / 3 < 100 * 60 {
            return Err(err());
        }
        Ok(self)
    }
}

/// Bỏ các hàng/cột gần như đen ở mép (ảnh nhúng 16:9 có viền đen, khung đen của ảnh chia sẻ).
fn trim_black_border(img: image::RgbImage) -> image::RgbImage {
    let (w, h) = img.dimensions();
    let dark_row = |y: u32| (0..w).all(|x| img.get_pixel(x, y).0.iter().all(|&v| v < 4));
    let dark_col = |x: u32, y0: u32, y1: u32| (y0..y1).all(|y| img.get_pixel(x, y).0.iter().all(|&v| v < 4));
    let mut y0 = 0;
    while y0 < h && dark_row(y0) {
        y0 += 1;
    }
    let mut y1 = h;
    while y1 > y0 && dark_row(y1 - 1) {
        y1 -= 1;
    }
    let mut x0 = 0;
    while x0 < w && dark_col(x0, y0, y1) {
        x0 += 1;
    }
    let mut x1 = w;
    while x1 > x0 && dark_col(x1 - 1, y0, y1) {
        x1 -= 1;
    }
    // Ảnh gần như đen hoàn toàn: giữ nguyên (sẽ cho kết quả trung tính).
    if (x1 - x0) < w / 2 || (y1 - y0) < h / 2 || (x0, y0, x1, y1) == (0, 0, w, h) {
        return img;
    }
    // Hàng/cột ngay ranh giới bị thu nhỏ trộn lẫn với viền đen: bỏ luôn.
    let (x0, y0) = (x0 + u32::from(x0 > 0), y0 + u32::from(y0 > 0));
    let (x1, y1) = (x1 - u32::from(x1 < w), y1 - u32::from(y1 < h));
    image::imageops::crop_imm(&img, x0, y0, x1 - x0, y1 - y0).to_image()
}

/// Chuyển đổi Rec.2020 tuyến tính <-> Oklab, đo trong sRGB đã kẹp: ảnh mẫu (và file xuất) bị cắt
/// ở biên gam sRGB, nên ảnh develop cũng phải bị cắt như vậy thì thống kê mới so được với nhau.
pub(crate) struct Oklab {
    to_srgb: [[f32; 3]; 3],
    from_srgb: [[f32; 3]; 3],
    m1: [[f32; 3]; 3],
    m1_inv: [[f32; 3]; 3],
    m2: [[f32; 3]; 3],
    m2_inv: [[f32; 3]; 3],
}

fn f32m(m: &pipeline::Mat3) -> [[f32; 3]; 3] {
    m.map(|r| r.map(|v| v as f32))
}

#[inline]
fn mv(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

/// Hệ số độ sáng Y của sRGB tuyến tính.
const LUMA_SRGB: [f32; 3] = [0.2126, 0.7152, 0.0722];

impl Oklab {
    pub(crate) fn new() -> Self {
        Oklab {
            to_srgb: f32m(&pipeline::REC2020_TO_SRGB),
            from_srgb: f32m(&pipeline::invert(&pipeline::REC2020_TO_SRGB)),
            m1: f32m(&pipeline::OKLAB_M1_SRGB),
            m1_inv: f32m(&pipeline::invert(&pipeline::OKLAB_M1_SRGB)),
            m2: f32m(&pipeline::OKLAB_M2),
            m2_inv: f32m(&pipeline::invert(&pipeline::OKLAB_M2)),
        }
    }
    /// sRGB tuyến tính (0..1) -> Oklab.
    fn lab(&self, srgb: [f32; 3]) -> [f32; 3] {
        mv(&self.m2, mv(&self.m1, srgb).map(f32::cbrt))
    }
    /// Oklab -> Rec.2020 tuyến tính.
    fn rec2020(&self, lab: [f32; 3]) -> [f32; 3] {
        mv(&self.from_srgb, mv(&self.m1_inv, mv(&self.m2_inv, lab).map(|v| v * v * v)))
    }
}

/// Một điểm ảnh hiển thị đã phân tích.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Px {
    /// Từng kênh Rec.2020 theo thang cảm nhận (toạ độ của đường cong tông).
    p: [f32; 3],
    /// Độ sáng cảm nhận Y^(1/2.2).
    pub(crate) lum: f32,
    pub(crate) lab: [f32; 3],
    pub(crate) chroma: f32,
    hue_deg: f32,
    /// Có kênh sRGB bị cắt (trắng cháy, hoặc màu rực ngoài gam sRGB).
    pub(crate) clipped: bool,
}

fn analyse(o: &Oklab, rgb: [f32; 3]) -> Px {
    let rgb = rgb.map(|v| if v.is_finite() { v } else { 0.0 });
    let srgb = mv(&o.to_srgb, rgb);
    let clipped = srgb.iter().any(|&v| v >= 0.995);
    let srgb = srgb.map(|v| v.clamp(0.0, 1.0));
    let y = LUMA_SRGB[0] * srgb[0] + LUMA_SRGB[1] * srgb[1] + LUMA_SRGB[2] * srgb[2];
    let lab = o.lab(srgb);
    let mut hue_deg = lab[2].atan2(lab[1]).to_degrees();
    if hue_deg < 0.0 {
        hue_deg += 360.0;
    }
    Px {
        p: rgb.map(|v| v.clamp(0.0, 1.0).powf(1.0 / PERCEPTUAL_GAMMA)),
        lum: y.powf(1.0 / PERCEPTUAL_GAMMA),
        lab,
        chroma: lab[1].hypot(lab[2]),
        hue_deg,
        clipped,
    }
}

fn analyse_all(o: &Oklab, rgb: &[f32]) -> Vec<Px> {
    rgb.par_chunks_exact(3).map(|v| analyse(o, [v[0], v[1], v[2]])).collect()
}

pub(crate) fn develop(o: &Oklab, src: &[f32], p: &EditParams) -> Vec<Px> {
    let c = DevelopConstants::from_params(p);
    src.par_chunks_exact(3).map(|v| analyse(o, c.apply([v[0], v[1], v[2]]))).collect()
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Ảnh mẫu đã phân tích. `paired`: cùng kích thước và thứ tự với ảnh develop (cùng cảnh).
struct Target {
    px: Vec<Px>,
    paired: bool,
    /// Trọng số "gần xám" cố định cho từng điểm của ảnh develop khi cân trắng: chọn một lần (theo
    /// ảnh mẫu nếu ghép cặp, theo ảnh develop ban đầu nếu không) để tập điểm không trôi theo chính
    /// nhiệt độ đang thử.
    neutral: Vec<f32>,
}

impl Target {
    fn limits(&self) -> &'static Limits {
        if self.paired {
            &PAIRED
        } else {
            &LOOSE
        }
    }
}

/// Ảnh mẫu xoay `rot` × 90° theo chiều kim đồng hồ rồi lấy mẫu song tuyến về `w`×`h`.
fn resample_rotated(r: &Reference, rot: u8, w: usize, h: usize) -> Vec<f32> {
    let (rw, rh) = (r.width as usize, r.height as usize);
    let (tw, th) = if rot % 2 == 1 { (rh, rw) } else { (rw, rh) };
    let at = |x: usize, y: usize, c: usize| r.rgb[(y * rw + x) * 3 + c];
    let mut out = vec![0f32; w * h * 3];
    out.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let u = ((x as f32 + 0.5) * tw as f32 / w as f32 - 0.5).clamp(0.0, (tw - 1) as f32);
            let v = ((y as f32 + 0.5) * th as f32 / h as f32 - 0.5).clamp(0.0, (th - 1) as f32);
            let (sx, sy) = match rot {
                0 => (u, v),
                1 => (v, (rh - 1) as f32 - u),
                2 => ((rw - 1) as f32 - u, (rh - 1) as f32 - v),
                _ => ((rw - 1) as f32 - v, u),
            };
            let (x0, y0) = (sx.floor() as usize, sy.floor() as usize);
            let (x1, y1) = ((x0 + 1).min(rw - 1), (y0 + 1).min(rh - 1));
            let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
            for c in 0..3 {
                let top = at(x0, y0, c) * (1.0 - fx) + at(x1, y0, c) * fx;
                let bottom = at(x0, y1, c) * (1.0 - fx) + at(x1, y1, c) * fx;
                row[x * 3 + c] = top * (1.0 - fy) + bottom * fy;
            }
        }
    });
    out
}

/// Hệ số tương quan Pearson.
fn correlation(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len()).max(1) as f64;
    let (ma, mb) = (a.iter().map(|&v| v as f64).sum::<f64>() / n, b.iter().map(|&v| v as f64).sum::<f64>() / n);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (&x, &y) in a.iter().zip(b) {
        let (dx, dy) = (x as f64 - ma, y as f64 - mb);
        sab += dx * dy;
        saa += dx * dx;
        sbb += dy * dy;
    }
    if saa <= 0.0 || sbb <= 0.0 {
        0.0
    } else {
        (sab / (saa * sbb).sqrt()) as f32
    }
}

/// Ảnh mẫu là cùng cảnh với ảnh RAW (JPEG máy ảnh, có thể bị xoay)? Thử 4 hướng, so độ sáng.
fn align(o: &Oklab, cur: &[Px], w: usize, h: usize, r: &Reference) -> Option<Vec<Px>> {
    let aspect = w as f32 / h.max(1) as f32;
    let lum: Vec<f32> = cur.iter().map(|x| x.lum).collect();
    let mut best: Option<(f32, Vec<Px>)> = None;
    for rot in 0..4u8 {
        let (rw, rh) = if rot % 2 == 1 { (r.height, r.width) } else { (r.width, r.height) };
        if ((rw as f32 / rh.max(1) as f32) / aspect - 1.0).abs() > 0.04 {
            continue;
        }
        let px = analyse_all(o, &resample_rotated(r, rot, w, h));
        let c = correlation(&lum, &px.iter().map(|x| x.lum).collect::<Vec<_>>());
        if c > best.as_ref().map_or(0.9, |b| b.0) {
            best = Some((c, px));
        }
    }
    best.map(|b| b.1)
}

/// Trọng số "gần xám" cho cân trắng và ám màu: màu càng rực càng ít ảnh hưởng.
#[inline]
fn neutral_weight(x: &Px) -> f32 {
    if x.clipped {
        0.0
    } else {
        (-x.chroma / 0.05).exp()
    }
}

/// Ánh màu trung bình (a, b) của vùng gần xám trong một khoảng độ sáng, tổng trọng số (theo tỉ lệ
/// số điểm ảnh) và trung bình từng kênh cảm nhận.
struct Cast {
    ab: [f32; 2],
    weight: f32,
    p: [f32; 3],
}

#[derive(Default)]
struct CastAcc {
    w: f64,
    a: f64,
    b: f64,
    p: [f64; 3],
}

impl CastAcc {
    fn add(&mut self, k: f32, x: &Px) {
        let k = k as f64;
        self.w += k;
        self.a += k * x.lab[1] as f64;
        self.b += k * x.lab[2] as f64;
        for c in 0..3 {
            self.p[c] += k * x.p[c] as f64;
        }
    }
    fn finish(self, n: usize) -> Option<Cast> {
        let w = self.w;
        (w > 1e-9).then(|| Cast {
            ab: [(self.a / w) as f32, (self.b / w) as f32],
            weight: (w / n.max(1) as f64) as f32,
            p: self.p.map(|v| (v / w) as f32),
        })
    }
}

/// Ánh màu của ảnh develop và ảnh mẫu trong khoảng độ sáng [lo, hi). Ghép cặp: cùng các điểm ảnh
/// ở cả hai (chọn theo độ sáng của ảnh mẫu).
fn casts(cur: &[Px], t: &Target, lo: f32, hi: f32, fixed: bool) -> Option<(Cast, Cast)> {
    let (mut s, mut r) = (CastAcc::default(), CastAcc::default());
    if t.paired {
        for (c, x) in cur.iter().zip(&t.px) {
            if x.lum >= lo && x.lum < hi && !c.clipped {
                let k = neutral_weight(x);
                s.add(k, c);
                r.add(k, x);
            }
        }
    } else {
        for (i, c) in cur.iter().enumerate().filter(|(_, x)| x.lum >= lo && x.lum < hi) {
            s.add(if fixed { t.neutral[i] } else { neutral_weight(c) }, c);
        }
        for x in t.px.iter().filter(|x| x.lum >= lo && x.lum < hi) {
            r.add(neutral_weight(x), x);
        }
    }
    Some((s.finish(cur.len())?, r.finish(t.px.len())?))
}

/// Bước 1: cân trắng: Gauss-Newton trên (nhiệt độ, tint) cho ánh màu của vùng tông giữa.
fn fit_white_balance(o: &Oklab, src: &[f32], p: &mut EditParams, t: &Target) {
    let measure = |temp: f32, tint: f32| {
        let q = EditParams { temperature: temp, tint, ..p.clone() };
        casts(&develop(o, src, &q), t, 0.15, 0.95, true)
            .filter(|(s, r)| s.weight > 0.01 && r.weight > 0.01)
            .map(|(s, r)| [s.ab[0] - r.ab[0], s.ab[1] - r.ab[1]])
    };
    const H: f32 = 8.0;
    let lim = t.limits();
    let (mut temp, mut tint) = (p.temperature, p.tint);
    for _ in 0..6 {
        let (Some(f0), Some(ft), Some(fi)) = (measure(temp, tint), measure(temp + H, tint), measure(temp, tint + H))
        else {
            return;
        };
        let j = [[(ft[0] - f0[0]) / H, (fi[0] - f0[0]) / H], [(ft[1] - f0[1]) / H, (fi[1] - f0[1]) / H]];
        let r = [-f0[0], -f0[1]];
        let det = j[0][0] * j[1][1] - j[0][1] * j[1][0];
        if det.abs() < 1e-12 {
            break;
        }
        let dt = ((r[0] * j[1][1] - r[1] * j[0][1]) / det).clamp(-60.0, 60.0);
        let dti = ((j[0][0] * r[1] - j[1][0] * r[0]) / det).clamp(-40.0, 40.0);
        let nt =
            (temp + dt).clamp(lim.temp.0.max(pipeline::TEMPERATURE_MIN), lim.temp.1.min(pipeline::TEMPERATURE_MAX) - H);
        let nti = (tint + dti).clamp(-lim.tint, lim.tint - H);
        let moved = (nt - temp).abs() + (nti - tint).abs();
        (temp, tint) = (nt, nti);
        if moved < 0.3 {
            break;
        }
    }
    p.temperature = temp.round();
    p.tint = tint.round();
}

fn quantiles(px: &[Px]) -> [f32; QUANTILES.len()] {
    let mut l: Vec<f32> = px.iter().map(|x| x.lum).collect();
    l.sort_unstable_by(f32::total_cmp);
    let n = l.len().max(1);
    QUANTILES.map(|q| l.get(((q * (n - 1) as f32).round() as usize).min(n - 1)).copied().unwrap_or(q))
}

/// Đường cong từ các cặp (vào, ra): bỏ điểm sát nhau hoặc sát hai đầu, giới hạn độ dốc để không
/// tạo dải hay đảo tông, ngoại suy hai đầu với độ dốc 1 (giữ được đen "matte" của ảnh mẫu).
fn curve_from_pairs(xs: &[f32], ys: &[f32], slope: (f32, f32)) -> Vec<[f32; 2]> {
    let mut pts: Vec<[f32; 2]> = Vec::new();
    for (&x, &y) in xs.iter().zip(ys) {
        if !(0.02..=0.98).contains(&x) || pts.last().is_some_and(|l| x - l[0] < 0.03) {
            continue;
        }
        pts.push([x, y]);
    }
    let Some((&first, &last)) = pts.first().zip(pts.last()) else { return identity_curve() };
    let mut out = vec![[0.0, (first[1] - first[0]).clamp(0.0, 0.2)]];
    out.extend(pts);
    out.push([1.0, (last[1] + 1.0 - last[0]).clamp(0.8, 1.0)]);
    for i in 1..out.len() {
        let dx = out[i][0] - out[i - 1][0];
        let prev = out[i - 1][1];
        out[i][1] = out[i][1].clamp(prev + slope.0 * dx, prev + slope.1 * dx).min(1.0);
    }
    sanitize_curve(&out.iter().map(|p| [p[0], (p[1] * 1000.0).round() / 1000.0]).collect::<Vec<_>>())
}

/// Bước 2: tông: điểm của đường cong RGB đặt tại phân vị độ sáng, tinh chỉnh vài lượt vì đường cong
/// áp từng kênh chứ không phải lên độ sáng.
fn fit_tone(o: &Oklab, src: &[f32], p: &mut EditParams, t: &Target) {
    let pick: Vec<usize> = if t.paired { (0..QUANTILES.len()).collect() } else { LOOSE_QUANTILES.to_vec() };
    let sel = |q: [f32; QUANTILES.len()]| pick.iter().map(|&i| q[i]).collect::<Vec<f32>>();
    let slope = t.limits().slope;
    let target = sel(quantiles(&t.px));
    p.curve.rgb = identity_curve();
    let xs = sel(quantiles(&develop(o, src, p)));
    let mut ys = target.clone();
    p.curve.rgb = curve_from_pairs(&xs, &ys, slope);
    for _ in 0..3 {
        let got = sel(quantiles(&develop(o, src, p)));
        for i in 0..ys.len() {
            ys[i] += 0.8 * (target[i] - got[i]);
        }
        p.curve.rgb = curve_from_pairs(&xs, &ys, slope);
    }
}

/// Bước 3: ám màu theo vùng sáng: độ lệch (a, b) còn lại ở mỗi vùng thành điểm trên đường cong R, G, B.
fn fit_split_tone(o: &Oklab, src: &[f32], p: &mut EditParams, t: &Target) {
    let mut offsets = [[0f32; 3]; ZONES.len()];
    let mut xs: [Option<[f32; 3]>; ZONES.len()] = [None; ZONES.len()];
    for pass in 0..2 {
        let cur = develop(o, src, p);
        for (z, &(lo, hi)) in ZONES.iter().enumerate() {
            let Some((s, r)) = casts(&cur, t, lo, hi, false) else { continue };
            if s.weight < 0.02 || r.weight < 0.02 {
                continue;
            }
            // Toạ độ vào giữ cố định từ lượt đầu (đường cong là hàm của giá trị trước bước này).
            xs[z].get_or_insert(s.p);
            if pass == 0 && (r.ab[0] - s.ab[0]).hypot(r.ab[1] - s.ab[1]) < 0.002 {
                continue;
            }
            let lin = s.p.map(|v| v.powf(PERCEPTUAL_GAMMA));
            let srgb = mv(&o.to_srgb, lin).map(|v| v.clamp(0.0, 1.0));
            let lab = o.lab(srgb);
            let want = o
                .rec2020([lab[0], lab[1] + r.ab[0] - s.ab[0], lab[2] + r.ab[1] - s.ab[1]])
                .map(|v| v.clamp(0.0, 1.0).powf(1.0 / PERCEPTUAL_GAMMA));
            for c in 0..3 {
                offsets[z][c] = (offsets[z][c] + want[c] - s.p[c]).clamp(-0.06, 0.06);
            }
        }
        let mut chans = [identity_curve(), identity_curve(), identity_curve()];
        for (c, curve) in chans.iter_mut().enumerate() {
            let mut pts = vec![[0.0, 0.0]];
            for z in 0..ZONES.len() {
                if let Some(x) = xs[z] {
                    if offsets[z][c].abs() > 1e-3 && x[c] > 0.03 && x[c] < 0.97 {
                        pts.push([x[c], ((x[c] + offsets[z][c]).clamp(0.0, 1.0) * 1000.0).round() / 1000.0]);
                    }
                }
            }
            pts.push([1.0, 1.0]);
            pts.sort_by(|a, b| a[0].total_cmp(&b[0]));
            // Các vùng phải cách nhau đủ xa, nếu không bỏ điểm sau (tránh dốc đứng).
            pts.dedup_by(|b, a| b[0] - a[0] < 0.08 && b[0] < 1.0);
            *curve = sanitize_curve(&pts);
        }
        let [red, green, blue] = chans;
        p.curve = ToneCurve { rgb: p.curve.rgb.clone(), red, green, blue };
    }
}

/// Hai dải kề nhau và tỉ lệ trộn cho một sắc độ (khớp `HslConstants::band_mix`).
fn band_mix(hue_deg: f32) -> (usize, usize, f32) {
    let n = HSL_BANDS;
    for i in 0..n {
        let c0 = HSL_CENTERS_DEG[i];
        let mut c1 = HSL_CENTERS_DEG[(i + 1) % n];
        if c1 < c0 {
            c1 += 360.0;
        }
        let h = if hue_deg < c0 { hue_deg + 360.0 } else { hue_deg };
        if h >= c0 && h < c1 {
            return (i, (i + 1) % n, smoothstep(0.0, 1.0, (h - c0) / (c1 - c0)));
        }
    }
    (0, 1, 0.0)
}

/// Trọng số "có màu rõ" (khớp ngưỡng của HSL: màu gần xám không thuộc dải nào).
#[inline]
fn colour_weight(x: &Px) -> f32 {
    if x.clipped || x.lum < 0.08 || x.lum > 0.97 {
        0.0
    } else {
        smoothstep(0.03, 0.08, x.chroma)
    }
}

/// Tổng có trọng số của một tập điểm ảnh (một dải, hoặc mọi màu): chroma, độ sáng Oklab, và
/// vector sắc độ của ảnh develop (s) và ảnh mẫu (r).
#[derive(Debug, Clone, Copy, Default)]
struct ColourAcc {
    ws: f64,
    wr: f64,
    cs: f64,
    cr: f64,
    ls: f64,
    lr: f64,
    hs: [f64; 2],
    hr: [f64; 2],
    /// Ghép cặp: tổng vector của độ lệch sắc độ (mẫu − develop).
    dh: [f64; 2],
}

/// Độ lệch đo được của một tập màu: độ phủ (phần nhỏ hơn của hai ảnh), xoay sắc (độ), tỉ lệ
/// chroma và tỉ lệ độ sáng (mẫu / develop).
#[derive(Debug, Clone, Copy)]
struct ColourDelta {
    cov: f32,
    dh: f32,
    sat: f32,
    lum: f32,
}

fn unit(deg: f32) -> [f64; 2] {
    let (s, c) = (deg as f64).to_radians().sin_cos();
    [c, s]
}

impl ColourAcc {
    /// Thêm điểm `x` với trọng số `k`: của ảnh develop (`own`, kèm điểm cùng chỗ của ảnh mẫu nếu
    /// ghép cặp) hoặc của ảnh mẫu.
    fn add(&mut self, k: f32, x: &Px, own: bool, pair: Option<&Px>) {
        let kw = k as f64;
        if kw <= 0.0 {
            return;
        }
        if own {
            let h = unit(x.hue_deg);
            self.ws += kw;
            self.cs += kw * x.chroma as f64;
            self.ls += kw * x.lab[0] as f64;
            self.hs = [self.hs[0] + kw * h[0], self.hs[1] + kw * h[1]];
        }
        let Some(r) = pair.or((!own).then_some(x)) else { return };
        let hr = unit(r.hue_deg);
        self.wr += kw;
        self.cr += kw * r.chroma as f64;
        self.lr += kw * r.lab[0] as f64;
        self.hr = [self.hr[0] + kw * hr[0], self.hr[1] + kw * hr[1]];
        if pair.is_some() {
            // Sắc độ của điểm gần xám trong ảnh mẫu không có nghĩa: giảm dần trọng số.
            let kh = kw * smoothstep(0.02, 0.05, r.chroma) as f64;
            let d = unit(r.hue_deg - x.hue_deg);
            self.dh = [self.dh[0] + kh * d[0], self.dh[1] + kh * d[1]];
        }
    }

    fn delta(&self, ns: usize, nr: usize, paired: bool) -> Option<ColourDelta> {
        if self.ws <= 1e-9 || self.wr <= 1e-9 || self.cs <= 0.0 || self.ls <= 0.0 {
            return None;
        }
        let dh = if paired {
            self.dh[1].atan2(self.dh[0]).to_degrees()
        } else {
            let d = self.hr[1].atan2(self.hr[0]).to_degrees() - self.hs[1].atan2(self.hs[0]).to_degrees();
            (d + 540.0).rem_euclid(360.0) - 180.0
        };
        Some(ColourDelta {
            cov: ((self.ws / ns.max(1) as f64).min(self.wr / nr.max(1) as f64)) as f32,
            dh: dh as f32,
            sat: ((self.cr / self.wr) / (self.cs / self.ws)) as f32,
            lum: ((self.lr / self.wr) / (self.ls / self.ws)) as f32,
        })
    }
}

/// Độ lệch màu chung và theo từng dải HSL. Ghép cặp: dải theo sắc độ của ảnh develop, so với cùng
/// điểm ảnh trong ảnh mẫu.
fn colour_deltas(cur: &[Px], t: &Target) -> (Option<ColourDelta>, [Option<ColourDelta>; HSL_BANDS]) {
    let mut all = ColourAcc::default();
    let mut bands = [ColourAcc::default(); HSL_BANDS];
    let mut add = |x: &Px, k: f32, own: bool, pair: Option<&Px>| {
        let (i, j, tb) = band_mix(x.hue_deg);
        all.add(k, x, own, pair);
        bands[i].add(k * (1.0 - tb), x, own, pair);
        bands[j].add(k * tb, x, own, pair);
    };
    if t.paired {
        for (c, r) in cur.iter().zip(&t.px) {
            if !r.clipped && r.lum > 0.04 {
                add(c, colour_weight(c), true, Some(r));
            }
        }
    } else {
        for c in cur {
            add(c, colour_weight(c), true, None);
        }
        for r in &t.px {
            add(r, colour_weight(r), false, None);
        }
    }
    let (ns, nr) = (cur.len(), t.px.len());
    (all.delta(ns, nr, t.paired), bands.map(|b| b.delta(ns, nr, t.paired)))
}

/// Bước 4: bão hoà chung, rồi HSL theo dải (vài lượt, vì xoay sắc làm điểm ảnh đổi dải).
fn fit_colour(o: &Oklab, src: &[f32], p: &mut EditParams, t: &Target) {
    let lim = t.limits();
    if let (Some(d), _) = colour_deltas(&develop(o, src, p), t) {
        if d.cov > 0.02 {
            p.saturation = ((d.sat - 1.0) * 100.0).clamp(-lim.sat, lim.sat).round();
        }
    }
    for _ in 0..3 {
        let (_, bands) = colour_deltas(&develop(o, src, p), t);
        for (i, d) in bands.iter().enumerate() {
            let Some(d) = d else { continue };
            let conf = smoothstep(lim.cover.0, lim.cover.1, d.cov);
            if conf <= 0.0 {
                continue;
            }
            let (hue_lim, sat_lim, lum_lim) = if i == SKIN_BAND { lim.skin } else { lim.band };
            let hue = p.hsl.hue[i] + conf * d.dh / HSL_MAX_HUE_SHIFT_DEG * 100.0;
            let sat = ((1.0 + p.hsl.saturation[i] / 100.0) * d.sat.max(0.01).powf(conf) - 1.0) * 100.0;
            let lum = ((1.0 + 0.5 * p.hsl.luminance[i] / 100.0) * d.lum.max(0.01).powf(conf) - 1.0) * 200.0;
            p.hsl.hue[i] = hue.clamp(-hue_lim, hue_lim);
            p.hsl.saturation[i] = sat.clamp(-sat_lim, sat_lim);
            p.hsl.luminance[i] = lum.clamp(-lum_lim, lum_lim);
        }
    }
    for v in p.hsl.hue.iter_mut().chain(&mut p.hsl.saturation).chain(&mut p.hsl.luminance) {
        *v = v.round();
    }
}

/// Học màu: tham số mới cho ảnh `src` (ảnh nền tuyến tính cảnh, đã thu nhỏ còn khoảng
/// `LEARN_EDGE`) để giống `reference`. Giữ phơi sáng, tương phản, vùng sáng/tối, làm nét, ống kính,
/// mặt nạ… của `base`; thay cân trắng, đường cong, HSL, bão hoà, vibrance.
pub fn learn(src: &LinearImage, base: &EditParams, reference: &Reference) -> EditParams {
    learn_with_info(src, base, reference).0
}

/// Như `learn`, kèm cho biết ảnh mẫu có được ghép khớp từng điểm (cùng cảnh) hay không.
pub fn learn_with_info(src: &LinearImage, base: &EditParams, reference: &Reference) -> (EditParams, bool) {
    let o = Oklab::new();
    let mut p = EditParams {
        temperature: 0.0,
        tint: 0.0,
        curve: ToneCurve::default(),
        hsl: Hsl::default(),
        saturation: 0.0,
        vibrance: 0.0,
        ..base.sanitized()
    };
    // Chỉ học màu toàn cục: bỏ mặt nạ cho các lần develop thử.
    let masks = std::mem::take(&mut p.masks);
    if reference.rgb.is_empty() || src.data.is_empty() {
        p.masks = masks;
        return (p, false);
    }
    let (w, h) = (src.width as usize, src.height as usize);
    let src = &src.data;
    let start = develop(&o, src, &p);
    let aligned = align(&o, &start, w, h, reference);
    let paired = aligned.is_some();
    let neutral = start.iter().map(neutral_weight).collect();
    let t = Target { px: aligned.unwrap_or_else(|| analyse_all(&o, &reference.rgb)), paired, neutral };
    fit_white_balance(&o, src, &mut p, &t);
    fit_tone(&o, src, &mut p, &t);
    fit_split_tone(&o, src, &mut p, &t);
    fit_colour(&o, src, &mut p, &t);
    // Bão hoà/HSL làm đổi độ sáng một chút: khớp tông lại lần cuối.
    fit_tone(&o, src, &mut p, &t);
    p.masks = masks;
    (p.sanitized(), paired)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ảnh cảnh tổng hợp: lưới độ sáng × sắc độ × độ bão hoà, 1/3 là xám.
    fn scene() -> LinearImage {
        let (w, h) = (96u32, 64u32);
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let l = 0.004 * 2f32.powf(y as f32 / h as f32 * 9.0);
                let hue = x as f32 / w as f32 * std::f32::consts::TAU * 3.0;
                let s = if x % 3 == 0 { 0.0 } else { 0.15 + 0.5 * ((x / 3 + y) % 4) as f32 / 4.0 };
                let tw = std::f32::consts::TAU / 3.0;
                data.extend([hue, hue - tw, hue + tw].map(|a| l * (1.0 + s * a.cos())));
            }
        }
        LinearImage { width: w, height: h, data }
    }

    fn render(src: &LinearImage, p: &EditParams) -> Reference {
        let c = DevelopConstants::from_params(p);
        let rgb = src.data.as_chunks::<3>().0.iter().flat_map(|v| c.apply(*v)).collect();
        Reference { width: src.width, height: src.height, rgb }
    }

    fn mean_abs_diff(a: &Reference, b: &Reference) -> f32 {
        let enc = |v: f32| pipeline::srgb_oetf(v);
        a.rgb.iter().zip(&b.rgb).map(|(x, y)| (enc(*x) - enc(*y)).abs()).sum::<f32>() / a.rgb.len() as f32
    }

    #[test]
    fn learning_own_rendering_is_nearly_neutral() {
        let src = scene();
        let base = EditParams { sharpen: 0.0, ..Default::default() };
        let learned = learn(&src, &base, &render(&src, &base));
        assert!(learned.temperature.abs() <= 3.0 && learned.tint.abs() <= 3.0, "{learned:?}");
        assert!(learned.saturation.abs() <= 3.0, "{}", learned.saturation);
        assert!(learned.hsl.hue.iter().chain(&learned.hsl.saturation).all(|v| v.abs() <= 4.0), "{:?}", learned.hsl);
        for p in &learned.curve.rgb {
            assert!((p[1] - p[0]).abs() < 0.03, "{:?}", learned.curve.rgb);
        }
    }

    #[test]
    fn learns_white_balance_tone_and_saturation() {
        let src = scene();
        let base = EditParams { sharpen: 0.0, ..Default::default() };
        let look = EditParams {
            temperature: 35.0,
            tint: -12.0,
            saturation: 30.0,
            curve: ToneCurve { rgb: vec![[0.0, 0.06], [0.3, 0.26], [0.7, 0.8], [1.0, 1.0]], ..Default::default() },
            ..base.clone()
        };
        let target = render(&src, &look);
        let learned = learn(&src, &base, &target);
        assert!((learned.temperature - 35.0).abs() < 12.0, "nhiệt độ {}", learned.temperature);
        assert!((learned.tint + 12.0).abs() < 10.0, "tint {}", learned.tint);
        assert!(learned.saturation > 10.0, "bão hoà {}", learned.saturation);
        let before = mean_abs_diff(&render(&src, &base), &target);
        let after = mean_abs_diff(&render(&src, &learned), &target);
        assert!(after < before * 0.35 && after < 0.02, "trước {before}, sau {after}");
    }

    /// Ảnh mẫu xoay 90° theo chiều kim đồng hồ.
    fn rotate_cw(r: &Reference) -> Reference {
        let (w, h) = (r.width as usize, r.height as usize);
        let mut rgb = vec![0f32; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                // Điểm (x, y) của ảnh gốc nằm ở (h-1-y, x) của ảnh xoay (rộng h).
                let d = (x * h + (h - 1 - y)) * 3;
                rgb[d..d + 3].copy_from_slice(&r.rgb[(y * w + x) * 3..(y * w + x) * 3 + 3]);
            }
        }
        Reference { width: r.height, height: r.width, rgb }
    }

    fn film_look(base: &EditParams) -> EditParams {
        EditParams {
            temperature: 20.0,
            tint: 8.0,
            saturation: -25.0,
            curve: ToneCurve { rgb: vec![[0.0, 0.08], [0.5, 0.52], [1.0, 0.95]], ..Default::default() },
            ..base.clone()
        }
    }

    #[test]
    fn rotated_camera_jpeg_is_aligned_and_matched() {
        let src = scene();
        let base = EditParams { sharpen: 0.0, ..Default::default() };
        let target = render(&src, &film_look(&base));
        let (learned, paired) = learn_with_info(&src, &base, &rotate_cw(&target));
        assert!(paired);
        let after = mean_abs_diff(&render(&src, &learned), &target);
        assert!(after < 0.015, "{after}");
    }

    #[test]
    fn different_scene_uses_statistics_with_gentle_limits() {
        // Cùng màu nhưng xáo trộn vị trí: không ghép cặp được, vẫn học ra hướng đúng, trong giới hạn.
        let src = scene();
        let base = EditParams { sharpen: 0.0, ..Default::default() };
        let target = render(&src, &film_look(&base));
        let n = target.rgb.len() / 3;
        let mut rgb = Vec::with_capacity(target.rgb.len());
        for i in 0..n {
            let j = (i * 7919) % n;
            rgb.extend_from_slice(&target.rgb[j * 3..j * 3 + 3]);
        }
        let shuffled = Reference { width: target.width, height: target.height, rgb };
        let (learned, paired) = learn_with_info(&src, &base, &shuffled);
        assert!(!paired);
        assert!(learned.saturation < -10.0 && learned.saturation >= -LOOSE.sat, "{}", learned.saturation);
        assert!(learned.temperature > 0.0 && learned.temperature <= LOOSE.temp.1, "{}", learned.temperature);
        // Đen được nâng lên như ảnh mẫu.
        assert!(learned.curve.rgb[0][1] > 0.03, "{:?}", learned.curve.rgb);
        let before = mean_abs_diff(&render(&src, &base), &target);
        let after = mean_abs_diff(&render(&src, &learned), &target);
        assert!(after < before * 0.6, "trước {before}, sau {after}");
    }

    #[test]
    fn keeps_non_colour_params_and_masks() {
        let src = scene();
        let base = EditParams {
            exposure: 0.7,
            contrast: 20.0,
            temperature: 50.0,
            masks: vec![crate::masks::Mask::default()],
            ..Default::default()
        };
        let learned = learn(&src, &base, &render(&src, &EditParams::default()));
        assert_eq!((learned.exposure, learned.contrast, learned.masks.len()), (0.7, 20.0, 1));
    }

    #[test]
    fn band_missing_in_reference_is_left_alone() {
        // Ảnh mẫu chỉ có màu lam/lơ: dải đỏ, cam, vàng không được đụng tới.
        let src = scene();
        let base = EditParams { sharpen: 0.0, ..Default::default() };
        let o = Oklab::new();
        let blue: Vec<f32> = render(&src, &base)
            .rgb
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|v| {
                let h = analyse(&o, **v).hue_deg;
                (190.0..270.0).contains(&h)
            })
            .flat_map(|v| [v[0] * 0.9, v[1], v[2] * 1.1])
            .collect();
        let n = blue.len() as u32 / 3;
        let learned = learn(&src, &base, &Reference { width: n, height: 1, rgb: blue });
        for i in 0..3 {
            assert_eq!(learned.hsl.hue[i], 0.0, "{:?}", learned.hsl);
            assert_eq!(learned.hsl.saturation[i], 0.0, "{:?}", learned.hsl);
        }
    }

    #[test]
    fn reference_from_png_bytes_and_letterbox_trim() {
        let mut img = image::RgbImage::from_pixel(200, 120, image::Rgb([118, 118, 118]));
        for y in (0..15).chain(105..120) {
            for x in 0..200 {
                img.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let r = Reference::from_bytes(&png).unwrap();
        // Viền đen bị cắt: mọi điểm còn lại là xám 18%.
        assert!(r.rgb.iter().all(|v| (v - 0.18).abs() < 0.01), "{:?}", &r.rgb[..6]);
        assert!(Reference::from_bytes(b"not an image").is_err());
    }
}
