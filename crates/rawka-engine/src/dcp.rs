//! Hồ sơ màu máy ảnh DCP (DNG Camera Profile, đặc tả DNG 1.6 chương 6).
//!
//! Một DCP có ma trận màu (`ColorMatrix`, XYZ -> camera) và thường cả `ForwardMatrix` (camera đã
//! cân trắng -> XYZ D50) cho hai nguồn sáng hiệu chuẩn, cùng các bảng chỉnh màu 2D/3D theo HSV
//! (`HueSatMap`, `LookTable`) áp trong không gian ProPhoto tuyến tính.
//!
//! Áp hồ sơ:
//!   1. Điểm trắng của ảnh: từ cân trắng "as shot" (camera neutral), lặp: nhiệt độ màu -> nội suy
//!      ma trận -> XYZ của neutral -> nhiệt độ màu mới, đến khi hội tụ.
//!   2. Nội suy ma trận và bảng theo 1/nhiệt độ màu giữa hai nguồn sáng hiệu chuẩn.
//!   3. camera (đã cân trắng) -> XYZ D50 -> ProPhoto tuyến tính -> HueSatMap -> LookTable
//!      -> XYZ D50 -> (Bradford) D65 -> Rec.2020.
//!
//! Chưa áp `ProfileToneCurve` / `BaselineExposureOffset`: Rawka dùng đường tông sigmoid riêng.
//! Ảnh giải mã đã ở Rec.2020 (ma trận của LibRaw), nên trước hết đổi ngược về camera đã cân trắng
//! bằng nghịch đảo ma trận đó (phép tuyến tính, không mất dữ liệu).

use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

type Mat3 = [[f64; 3]; 3];

fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

fn mul_vec(a: &Mat3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i][0] * v[0] + a[i][1] * v[1] + a[i][2] * v[2])
}

fn inv(m: &Mat3) -> Option<Mat3> {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.abs() < 1e-12 {
        return None;
    }
    let k = 1.0 / det;
    Some([
        [(e * i - f * h) * k, (c * h - b * i) * k, (b * f - c * e) * k],
        [(f * g - d * i) * k, (a * i - c * g) * k, (c * d - a * f) * k],
        [(d * h - e * g) * k, (b * g - a * h) * k, (a * e - b * d) * k],
    ])
}

fn diag(v: [f64; 3]) -> Mat3 {
    [[v[0], 0.0, 0.0], [0.0, v[1], 0.0], [0.0, 0.0, v[2]]]
}

fn lerp_mat(a: &Mat3, b: &Mat3, w: f64) -> Mat3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = a[i][j] * w + b[i][j] * (1.0 - w);
        }
    }
    r
}

const D50: [f64; 3] = [0.96422, 1.0, 0.82521];
const D65: [f64; 3] = [0.95047, 1.0, 1.08883];

/// ProPhoto (ROMM) tuyến tính -> XYZ D50.
const PROPHOTO_TO_XYZ: Mat3 =
    [[0.7976749, 0.1351917, 0.0313534], [0.2880402, 0.7118741, 0.0000857], [0.0, 0.0, 0.8252100]];
/// XYZ D65 -> Rec.2020 tuyến tính.
const XYZ_TO_REC2020: Mat3 =
    [[1.7166512, -0.3556708, -0.2533663], [-0.6666844, 1.6164812, 0.0157685], [0.0176399, -0.0427706, 0.9421031]];

/// Thích nghi sắc Bradford từ điểm trắng `src` sang `dst` (XYZ).
fn bradford(src: [f64; 3], dst: [f64; 3]) -> Mat3 {
    const B: Mat3 = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    let bi = inv(&B).expect("ma trận Bradford khả nghịch");
    let s = mul_vec(&B, src);
    let d = mul_vec(&B, dst);
    mul(&bi, &mul(&diag([d[0] / s[0], d[1] / s[1], d[2] / s[2]]), &B))
}

/// Nhiệt độ màu (K) của nguồn sáng EXIF LightSource.
fn illuminant_cct(code: u16) -> Option<f64> {
    Some(match code {
        1 | 4 | 9 => 5500.0, // ánh sáng ngày, đèn flash, trời đẹp
        2 | 14 => 4150.0,    // huỳnh quang, huỳnh quang trắng lạnh
        3 => 2850.0,         // đèn sợi đốt
        10 => 6500.0,        // trời mây
        11 => 7500.0,        // bóng râm
        12 => 6430.0,        // huỳnh quang ánh sáng ngày
        13 => 5000.0,        // huỳnh quang trắng ngày
        15 => 3450.0,        // huỳnh quang trắng
        17 => 2856.0,        // chuẩn A
        18 => 4874.0,        // chuẩn B
        19 => 6774.0,        // chuẩn C
        20 => 5503.0,        // D55
        21 => 6504.0,        // D65
        22 => 7504.0,        // D75
        23 => 5003.0,        // D50
        24 => 3200.0,        // đèn sợi đốt studio ISO
        _ => return None,
    })
}

/// Nhiệt độ màu tương quan từ toạ độ xy (McCamy; đủ chính xác trong 2000–12500 K).
fn xy_to_cct(x: f64, y: f64) -> f64 {
    let n = (x - 0.3320) / (0.1858 - y);
    (449.0 * n.powi(3) + 3525.0 * n.powi(2) + 6823.3 * n + 5520.33).clamp(1500.0, 50000.0)
}

/// Bảng chỉnh màu theo HSV: mỗi ô (dịch sắc độ theo độ, hệ số bão hoà, hệ số độ sáng).
#[derive(Debug, Clone, PartialEq)]
pub struct HsTable {
    pub hue_div: usize,
    pub sat_div: usize,
    pub val_div: usize,
    /// Trục độ sáng mã hoá sRGB (encoding = 1) thay vì tuyến tính.
    pub srgb_val: bool,
    /// Thứ tự: giá trị (ngoài cùng), sắc độ, bão hoà (trong cùng); mỗi ô 3 số.
    pub data: Vec<[f32; 3]>,
}

impl HsTable {
    fn lerp(&self, other: &HsTable, w: f32) -> HsTable {
        let data =
            self.data.iter().zip(&other.data).map(|(a, b)| [0, 1, 2].map(|k| a[k] * w + b[k] * (1.0 - w))).collect();
        HsTable { data, ..self.clone() }
    }

    fn is_identity(&self) -> bool {
        self.data.iter().all(|e| e[0] == 0.0 && e[1] == 1.0 && e[2] == 1.0)
    }

    /// Tra bảng (nội suy tuyến tính, sắc độ vòng tròn) như RefBaselineHueSatMap của DNG SDK.
    #[inline]
    fn lookup(&self, h: f32, s: f32, v: f32) -> [f32; 3] {
        let (hd, sd, vd) = (self.hue_div, self.sat_div, self.val_div);
        let hs = h * hd as f32 / 6.0;
        let ss = s * (sd - 1) as f32;
        let mut h0 = hs as usize;
        let mut s0 = ss as usize;
        s0 = s0.min(sd.saturating_sub(2));
        let mut h1 = h0 + 1;
        if h0 >= hd - 1 {
            h0 = hd - 1;
            h1 = 0;
        }
        let hf = (hs - h0 as f32).clamp(0.0, 1.0);
        let sf = (ss - s0 as f32).clamp(0.0, 1.0);
        let hue_step = sd;
        let at = |vi: usize, hi: usize, si: usize| self.data[vi * hd * sd + hi * hue_step + si];
        let s1 = (s0 + 1).min(sd - 1);
        let plane = |vi: usize| -> [f32; 3] {
            let e00 = at(vi, h0, s0);
            let e01 = at(vi, h1, s0);
            let e10 = at(vi, h0, s1);
            let e11 = at(vi, h1, s1);
            [0, 1, 2].map(|k| {
                let a = e00[k] * (1.0 - hf) + e01[k] * hf;
                let b = e10[k] * (1.0 - hf) + e11[k] * hf;
                a * (1.0 - sf) + b * sf
            })
        };
        if vd < 2 {
            return plane(0);
        }
        let vs = v.clamp(0.0, 1.0) * (vd - 1) as f32;
        let v0 = (vs as usize).min(vd - 2);
        let vf = vs - v0 as f32;
        let (a, b) = (plane(v0), plane(v0 + 1));
        [0, 1, 2].map(|k| a[k] * (1.0 - vf) + b[k] * vf)
    }
}

/// Nội dung của một file DCP (chỉ các phần Rawka dùng).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dcp {
    pub camera_model: String,
    pub name: String,
    pub illuminants: [u16; 2],
    pub color_matrix: [Option<Mat3>; 2],
    pub forward_matrix: [Option<Mat3>; 2],
    pub hue_sat: [Option<HsTable>; 2],
    pub look: Option<HsTable>,
}

struct Reader<'a> {
    b: &'a [u8],
    le: bool,
}

impl Reader<'_> {
    fn u16(&self, o: usize) -> Option<u16> {
        let s: [u8; 2] = self.b.get(o..o + 2)?.try_into().ok()?;
        Some(if self.le { u16::from_le_bytes(s) } else { u16::from_be_bytes(s) })
    }
    fn u32(&self, o: usize) -> Option<u32> {
        let s: [u8; 4] = self.b.get(o..o + 4)?.try_into().ok()?;
        Some(if self.le { u32::from_le_bytes(s) } else { u32::from_be_bytes(s) })
    }
    fn i32(&self, o: usize) -> Option<i32> {
        self.u32(o).map(|v| v as i32)
    }
    fn f32(&self, o: usize) -> Option<f32> {
        self.u32(o).map(f32::from_bits)
    }
}

/// Một mục IFD: kiểu, số phần tử, vị trí dữ liệu.
struct Entry {
    ty: u16,
    count: usize,
    off: usize,
}

fn type_size(ty: u16) -> usize {
    match ty {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 => 4,
        5 | 10 | 12 => 8,
        _ => 0,
    }
}

impl Dcp {
    /// Đọc DCP ("IIRC" / "MMCR"). Trả về `None` nếu không phải DCP hợp lệ.
    pub fn parse(b: &[u8]) -> Option<Dcp> {
        let le = match b.get(0..4)? {
            b"IIRC" => true,
            b"MMCR" => false,
            _ => return None,
        };
        let r = Reader { b, le };
        let ifd = r.u32(4)? as usize;
        let n = r.u16(ifd)? as usize;
        let mut entries = std::collections::HashMap::new();
        for k in 0..n {
            let e = ifd + 2 + k * 12;
            let (tag, ty, count) = (r.u16(e)?, r.u16(e + 2)?, r.u32(e + 4)? as usize);
            let size = type_size(ty).checked_mul(count)?;
            let off = if size <= 4 { e + 8 } else { r.u32(e + 8)? as usize };
            if off.checked_add(size)? > b.len() {
                return None;
            }
            entries.insert(tag, Entry { ty, count, off });
        }
        let string = |tag: u16| -> String {
            entries
                .get(&tag)
                .filter(|e| e.ty == 2)
                .map(|e| {
                    let s = &b[e.off..e.off + e.count];
                    String::from_utf8_lossy(s.split(|c| *c == 0).next().unwrap_or(&[])).trim().to_string()
                })
                .unwrap_or_default()
        };
        let num = |e: &Entry, i: usize| -> Option<f64> {
            match e.ty {
                3 => r.u16(e.off + i * 2).map(f64::from),
                4 => r.u32(e.off + i * 4).map(f64::from),
                5 => Some(r.u32(e.off + i * 8)? as f64 / r.u32(e.off + i * 8 + 4)?.max(1) as f64),
                10 => {
                    let d = r.i32(e.off + i * 8 + 4)?;
                    Some(r.i32(e.off + i * 8)? as f64 / if d == 0 { 1.0 } else { d as f64 })
                }
                11 => r.f32(e.off + i * 4).map(f64::from),
                _ => None,
            }
        };
        let matrix = |tag: u16| -> Option<Mat3> {
            let e = entries.get(&tag).filter(|e| e.count == 9)?;
            let mut m = [[0.0; 3]; 3];
            for i in 0..9 {
                m[i / 3][i % 3] = num(e, i)?;
            }
            Some(m)
        };
        let dims = |tag: u16| -> Option<[usize; 3]> {
            let e = entries.get(&tag).filter(|e| e.count == 3)?;
            Some([num(e, 0)? as usize, num(e, 1)? as usize, num(e, 2)? as usize])
        };
        let encoding = |tag: u16| entries.get(&tag).and_then(|e| num(e, 0)).unwrap_or(0.0) == 1.0;
        let table = |dtag: u16, tag: u16, enc: bool| -> Option<HsTable> {
            let [hd, sd, vd] = dims(dtag)?;
            let vd = vd.max(1);
            if hd == 0 || sd < 2 || hd * sd * vd > 1 << 20 {
                return None;
            }
            let e = entries.get(&tag).filter(|e| e.ty == 11 && e.count == hd * sd * vd * 3)?;
            let data = (0..hd * sd * vd)
                .map(|i| Some([r.f32(e.off + i * 12)?, r.f32(e.off + i * 12 + 4)?, r.f32(e.off + i * 12 + 8)?]))
                .collect::<Option<Vec<_>>>()?;
            Some(HsTable { hue_div: hd, sat_div: sd, val_div: vd, srgb_val: enc, data })
        };
        let illum = |tag: u16| entries.get(&tag).and_then(|e| num(e, 0)).unwrap_or(0.0) as u16;
        let hs_enc = encoding(51107);
        let dcp = Dcp {
            camera_model: string(50708),
            name: string(50936),
            illuminants: [illum(50778), illum(50779)],
            color_matrix: [matrix(50721), matrix(50722)],
            forward_matrix: [matrix(50964), matrix(50965)],
            hue_sat: [table(50937, 50938, hs_enc), table(50937, 50939, hs_enc)],
            look: table(50981, 50982, encoding(51108)),
        };
        dcp.color_matrix[0].as_ref()?;
        Some(dcp)
    }

    pub fn load(path: &Path) -> Option<Dcp> {
        Dcp::parse(&std::fs::read(path).ok()?)
    }

    /// Trọng số của nguồn sáng 1 ở nhiệt độ màu `cct`, và có dùng được nguồn sáng 2 không.
    fn weight(&self, cct: f64) -> f64 {
        let (Some(t1), Some(t2), Some(_)) =
            (illuminant_cct(self.illuminants[0]), illuminant_cct(self.illuminants[1]), self.color_matrix[1])
        else {
            return 1.0;
        };
        if (t1 - t2).abs() < 1.0 {
            return 1.0;
        }
        let (lo, hi, swap) = if t1 < t2 { (t1, t2, false) } else { (t2, t1, true) };
        let w_lo = if cct <= lo {
            1.0
        } else if cct >= hi {
            0.0
        } else {
            (1.0 / cct - 1.0 / hi) / (1.0 / lo - 1.0 / hi)
        };
        if swap {
            1.0 - w_lo
        } else {
            w_lo
        }
    }

    fn pick(&self, pair: &[Option<Mat3>; 2], w: f64) -> Option<Mat3> {
        match (pair[0], pair[1]) {
            (Some(a), Some(b)) => Some(lerp_mat(&a, &b, w)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            _ => None,
        }
    }

    /// Ma trận camera đã cân trắng -> XYZ D50 cho ảnh có camera neutral `neutral` (G = 1), cùng
    /// trọng số nội suy giữa hai nguồn sáng.
    pub fn camera_to_xyz_d50(&self, neutral: [f64; 3]) -> Option<(Mat3, f64)> {
        // Tìm điểm trắng: XYZ = CM⁻¹ · neutral, lặp theo nhiệt độ màu.
        let mut xy = (0.3457, 0.3585);
        let mut w = self.weight(xy_to_cct(xy.0, xy.1));
        for _ in 0..30 {
            let cm = self.pick(&self.color_matrix, w)?;
            let xyz = mul_vec(&inv(&cm)?, neutral);
            let s = xyz[0] + xyz[1] + xyz[2];
            if s <= 0.0 {
                break;
            }
            let nxy = (xyz[0] / s, xyz[1] / s);
            let done = (nxy.0 - xy.0).abs() + (nxy.1 - xy.1).abs() < 1e-7;
            xy = nxy;
            w = self.weight(xy_to_cct(xy.0, xy.1));
            if done {
                break;
            }
        }
        let m = if let Some(fm) = self.pick(&self.forward_matrix, w) {
            // ForwardMatrix: camera đã cân trắng (neutral = 1,1,1) -> XYZ D50.
            fm
        } else {
            // Không có ForwardMatrix: CM⁻¹ · diag(neutral) rồi thích nghi sắc về D50.
            let cm = self.pick(&self.color_matrix, w)?;
            let white = [xy.0 / xy.1, 1.0, (1.0 - xy.0 - xy.1) / xy.1];
            mul(&bradford(white, D50), &mul(&inv(&cm)?, &diag(neutral)))
        };
        // Chuẩn hoá: trắng camera (1,1,1) -> Y = 1, như ma trận mặc định của LibRaw.
        let y = m[1][0] + m[1][1] + m[1][2];
        if y.is_nan() || y <= 0.0 {
            return None;
        }
        Some((m.map(|r| r.map(|v| v / y)), w))
    }
}

/// Phép biến đổi Rec.2020 (ma trận LibRaw) -> Rec.2020 (theo hồ sơ), áp cho từng điểm ảnh.
pub struct ProfileTransform {
    /// Rec.2020 -> ProPhoto tuyến tính (hoặc thẳng Rec.2020 -> Rec.2020 nếu không có bảng).
    pre: [[f32; 3]; 3],
    tables: Vec<HsTable>,
    /// ProPhoto tuyến tính -> Rec.2020.
    post: [[f32; 3]; 3],
}

fn to_f32(m: &Mat3) -> [[f32; 3]; 3] {
    m.map(|r| r.map(|v| v as f32))
}

#[inline]
fn apply3(m: &[[f32; 3]; 3], p: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2])
}

#[inline]
fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let v = r.max(g).max(b);
    let gap = v - r.min(g).min(b);
    if gap <= 0.0 || v <= 0.0 {
        return (0.0, 0.0, v);
    }
    let mut h = if r == v {
        (g - b) / gap
    } else if g == v {
        2.0 + (b - r) / gap
    } else {
        4.0 + (r - g) / gap
    };
    if h < 0.0 {
        h += 6.0;
    }
    (h, gap / v, v)
}

#[inline]
fn hsv_to_rgb(mut h: f32, s: f32, v: f32) -> [f32; 3] {
    if s <= 0.0 {
        return [v, v, v];
    }
    h = h.rem_euclid(6.0);
    let i = (h as i32).min(5);
    let f = h - i as f32;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match i {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

#[inline]
fn srgb_enc(v: f32) -> f32 {
    if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
fn srgb_dec(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

impl ProfileTransform {
    /// `cam_to_rec2020`: ma trận LibRaw đã dùng khi giải mã (hàng trước); `wb_as_shot`: hệ số cân
    /// trắng của máy (G = 1).
    pub fn new(dcp: &Dcp, cam_to_rec2020: &[f32; 9], wb_as_shot: &[f32; 3]) -> Option<ProfileTransform> {
        let m: Mat3 = [0, 1, 2].map(|i| [0, 1, 2].map(|j| cam_to_rec2020[i * 3 + j] as f64));
        let rec_to_cam = inv(&m)?;
        if wb_as_shot.iter().any(|v| v.is_nan() || *v <= 0.0) {
            return None;
        }
        let neutral = [0, 1, 2].map(|i| wb_as_shot[1] as f64 / wb_as_shot[i] as f64);
        let (cam_to_xyz, w) = dcp.camera_to_xyz_d50(neutral)?;
        let xyz_to_pp = inv(&PROPHOTO_TO_XYZ)?;
        let pp_to_rec = mul(&XYZ_TO_REC2020, &mul(&bradford(D50, D65), &PROPHOTO_TO_XYZ));
        let rec_to_pp = mul(&xyz_to_pp, &mul(&cam_to_xyz, &rec_to_cam));

        let hue_sat = match (&dcp.hue_sat[0], &dcp.hue_sat[1]) {
            (Some(a), Some(b)) if a.data.len() == b.data.len() => Some(a.lerp(b, w as f32)),
            (Some(a), _) => Some(a.clone()),
            (None, Some(b)) => Some(b.clone()),
            _ => None,
        };
        let tables: Vec<HsTable> = hue_sat.into_iter().chain(dcp.look.clone()).filter(|t| !t.is_identity()).collect();
        if tables.is_empty() {
            let all = mul(&pp_to_rec, &rec_to_pp);
            let id = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            return Some(ProfileTransform { pre: to_f32(&all), tables, post: id });
        }
        Some(ProfileTransform { pre: to_f32(&rec_to_pp), tables, post: to_f32(&pp_to_rec) })
    }

    #[inline]
    fn apply_px(&self, p: [f32; 3]) -> [f32; 3] {
        let mut q = apply3(&self.pre, p);
        if self.tables.is_empty() {
            return q;
        }
        for t in &self.tables {
            let (h, s, v) = rgb_to_hsv(q[0].max(0.0), q[1].max(0.0), q[2].max(0.0));
            let ve = if t.srgb_val { srgb_enc(v.min(1.0)) } else { v };
            let [dh, ds, dv] = t.lookup(h, s, ve);
            let h2 = h + dh * (6.0 / 360.0);
            let s2 = (s * ds).clamp(0.0, 1.0);
            // Giữ dữ liệu trên 1.0 (vùng cháy đã khôi phục): chỉ nhân hệ số, không kẹp.
            let v2 = if v > 1.0 {
                v * dv
            } else if t.srgb_val {
                srgb_dec((ve * dv).clamp(0.0, 1.0))
            } else {
                (v * dv).max(0.0)
            };
            q = hsv_to_rgb(h2, s2, v2);
        }
        apply3(&self.post, q)
    }

    /// Áp cho ảnh RGB xen kẽ, tại chỗ, đa luồng.
    pub fn apply(&self, data: &mut [f32]) {
        data.par_chunks_mut(3 * 4096).for_each(|c| {
            for px in c.as_chunks_mut::<3>().0 {
                *px = self.apply_px(*px);
            }
        });
    }
}

// ---------- Tìm hồ sơ ----------

static SEARCH_DIRS: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());

/// Đặt các thư mục tìm hồ sơ (tìm cả thư mục con).
pub fn set_search_dirs(dirs: Vec<PathBuf>) {
    if let Ok(mut d) = SEARCH_DIRS.write() {
        *d = dirs;
    }
}

pub fn search_dirs() -> Vec<PathBuf> {
    SEARCH_DIRS.read().map(|d| d.clone()).unwrap_or_default()
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ProfileInfo {
    pub name: String,
    pub path: String,
}

/// Tên máy theo cách DCP ghi (`UniqueCameraModel`): "Hãng Đời máy", không lặp tên hãng.
pub fn camera_key(make: &str, model: &str) -> String {
    let (make, model) = (make.trim(), model.trim());
    if model.to_lowercase().starts_with(&make.to_lowercase()) {
        model.to_string()
    } else {
        format!("{make} {model}")
    }
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 4 {
                walk(&p, depth + 1, out);
            }
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dcp")) {
            out.push(p);
        }
    }
}

/// Các hồ sơ cho máy `make`/`model` trong các thư mục tìm kiếm. Chỉ đọc file mà tên file hoặc
/// tên thư mục chứa tên máy (như cách Adobe đặt tên), để không phải đọc hàng nghìn file.
pub fn profiles_for(make: &str, model: &str) -> Vec<ProfileInfo> {
    let key = camera_key(make, model);
    let needle = key.to_lowercase();
    let short = model.trim().to_lowercase();
    let mut files = Vec::new();
    for d in search_dirs() {
        walk(&d, 0, &mut files);
    }
    let mut out: Vec<ProfileInfo> = files
        .par_iter()
        .filter(|p| {
            let s = p.to_string_lossy().to_lowercase();
            s.contains(&needle) || (!short.is_empty() && s.contains(&short))
        })
        .filter_map(|p| {
            let d = Dcp::load(p)?;
            d.camera_model.eq_ignore_ascii_case(&key).then(|| ProfileInfo {
                name: if d.name.is_empty() {
                    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
                } else {
                    d.name
                },
                path: p.to_string_lossy().into_owned(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name).then(a.path.cmp(&b.path)));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// Tìm hồ sơ tên `name` cho máy `make`/`model`.
pub fn find(make: &str, model: &str, name: &str) -> Option<Dcp> {
    profiles_for(make, model).into_iter().find(|p| p.name == name).and_then(|p| Dcp::load(Path::new(&p.path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ghi DCP tối giản (little-endian) để kiểm tra bộ đọc.
    fn write_dcp(
        model: &str,
        name: &str,
        cm1: &Mat3,
        cm2: Option<&Mat3>,
        fm: Option<&Mat3>,
        hs: Option<&HsTable>,
    ) -> Vec<u8> {
        let mut tags: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
        let ascii = |s: &str| {
            let mut v = s.as_bytes().to_vec();
            v.push(0);
            v
        };
        let srat = |m: &Mat3| {
            m.iter()
                .flatten()
                .flat_map(|v| [((v * 10000.0).round() as i32).to_le_bytes(), 10000i32.to_le_bytes()].concat())
                .collect::<Vec<u8>>()
        };
        tags.push((50708, 2, model.len() as u32 + 1, ascii(model)));
        tags.push((50721, 10, 9, srat(cm1)));
        if let Some(c) = cm2 {
            tags.push((50722, 10, 9, srat(c)));
        }
        tags.push((50778, 3, 1, 17u16.to_le_bytes().to_vec()));
        tags.push((50779, 3, 1, 21u16.to_le_bytes().to_vec()));
        tags.push((50936, 2, name.len() as u32 + 1, ascii(name)));
        if let Some(t) = hs {
            let d = [t.hue_div as u32, t.sat_div as u32, t.val_div as u32];
            tags.push((50937, 4, 3, d.iter().flat_map(|v| v.to_le_bytes()).collect()));
            let data: Vec<u8> = t.data.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
            tags.push((50938, 11, t.data.len() as u32 * 3, data));
        }
        if let Some(f) = fm {
            tags.push((50964, 10, 9, srat(f)));
        }
        tags.sort_by_key(|t| t.0);
        let mut b = b"IIRC".to_vec();
        b.extend_from_slice(&8u32.to_le_bytes());
        let ifd_len = 2 + tags.len() * 12 + 4;
        let mut extra: Vec<u8> = Vec::new();
        let mut ifd: Vec<u8> = (tags.len() as u16).to_le_bytes().to_vec();
        for (tag, ty, count, data) in &tags {
            ifd.extend_from_slice(&tag.to_le_bytes());
            ifd.extend_from_slice(&ty.to_le_bytes());
            ifd.extend_from_slice(&count.to_le_bytes());
            if data.len() <= 4 {
                let mut v = data.clone();
                v.resize(4, 0);
                ifd.extend_from_slice(&v);
            } else {
                ifd.extend_from_slice(&((8 + ifd_len + extra.len()) as u32).to_le_bytes());
                extra.extend_from_slice(data);
            }
        }
        ifd.extend_from_slice(&0u32.to_le_bytes());
        b.extend(ifd);
        b.extend(extra);
        b
    }

    const SRGB_TO_XYZ_D65: Mat3 =
        [[0.4124564, 0.3575761, 0.1804375], [0.2126729, 0.7151522, 0.0721750], [0.0193339, 0.1191920, 0.9503041]];

    #[test]
    fn parse_roundtrip() {
        let cm = inv(&SRGB_TO_XYZ_D65).unwrap();
        let t = HsTable { hue_div: 6, sat_div: 2, val_div: 1, srgb_val: false, data: vec![[10.0, 1.1, 0.9]; 12] };
        let b = write_dcp("Test Cam", "Thử", &cm, None, None, Some(&t));
        let d = Dcp::parse(&b).unwrap();
        assert_eq!(d.camera_model, "Test Cam");
        assert_eq!(d.name, "Thử");
        assert_eq!(d.illuminants, [17, 21]);
        assert!((d.color_matrix[0].unwrap()[0][0] - cm[0][0]).abs() < 1e-4);
        assert_eq!(d.hue_sat[0].as_ref().unwrap().data, t.data);
        assert!(Dcp::parse(b"not a dcp").is_none());
    }

    #[test]
    fn weights_follow_inverse_cct() {
        let id = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let d = Dcp { illuminants: [17, 21], color_matrix: [Some(id), Some(id)], ..Default::default() };
        assert_eq!(d.weight(2000.0), 1.0);
        assert_eq!(d.weight(9000.0), 0.0);
        let mid = d.weight(4000.0);
        assert!(mid > 0.3 && mid < 0.6, "{mid}");
        assert!((xy_to_cct(0.3127, 0.3290) - 6504.0).abs() < 30.0);
        assert!((xy_to_cct(0.4476, 0.4074) - 2856.0).abs() < 30.0);
    }

    #[test]
    fn hsv_roundtrip() {
        for p in [[0.2f32, 0.5, 0.9], [0.9, 0.1, 0.3], [0.4, 0.4, 0.4], [0.0, 0.7, 0.2]] {
            let (h, s, v) = rgb_to_hsv(p[0], p[1], p[2]);
            let q = hsv_to_rgb(h, s, v);
            for k in 0..3 {
                assert!((p[k] - q[k]).abs() < 1e-5, "{p:?} -> {q:?}");
            }
        }
    }

    /// Hồ sơ có ma trận đúng bằng camera "sRGB" -> giữ màu; xám vẫn xám; bảng dịch sắc độ làm
    /// đổi màu nhưng không đụng xám.
    #[test]
    fn transform_preserves_neutral_and_matches_matrix() {
        // Camera giả: camera RGB = sRGB tuyến tính. Ma trận LibRaw tương ứng: sRGB -> Rec.2020.
        let srgb_to_rec: Mat3 = mul(&XYZ_TO_REC2020, &SRGB_TO_XYZ_D65);
        let m9: [f32; 9] = std::array::from_fn(|i| srgb_to_rec[i / 3][i % 3] as f32);
        let cm = inv(&SRGB_TO_XYZ_D65).unwrap(); // XYZ -> camera
        let wb = [1.0, 1.0, 1.0];
        let d = Dcp::parse(&write_dcp("C", "A", &cm, Some(&cm), None, None)).unwrap();
        let t = ProfileTransform::new(&d, &m9, &wb).unwrap();
        for p in [[0.18f32, 0.18, 0.18], [0.5, 0.2, 0.1], [0.05, 0.3, 0.6]] {
            let o = t.apply_px(p);
            for k in 0..3 {
                assert!((o[k] - p[k]).abs() < 2e-3, "{p:?} -> {o:?}");
            }
        }
        let hs = HsTable { hue_div: 6, sat_div: 2, val_div: 1, srgb_val: false, data: vec![[30.0, 1.0, 1.0]; 12] };
        let d = Dcp::parse(&write_dcp("C", "A", &cm, None, None, Some(&hs))).unwrap();
        let t = ProfileTransform::new(&d, &m9, &wb).unwrap();
        let g = t.apply_px([0.3, 0.3, 0.3]);
        assert!((g[0] - g[1]).abs() < 1e-3 && (g[1] - g[2]).abs() < 1e-3, "xám bị đổi: {g:?}");
        let c = t.apply_px([0.5, 0.1, 0.1]);
        assert!(c[1] > 0.15, "đỏ phải ngả sang vàng khi dịch sắc độ +30°: {c:?}");
    }

    #[test]
    fn camera_key_avoids_repeating_make() {
        assert_eq!(camera_key("Sony", "ILCE-6400"), "Sony ILCE-6400");
        assert_eq!(camera_key("Canon", "EOS 6D Mark II"), "Canon EOS 6D Mark II");
        assert_eq!(camera_key("Panasonic", "Panasonic DC-S5"), "Panasonic DC-S5");
    }
}
