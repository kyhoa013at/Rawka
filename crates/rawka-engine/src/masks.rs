//! Mặt nạ chỉnh cục bộ: cọ vẽ, gradient thẳng, gradient tròn, chọn bầu trời tự động.
//!
//! Mỗi mặt nạ mang bộ chỉnh riêng (`LocalAdjust`) và được lưu trong sidecar cùng các tham số
//! khác. Toạ độ của mặt nạ nằm trong **không gian nguồn** (ảnh sau giải mã, trước xoay/cắt),
//! chuẩn hoá 0..1 theo chiều rộng/chiều cao, nên cắt hay xoay ảnh sau khi vẽ thì mặt nạ vẫn
//! bám đúng chủ thể. Bán kính (cọ, gradient tròn) chuẩn hoá theo cạnh dài của ảnh.
//!
//! Trọng số của một mặt nạ tại một điểm ảnh:
//!   1. hình dạng: gradient thẳng/tròn tính giải tích (đảo ngược nếu `invert`); cọ thuần = 0;
//!   2. cộng nét cọ (raster có dấu: vẽ đẩy về +1, xoá đẩy về -1), kẹp 0..1;
//!      mặt nạ bầu trời: raster đã gồm sẵn phần trời phát hiện tự động + nét cọ;
//!   3. nhân giới hạn độ sáng (`range`) và `amount`.
//!
//! Chỉnh cục bộ áp ở hai chỗ của pipeline (xem `pipeline.rs`): phơi sáng + cân trắng trên dữ liệu
//! tuyến tính cảnh (trước sigmoid), tương phản/vùng sáng/vùng tối/bão hoà trên giá trị hiển thị
//! (sau đường cong và HSL). Bản WGSL trong `shaders/develop.wgsl` phải khớp với file này.

use crate::pipeline::{white_balance_matrix, PERCEPTUAL_GAMMA};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Số mặt nạ tối đa trên một ảnh (giới hạn của uniform GPU).
pub const MAX_MASKS: usize = 8;
pub const MAX_STROKES: usize = 1000;
pub const MAX_STROKE_POINTS: usize = 5000;
/// Cạnh dài của lưới raster cho nét cọ / bầu trời.
pub const RASTER_EDGE: u32 = 1024;

/// Hệ số độ sáng Y của Rec.2020.
pub const LUMA_REC2020: [f32; 3] = [0.2627, 0.6780, 0.0593];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskKind {
    /// Chỉ có nét cọ.
    #[default]
    Brush,
    Linear,
    Radial,
    /// Bầu trời phát hiện tự động (tinh chỉnh thêm bằng cọ).
    Sky,
    /// Chủ thể nhận diện bằng AI (cần mô hình; tinh chỉnh thêm bằng cọ).
    Subject,
}

impl MaskKind {
    /// Vùng phát hiện tự động từ ảnh: raster tính sẵn, đảo bằng cách đảo raster.
    pub fn is_detected(self) -> bool {
        matches!(self, MaskKind::Sky | MaskKind::Subject)
    }
}

/// Gradient thẳng: tác dụng đủ ở điểm đầu (x0, y0), giảm dần tới 0 ở điểm cuối (x1, y1).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinearGradient {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Default for LinearGradient {
    fn default() -> Self {
        LinearGradient { x0: 0.5, y0: 0.1, x1: 0.5, y1: 0.5 }
    }
}

/// Gradient tròn (elip): tác dụng bên trong, mềm dần ra mép.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RadialGradient {
    pub cx: f32,
    pub cy: f32,
    /// Bán trục theo cạnh dài của ảnh.
    pub rx: f32,
    pub ry: f32,
    /// Góc xoay (độ, theo chiều kim đồng hồ trong không gian nguồn).
    pub angle: f32,
    /// Độ mềm mép 0..100.
    pub feather: f32,
}

impl Default for RadialGradient {
    fn default() -> Self {
        RadialGradient { cx: 0.5, cy: 0.5, rx: 0.25, ry: 0.18, angle: 0.0, feather: 50.0 }
    }
}

/// Một nét cọ: chuỗi điểm (chuẩn hoá theo W, H), bán kính theo cạnh dài.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stroke {
    /// Nét xoá (trừ khỏi mặt nạ).
    pub erase: bool,
    pub radius: f32,
    /// Độ mềm 0..100.
    pub feather: f32,
    /// Lưu lượng 0..100: mỗi nét đẩy mặt nạ về đích bao nhiêu phần.
    pub flow: f32,
    pub points: Vec<[f32; 2]>,
}

impl Default for Stroke {
    fn default() -> Self {
        Stroke { erase: false, radius: 0.03, feather: 50.0, flow: 100.0, points: Vec::new() }
    }
}

impl Stroke {
    /// Băm nội dung nét (theo bit của số thực, không qua serde): dùng làm khoá cache raster và
    /// để gộp nét trùng trong lịch sử. Hai nét bằng nhau (`==`) luôn cho cùng giá trị băm.
    pub fn hash_into<H: std::hash::Hasher>(&self, h: &mut H) {
        h.write_u8(self.erase as u8);
        for v in [self.radius, self.feather, self.flow] {
            h.write_u32(v.to_bits());
        }
        h.write_usize(self.points.len());
        for p in &self.points {
            h.write_u64((p[0].to_bits() as u64) << 32 | p[1].to_bits() as u64);
        }
    }
}

/// Giới hạn theo độ sáng (thang cảm nhận 0..100): chỉ tác dụng lên vùng có độ sáng trong [lo, hi].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LumaRange {
    pub lo: f32,
    pub hi: f32,
    /// Độ mềm hai đầu khoảng.
    pub smooth: f32,
}

impl Default for LumaRange {
    fn default() -> Self {
        LumaRange { lo: 0.0, hi: 100.0, smooth: 10.0 }
    }
}

impl LumaRange {
    pub fn is_full(&self) -> bool {
        self.lo <= 0.0 && self.hi >= 100.0
    }
}

/// Bộ chỉnh của một mặt nạ.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalAdjust {
    /// EV, -4..+4.
    pub exposure: f32,
    pub temperature: f32,
    pub tint: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub saturation: f32,
}

impl LocalAdjust {
    fn has_scene(&self) -> bool {
        self.exposure != 0.0 || self.temperature != 0.0 || self.tint != 0.0
    }
    fn has_display(&self) -> bool {
        self.contrast != 0.0 || self.highlights != 0.0 || self.shadows != 0.0 || self.saturation != 0.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mask {
    pub name: String,
    pub kind: MaskKind,
    pub enabled: bool,
    pub invert: bool,
    /// Lượng tác dụng 0..100.
    pub amount: f32,
    pub linear: LinearGradient,
    pub radial: RadialGradient,
    pub strokes: Vec<Stroke>,
    pub range: LumaRange,
    pub adjust: LocalAdjust,
}

impl Default for Mask {
    fn default() -> Self {
        Mask {
            name: String::new(),
            kind: MaskKind::Brush,
            enabled: true,
            invert: false,
            amount: 100.0,
            linear: LinearGradient::default(),
            radial: RadialGradient::default(),
            strokes: Vec::new(),
            range: LumaRange::default(),
            adjust: LocalAdjust::default(),
        }
    }
}

fn fin(v: f32, lo: f32, hi: f32, d: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        d
    }
}

impl Mask {
    /// Kẹp tham số về khoảng hợp lệ.
    pub fn sanitized(&self) -> Mask {
        self.clone().into_sanitized()
    }

    /// Như `sanitized` nhưng dùng lại chính mặt nạ (không sao chép nét cọ).
    pub fn into_sanitized(self) -> Mask {
        let mut m = self;
        m.name = m.name.chars().take(80).collect();
        m.amount = fin(m.amount, 0.0, 100.0, 100.0);
        let l = &mut m.linear;
        for v in [&mut l.x0, &mut l.y0, &mut l.x1, &mut l.y1] {
            *v = fin(*v, -2.0, 3.0, 0.5);
        }
        let r = &mut m.radial;
        r.cx = fin(r.cx, -2.0, 3.0, 0.5);
        r.cy = fin(r.cy, -2.0, 3.0, 0.5);
        r.rx = fin(r.rx, 0.001, 4.0, 0.25);
        r.ry = fin(r.ry, 0.001, 4.0, 0.18);
        r.angle = fin(r.angle, -360.0, 360.0, 0.0);
        r.feather = fin(r.feather, 0.0, 100.0, 50.0);
        m.strokes.truncate(MAX_STROKES);
        for s in &mut m.strokes {
            s.radius = fin(s.radius, 0.0005, 0.5, 0.03);
            s.feather = fin(s.feather, 0.0, 100.0, 50.0);
            s.flow = fin(s.flow, 0.0, 100.0, 100.0);
            s.points.retain(|p| p[0].is_finite() && p[1].is_finite());
            s.points.truncate(MAX_STROKE_POINTS);
            for p in &mut s.points {
                *p = [p[0].clamp(-1.0, 2.0), p[1].clamp(-1.0, 2.0)];
            }
        }
        m.strokes.retain(|s| !s.points.is_empty());
        let g = &mut m.range;
        g.lo = fin(g.lo, 0.0, 100.0, 0.0);
        g.hi = fin(g.hi, g.lo, 100.0, 100.0);
        g.smooth = fin(g.smooth, 0.0, 50.0, 10.0);
        let a = &mut m.adjust;
        a.exposure = fin(a.exposure, -4.0, 4.0, 0.0);
        for v in
            [&mut a.temperature, &mut a.tint, &mut a.contrast, &mut a.highlights, &mut a.shadows, &mut a.saturation]
        {
            *v = fin(*v, -100.0, 100.0, 0.0);
        }
        m
    }

    /// Mặt nạ cần raster (nét cọ hoặc bầu trời).
    pub fn needs_raster(&self) -> bool {
        self.kind.is_detected() || !self.strokes.is_empty()
    }
}

// ---------------------------------------------------------------------------------------------
// Raster

/// Lưới giá trị mặt nạ phủ toàn ảnh nguồn (ô (i, j) có tâm tại ((i+0.5)/w·W, (j+0.5)/h·H)).
///
/// `id` là duy nhất cho mỗi raster được tạo (kể cả bản sao), để GPU biết khi nào phải tải lại.
#[derive(Debug, PartialEq)]
pub struct MaskRaster {
    pub w: u32,
    pub h: u32,
    pub data: Vec<f32>,
    pub id: u64,
}

fn next_raster_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Clone for MaskRaster {
    fn clone(&self) -> Self {
        MaskRaster { w: self.w, h: self.h, data: self.data.clone(), id: next_raster_id() }
    }
}

/// Kích thước lưới raster cho ảnh W×H.
pub fn raster_dims(w: u32, h: u32) -> (u32, u32) {
    let long = w.max(h).max(1) as f64;
    let s = (RASTER_EDGE as f64 / long).min(1.0);
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

impl MaskRaster {
    pub fn new(w: u32, h: u32) -> Self {
        MaskRaster { w, h, data: vec![0.0; w as usize * h as usize], id: next_raster_id() }
    }

    /// Lấy mẫu song tuyến tại toạ độ chuẩn hoá (nx, ny) của ảnh nguồn.
    #[inline]
    pub fn sample(&self, nx: f32, ny: f32) -> f32 {
        let (w, h) = (self.w as usize, self.h as usize);
        let x = (nx * self.w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
        let y = (ny * self.h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let d = &self.data;
        let a = d[y0 * w + x0] + (d[y0 * w + x1] - d[y0 * w + x0]) * fx;
        let b = d[y1 * w + x0] + (d[y1 * w + x1] - d[y1 * w + x0]) * fx;
        a + (b - a) * fy
    }

    /// Vẽ một nét cọ: độ phủ của nét là max của các chấm dọc đường (không cộng dồn trong một nét),
    /// rồi đẩy giá trị về +1 (vẽ) hoặc -1 (xoá) theo lưu lượng.
    pub fn paint(&mut self, s: &Stroke) {
        if s.points.is_empty() {
            return;
        }
        let (w, h) = (self.w as i64, self.h as i64);
        let long = self.w.max(self.h) as f32;
        let r = (s.radius * long).max(0.5);
        let hard = 1.0 - (s.feather / 100.0).max(0.01);
        let flow = s.flow / 100.0;
        let target = if s.erase { -1.0 } else { 1.0 };
        let pts: Vec<[f32; 2]> = s.points.iter().map(|p| [p[0] * self.w as f32, p[1] * self.h as f32]).collect();
        // Hộp bao của nét.
        let (mut bx0, mut by0, mut bx1, mut by1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in &pts {
            bx0 = bx0.min(p[0] - r);
            by0 = by0.min(p[1] - r);
            bx1 = bx1.max(p[0] + r);
            by1 = by1.max(p[1] + r);
        }
        let x0 = (bx0.floor() as i64).clamp(0, w);
        let y0 = (by0.floor() as i64).clamp(0, h);
        let x1 = (bx1.ceil() as i64 + 1).clamp(0, w);
        let y1 = (by1.ceil() as i64 + 1).clamp(0, h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (cw, ch) = ((x1 - x0) as usize, (y1 - y0) as usize);
        let mut cov = vec![0f32; cw * ch];
        let spacing = (r * 0.2).max(0.35);
        let mut dab = |cx: f32, cy: f32| {
            let ix0 = ((cx - r).floor() as i64).max(x0);
            let iy0 = ((cy - r).floor() as i64).max(y0);
            let ix1 = ((cx + r).ceil() as i64 + 1).min(x1);
            let iy1 = ((cy + r).ceil() as i64 + 1).min(y1);
            for j in iy0..iy1 {
                let dy = j as f32 + 0.5 - cy;
                let row = (j - y0) as usize * cw;
                for i in ix0..ix1 {
                    let dx = i as f32 + 0.5 - cx;
                    let d = (dx * dx + dy * dy).sqrt() / r;
                    if d >= 1.0 {
                        continue;
                    }
                    let a = 1.0 - smoothstep(hard, 1.0, d);
                    let c = &mut cov[row + (i - x0) as usize];
                    if a > *c {
                        *c = a;
                    }
                }
            }
        };
        dab(pts[0][0], pts[0][1]);
        for seg in pts.windows(2) {
            let (a, b) = (seg[0], seg[1]);
            let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
            let n = (len / spacing).ceil() as usize;
            for k in 1..=n {
                let t = k as f32 / n as f32;
                dab(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
            }
        }
        for j in 0..ch {
            let row = (y0 as usize + j) * self.w as usize + x0 as usize;
            for i in 0..cw {
                let c = cov[j * cw + i];
                if c > 0.0 {
                    let v = &mut self.data[row + i];
                    *v += (target - *v) * flow * c;
                }
            }
        }
    }
}

#[inline]
pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Phía nào của ảnh nguồn là "phía trên" của ảnh đầu ra (để tìm bầu trời).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Up {
    Top,
    Bottom,
    Left,
    Right,
}

/// Phát hiện bầu trời trên ảnh tuyến tính (thường là ảnh xem trước thu nhỏ, cùng khung với ảnh
/// nguồn), kết quả là raster mềm 0..1 kích thước `raster_dims(full_w, full_h)`.
///
/// Thuật toán (không cần mô hình học máy): chấm điểm từng ô theo độ sáng tương đối, màu (lam hoặc
/// trắng xám như mây), độ phẳng (ít kết cấu); loang từ mép trên qua các ô điểm cao không vượt
/// cạnh mạnh; thêm các ô cùng màu với phần trời đã tìm (trời lọt qua tán cây); làm mềm.
pub fn detect_sky(img: &rawka_sys::LinearImage, full_w: u32, full_h: u32, up: Up) -> MaskRaster {
    let (rw, rh) = raster_dims(full_w, full_h);
    // Làm việc trên lưới thô (~256 ô cạnh dài) cho nhanh và ít nhiễu, rồi phóng lên rw×rh.
    let (gw, gh) = {
        let s = (256.0 / rw.max(rh) as f64).min(1.0);
        (((rw as f64 * s).round() as usize).max(2), ((rh as f64 * s).round() as usize).max(2))
    };
    let (iw, ih) = (img.width as usize, img.height as usize);
    let mut rgb = vec![[0f32; 3]; gw * gh];
    rgb.par_iter_mut().enumerate().for_each(|(k, out)| {
        let (gx, gy) = (k % gw, k / gw);
        let xa = gx * iw / gw;
        let xb = ((gx + 1) * iw / gw).max(xa + 1).min(iw);
        let ya = gy * ih / gh;
        let yb = ((gy + 1) * ih / gh).max(ya + 1).min(ih);
        let mut acc = [0f32; 3];
        for y in ya..yb {
            for x in xa..xb {
                let i = (y * iw + x) * 3;
                acc[0] += img.data[i];
                acc[1] += img.data[i + 1];
                acc[2] += img.data[i + 2];
            }
        }
        let n = ((xb - xa) * (yb - ya)).max(1) as f32;
        *out = acc.map(|v| v / n);
    });
    let n = gw * gh;
    let luma: Vec<f32> = rgb.iter().map(|c| dot(*c, LUMA_REC2020).max(1e-6)).collect();
    let logy: Vec<f32> = luma.iter().map(|y| y.log2()).collect();
    let mut sorted = luma.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p95 = sorted[(n as f32 * 0.95) as usize].max(1e-5);

    // Độ kết cấu: chênh lệch log-sáng lớn nhất với 4 ô kề.
    let idx = |x: usize, y: usize| y * gw + x;
    let mut texture = vec![0f32; n];
    for y in 0..gh {
        for x in 0..gw {
            let c = logy[idx(x, y)];
            let mut t = 0f32;
            if x > 0 {
                t = t.max((c - logy[idx(x - 1, y)]).abs());
            }
            if x + 1 < gw {
                t = t.max((c - logy[idx(x + 1, y)]).abs());
            }
            if y > 0 {
                t = t.max((c - logy[idx(x, y - 1)]).abs());
            }
            if y + 1 < gh {
                t = t.max((c - logy[idx(x, y + 1)]).abs());
            }
            texture[idx(x, y)] = t;
        }
    }
    // Độ sáng tương đối (không xét màu, kết cấu), dùng để lấp mây nằm giữa trời: mép mây có
    // kết cấu cao nên không được loang tới.
    let plain: Vec<f32> = (0..n).map(|k| smoothstep(-2.5, -1.0, (luma[k] / p95).log2())).collect();
    let score: Vec<f32> = (0..n)
        .map(|k| {
            let c = rgb[k];
            let sum = (c[0] + c[1] + c[2]).max(1e-6);
            let blue = c[2] / sum; // 1/3 = xám
            let bright = smoothstep(-3.5, -1.0, (luma[k] / p95).log2());
            // Lam, hoặc gần trung tính (mây); phạt màu lục/ấm đậm.
            let green = c[1] / sum;
            let colour = (0.55 + 3.0 * (blue - 0.30)).clamp(0.0, 1.0) * (1.0 - smoothstep(0.42, 0.55, green));
            let flat = 1.0 - smoothstep(0.08, 0.35, texture[k]);
            bright * colour.max(0.25 * bright) * flat
        })
        .collect();

    // Loang từ mép trên.
    let mut sky = vec![0u8; n];
    let mut queue = std::collections::VecDeque::new();
    let edge: Vec<usize> = match up {
        Up::Top => (0..gw).map(|x| idx(x, 0)).collect(),
        Up::Bottom => (0..gw).map(|x| idx(x, gh - 1)).collect(),
        Up::Left => (0..gh).map(|y| idx(0, y)).collect(),
        Up::Right => (0..gh).map(|y| idx(gw - 1, y)).collect(),
    };
    for k in edge {
        if score[k] > 0.45 {
            sky[k] = 1;
            queue.push_back(k);
        }
    }
    while let Some(k) = queue.pop_front() {
        let (x, y) = (k % gw, k / gw);
        let mut nb = [usize::MAX; 4];
        if x > 0 {
            nb[0] = k - 1;
        }
        if x + 1 < gw {
            nb[1] = k + 1;
        }
        if y > 0 {
            nb[2] = k - gw;
        }
        if y + 1 < gh {
            nb[3] = k + gw;
        }
        for m in nb {
            if m != usize::MAX && sky[m] == 0 && score[m] > 0.3 && (logy[m] - logy[k]).abs() < 0.35 {
                sky[m] = 1;
                queue.push_back(m);
            }
        }
    }

    let mut soft = vec![0f32; n];
    let count = sky.iter().filter(|v| **v == 1).count();
    if count > 0 {
        // Màu trung bình (sắc độ) và độ sáng của phần trời liền mạch.
        let mut mc = [0f32; 3];
        let mut ml = 0f32;
        for k in 0..n {
            if sky[k] == 1 {
                let s = rgb[k][0] + rgb[k][1] + rgb[k][2] + 1e-6;
                for c in 0..3 {
                    mc[c] += rgb[k][c] / s;
                }
                ml += logy[k];
            }
        }
        mc = mc.map(|v| v / count as f32);
        ml /= count as f32;
        for k in 0..n {
            if sky[k] == 1 {
                soft[k] = 1.0;
                continue;
            }
            // Trời lọt qua tán lá, khe núi: cùng màu, sáng tương đương, điểm cao.
            let s = rgb[k][0] + rgb[k][1] + rgb[k][2] + 1e-6;
            let dc = (0..3).map(|c| (rgb[k][c] / s - mc[c]).powi(2)).sum::<f32>().sqrt();
            let sim = (1.0 - smoothstep(0.02, 0.06, dc)) * (1.0 - smoothstep(0.4, 1.0, (logy[k] - ml).abs()));
            soft[k] = sim * smoothstep(0.3, 0.6, score[k]);
        }
    }
    // Lấp lỗ: vùng không phải trời bị trời bao quanh (không chạm mép nào khác ngoài mép trên)
    // mà sáng, thường là mây.
    if count > 0 {
        let mut seen = vec![false; n];
        let mut comp = Vec::new();
        for start in 0..n {
            if seen[start] || soft[start] >= 0.5 {
                continue;
            }
            comp.clear();
            seen[start] = true;
            queue.push_back(start);
            let mut other_edge = false;
            let mut sum = 0f32;
            while let Some(k) = queue.pop_front() {
                comp.push(k);
                sum += plain[k];
                let (x, y) = (k % gw, k / gw);
                let on = |e: Up| match e {
                    Up::Top => y == 0,
                    Up::Bottom => y + 1 == gh,
                    Up::Left => x == 0,
                    Up::Right => x + 1 == gw,
                };
                if [Up::Top, Up::Bottom, Up::Left, Up::Right].into_iter().any(|e| e != up && on(e)) {
                    other_edge = true;
                }
                let mut nb = [usize::MAX; 4];
                if x > 0 {
                    nb[0] = k - 1;
                }
                if x + 1 < gw {
                    nb[1] = k + 1;
                }
                if y > 0 {
                    nb[2] = k - gw;
                }
                if y + 1 < gh {
                    nb[3] = k + gw;
                }
                for m in nb {
                    if m != usize::MAX && !seen[m] && soft[m] < 0.5 {
                        seen[m] = true;
                        queue.push_back(m);
                    }
                }
            }
            if !other_edge && sum / comp.len() as f32 > 0.6 {
                for &k in &comp {
                    soft[k] = soft[k].max(plain[k]);
                }
            }
        }
    }
    // Làm mềm mép (2 lượt lọc hộp 3×3).
    for _ in 0..2 {
        let src = soft.clone();
        for y in 0..gh {
            for x in 0..gw {
                let mut acc = 0f32;
                let mut cnt = 0f32;
                for yy in y.saturating_sub(1)..(y + 2).min(gh) {
                    for xx in x.saturating_sub(1)..(x + 2).min(gw) {
                        acc += src[idx(xx, yy)];
                        cnt += 1.0;
                    }
                }
                soft[idx(x, y)] = acc / cnt;
            }
        }
    }
    // Phóng lên lưới rw×rh.
    let coarse = MaskRaster { w: gw as u32, h: gh as u32, data: soft, id: 0 };
    let mut out = MaskRaster::new(rw, rh);
    out.data.par_chunks_mut(rw as usize).enumerate().for_each(|(j, row)| {
        for (i, v) in row.iter_mut().enumerate() {
            *v = coarse.sample((i as f32 + 0.5) / rw as f32, (j as f32 + 0.5) / rh as f32).clamp(0.0, 1.0);
        }
    });
    out
}

#[inline]
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

// ---------------------------------------------------------------------------------------------
// Hằng số đã biên dịch, dùng chung CPU/GPU

pub const KIND_NONE: u32 = 0;
pub const KIND_LINEAR: u32 = 1;
pub const KIND_RADIAL: u32 = 2;

pub const FLAG_INVERT: u32 = 1;
pub const FLAG_RASTER: u32 = 2;
/// Raster là trọng số tuyệt đối (bầu trời), không cộng với hình dạng.
pub const FLAG_RASTER_ABS: u32 = 4;
pub const FLAG_RANGE: u32 = 8;
pub const FLAG_SCENE: u32 = 16;
pub const FLAG_DISPLAY: u32 = 32;
/// Mặt nạ đang bật (tắt thì chỉ còn dùng cho lớp phủ hiển thị).
pub const FLAG_ACTIVE: u32 = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct CompiledMask {
    pub kind: u32,
    pub flags: u32,
    /// Chỉ số raster trong `Locals::rasters`.
    pub raster: usize,
    /// Gradient thẳng: (x0, y0, dx/len², dy/len²) theo điểm ảnh nguồn.
    /// Gradient tròn: (cx, cy, cos, sin) theo điểm ảnh nguồn.
    pub shape0: [f32; 4],
    /// Gradient tròn: (1/rx, 1/ry, ngưỡng cứng 1-feather, _). w = amount.
    pub shape1: [f32; 4],
    /// Giới hạn độ sáng (thang cảm nhận 0..1): lo, hi, smooth.
    pub range: [f32; 4],
    /// Ma trận cân trắng × phơi sáng cục bộ (hàng trước).
    pub scene: [[f32; 3]; 3],
    /// Chỉnh hiển thị: (tương phản a, vùng sáng, vùng tối, bão hoà).
    pub disp: [f32; 4],
}

/// Mặt nạ đã biên dịch cho một ảnh nguồn W×H.
#[derive(Debug, Clone, Default)]
pub struct Locals {
    pub masks: Vec<CompiledMask>,
    pub rasters: Vec<Arc<MaskRaster>>,
    pub src_w: f32,
    pub src_h: f32,
    /// Mặt nạ cần tô lớp phủ đỏ (xem vùng chọn).
    pub overlay: Option<usize>,
}

impl Locals {
    /// `rasters[i]`: raster của mặt nạ thứ i (bắt buộc khi `needs_raster()`).
    pub fn new(
        masks: &[Mask],
        src_w: u32,
        src_h: u32,
        rasters: &[Option<Arc<MaskRaster>>],
        overlay: Option<usize>,
    ) -> Locals {
        let (fw, fh) = (src_w as f32, src_h as f32);
        let long = fw.max(fh);
        let mut out = Locals { src_w: fw, src_h: fh, ..Default::default() };
        for (i, m) in masks.iter().take(MAX_MASKS).enumerate() {
            let show = overlay == Some(i);
            let a = &m.adjust;
            let active = m.enabled && m.amount > 0.0 && (a.has_scene() || a.has_display());
            if !active && !show {
                continue;
            }
            if show {
                out.overlay = Some(out.masks.len());
            }
            let mut c = CompiledMask {
                kind: KIND_NONE,
                flags: if active { FLAG_ACTIVE } else { 0 },
                raster: 0,
                shape0: [0.0; 4],
                shape1: [0.0, 0.0, 0.0, m.amount / 100.0],
                range: [0.0, 1.0, 0.0, 0.0],
                scene: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                disp: [0.0; 4],
            };
            match m.kind {
                MaskKind::Linear => {
                    let l = &m.linear;
                    let (x0, y0) = (l.x0 * fw, l.y0 * fh);
                    let (dx, dy) = (l.x1 * fw - x0, l.y1 * fh - y0);
                    let len2 = (dx * dx + dy * dy).max(1e-6);
                    c.kind = KIND_LINEAR;
                    c.shape0 = [x0, y0, dx / len2, dy / len2];
                }
                MaskKind::Radial => {
                    let r = &m.radial;
                    let t = r.angle.to_radians();
                    c.kind = KIND_RADIAL;
                    c.shape0 = [r.cx * fw, r.cy * fh, t.cos(), t.sin()];
                    c.shape1[0] = 1.0 / (r.rx * long).max(1e-3);
                    c.shape1[1] = 1.0 / (r.ry * long).max(1e-3);
                    c.shape1[2] = 1.0 - (r.feather / 100.0).max(0.01);
                }
                MaskKind::Brush | MaskKind::Sky | MaskKind::Subject => {}
            }
            if m.invert && !m.kind.is_detected() {
                c.flags |= FLAG_INVERT;
            }
            if m.needs_raster() {
                if let Some(Some(r)) = rasters.get(i) {
                    c.flags |= FLAG_RASTER;
                    if m.kind.is_detected() {
                        c.flags |= FLAG_RASTER_ABS;
                    }
                    c.raster = out.rasters.len();
                    out.rasters.push(Arc::clone(r));
                } else if m.kind.is_detected() {
                    // Chưa có raster (vd. chưa tải mô hình chủ thể): coi như trống.
                    c.flags |= FLAG_RASTER_ABS;
                    c.raster = usize::MAX;
                }
            }
            if !m.range.is_full() {
                c.flags |= FLAG_RANGE;
                c.range = [m.range.lo / 100.0, m.range.hi / 100.0, (m.range.smooth / 100.0).max(1e-3), 0.0];
            }
            if a.has_scene() {
                c.flags |= FLAG_SCENE;
                let wb = white_balance_matrix(a.temperature, a.tint);
                let g = 2f64.powf(a.exposure as f64);
                c.scene = wb.map(|r| r.map(|v| (v * g) as f32));
            }
            if a.has_display() {
                c.flags |= FLAG_DISPLAY;
                c.disp = [a.contrast / 200.0, a.highlights / 100.0, a.shadows / 100.0, a.saturation / 100.0];
            }
            out.masks.push(c);
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.masks.is_empty()
    }

    /// Trọng số của mặt nạ `k` tại điểm (sx, sy) (điểm ảnh nguồn), `lum` = độ sáng cảm nhận 0..1.
    #[inline]
    pub fn weight(&self, k: usize, sx: f32, sy: f32, lum: f32) -> f32 {
        let c = &self.masks[k];
        let mut w = match c.kind {
            KIND_LINEAR => {
                let t = (sx - c.shape0[0]) * c.shape0[2] + (sy - c.shape0[1]) * c.shape0[3];
                1.0 - smoothstep(0.0, 1.0, t)
            }
            KIND_RADIAL => {
                let (dx, dy) = (sx - c.shape0[0], sy - c.shape0[1]);
                let lx = (c.shape0[2] * dx + c.shape0[3] * dy) * c.shape1[0];
                let ly = (-c.shape0[3] * dx + c.shape0[2] * dy) * c.shape1[1];
                let d = (lx * lx + ly * ly).sqrt();
                1.0 - smoothstep(c.shape1[2], 1.0, d)
            }
            _ => 0.0,
        };
        if c.flags & FLAG_INVERT != 0 {
            w = 1.0 - w;
        }
        if c.flags & FLAG_RASTER_ABS != 0 {
            w = match self.rasters.get(c.raster) {
                Some(r) => r.sample(sx / self.src_w, sy / self.src_h),
                None => 0.0,
            };
        } else if c.flags & FLAG_RASTER != 0 {
            w += self.rasters[c.raster].sample(sx / self.src_w, sy / self.src_h);
        }
        w = w.clamp(0.0, 1.0);
        if c.flags & FLAG_RANGE != 0 {
            let r = c.range;
            w *= smoothstep(r[0] - r[2], r[0], lum) * (1.0 - smoothstep(r[1], r[1] + r[2], lum));
        }
        w * c.shape1[3]
    }
}

/// Chỉnh hiển thị cục bộ (tương phản, vùng sáng/tối theo từng kênh trên thang cảm nhận, rồi
/// bão hoà giữ độ sáng). Mọi đường cong đều đơn điệu tăng trên toàn khoảng thanh trượt.
#[inline]
pub fn display_adjust(d: [f32; 3], disp: [f32; 4]) -> [f32; 3] {
    let [a, hl, sh, sat] = disp;
    let mut d = d;
    if a != 0.0 || hl != 0.0 || sh != 0.0 {
        for x in d.iter_mut() {
            let p = x.clamp(0.0, 1.0).powf(1.0 / PERCEPTUAL_GAMMA);
            let q = 1.0 - p;
            let p = p + a * (p - 0.5) * 4.0 * p * q + sh * p * q * q + hl * p * p * q;
            *x = p.clamp(0.0, 1.0).powf(PERCEPTUAL_GAMMA);
        }
    }
    if sat != 0.0 {
        let y = dot(d, LUMA_REC2020);
        d = d.map(|v| (y + (v - y) * (1.0 + sat)).clamp(0.0, 1.0));
    }
    d
}

/// Ánh xạ điểm ảnh kết quả (i, j) -> toạ độ nguồn: phép chiếu 3×3 (hình học có chỉnh phối cảnh
/// không còn là affine).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelMap {
    pub m: [[f64; 3]; 3],
}

impl PixelMap {
    /// Cho vùng đầu ra bắt đầu tại (x, y) (điểm ảnh gốc của ảnh đầu ra) với mật độ `scale`.
    pub fn for_region(gm: &crate::geometry::GeomMap, x: f64, y: f64, scale: f64) -> PixelMap {
        let k = 1.0 / scale;
        let t = [[k, 0.0, x + 0.5 * k], [0.0, k, y + 0.5 * k], [0.0, 0.0, 1.0]];
        PixelMap { m: crate::geometry::mat_mul(&gm.matrix(), &t) }
    }

    #[inline]
    pub fn at(&self, i: usize, j: usize) -> (f32, f32) {
        let (x, y) = crate::geometry::project(&self.m, i as f64, j as f64);
        (x as f32, y as f32)
    }
}

/// Phía trên của ảnh đầu ra nằm ở mép nào của ảnh nguồn.
pub fn up_direction(gm: &crate::geometry::GeomMap) -> Up {
    let (cx, cy) = (gm.out_w as f64 / 2.0, gm.out_h as f64 / 2.0);
    let a = gm.to_source(cx, cy);
    let b = gm.to_source(cx, 0.0);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    if dx.abs() > dy.abs() {
        if dx < 0.0 {
            Up::Left
        } else {
            Up::Right
        }
    } else if dy < 0.0 {
        Up::Top
    } else {
        Up::Bottom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locals(m: Mask, rasters: &[Option<Arc<MaskRaster>>]) -> Locals {
        Locals::new(&[m.sanitized()], 400, 300, rasters, None)
    }

    fn adj() -> LocalAdjust {
        LocalAdjust { exposure: 1.0, ..Default::default() }
    }

    #[test]
    fn linear_gradient_falls_off() {
        let m = Mask { kind: MaskKind::Linear, adjust: adj(), ..Default::default() };
        let l = locals(m, &[]);
        // Mặc định: từ (200, 30) tới (200, 150).
        assert!((l.weight(0, 200.0, 10.0, 0.5) - 1.0).abs() < 1e-6);
        assert!((l.weight(0, 200.0, 90.0, 0.5) - 0.5).abs() < 1e-3);
        assert_eq!(l.weight(0, 200.0, 200.0, 0.5), 0.0);
    }

    #[test]
    fn radial_inside_outside_and_invert() {
        let mut m = Mask { kind: MaskKind::Radial, adjust: adj(), ..Default::default() };
        let l = locals(m.clone(), &[]);
        assert_eq!(l.weight(0, 200.0, 150.0, 0.5), 1.0);
        assert_eq!(l.weight(0, 5.0, 5.0, 0.5), 0.0);
        m.invert = true;
        let l = locals(m, &[]);
        assert_eq!(l.weight(0, 200.0, 150.0, 0.5), 0.0);
        assert_eq!(l.weight(0, 5.0, 5.0, 0.5), 1.0);
    }

    #[test]
    fn brush_paint_and_erase() {
        let (w, h) = raster_dims(400, 300);
        assert_eq!((w, h), (400, 300));
        let mut r = MaskRaster::new(w, h);
        let s = Stroke { radius: 0.05, feather: 0.0, points: vec![[0.25, 0.5], [0.75, 0.5]], ..Default::default() };
        r.paint(&s);
        assert!(r.sample(0.5, 0.5) > 0.99);
        assert!(r.sample(0.5, 0.1).abs() < 1e-6);
        // Một nét có nhiều chấm chồng nhau không vượt quá 1.
        assert!(r.data.iter().all(|v| *v <= 1.0 + 1e-6));
        let e = Stroke { erase: true, radius: 0.02, feather: 0.0, points: vec![[0.5, 0.5]], ..Default::default() };
        r.paint(&e);
        assert!(r.sample(0.5, 0.5) < -0.99);
        // Xoá trên gradient: trọng số về 0.
        let m = Mask { kind: MaskKind::Radial, adjust: adj(), strokes: vec![e.clone()], ..Default::default() };
        let mut only_erase = MaskRaster::new(w, h);
        only_erase.paint(&e);
        let l = locals(m, &[Some(Arc::new(only_erase))]);
        assert_eq!(l.weight(0, 200.0, 150.0, 0.5), 0.0);
        assert_eq!(l.weight(0, 230.0, 150.0, 0.5), 1.0);
    }

    #[test]
    fn half_flow_builds_up() {
        let mut r = MaskRaster::new(100, 100);
        let s = Stroke { radius: 0.1, feather: 0.0, flow: 50.0, points: vec![[0.5, 0.5]], ..Default::default() };
        r.paint(&s);
        assert!((r.sample(0.5, 0.5) - 0.5).abs() < 1e-5);
        r.paint(&s);
        assert!((r.sample(0.5, 0.5) - 0.75).abs() < 1e-5);
    }

    #[test]
    fn luminance_range_limits_weight() {
        let m = Mask {
            kind: MaskKind::Brush,
            invert: true, // cọ trống + đảo = toàn ảnh
            range: LumaRange { lo: 60.0, hi: 100.0, smooth: 5.0 },
            adjust: adj(),
            ..Default::default()
        };
        let l = locals(m, &[]);
        assert_eq!(l.weight(0, 10.0, 10.0, 0.9), 1.0);
        assert_eq!(l.weight(0, 10.0, 10.0, 0.3), 0.0);
    }

    #[test]
    fn inactive_masks_are_skipped_unless_overlay() {
        let m = Mask { kind: MaskKind::Radial, ..Default::default() };
        assert!(Locals::new(std::slice::from_ref(&m), 400, 300, &[], None).is_empty());
        let l = Locals::new(&[m], 400, 300, &[], Some(0));
        assert_eq!(l.masks.len(), 1);
        assert_eq!(l.overlay, Some(0));
        assert_eq!(l.masks[0].flags & FLAG_ACTIVE, 0);
    }

    #[test]
    fn display_adjust_is_monotonic_and_neutral() {
        assert_eq!(display_adjust([0.2, 0.4, 0.6], [0.0; 4]), [0.2, 0.4, 0.6]);
        for disp in [[0.5, 1.0, 1.0, 0.0], [-0.5, -1.0, -1.0, 0.0], [0.5, -1.0, 1.0, 0.0], [-0.5, 1.0, -1.0, 0.0]] {
            let mut prev = -1.0;
            for i in 0..=200 {
                let v = display_adjust([i as f32 / 200.0; 3], disp)[0];
                assert!(v >= prev - 1e-6, "{disp:?} @ {i}");
                prev = v;
            }
        }
        // Bão hoà -100 = xám.
        let g = display_adjust([0.6, 0.2, 0.1], [0.0, 0.0, 0.0, -1.0]);
        assert!((g[0] - g[1]).abs() < 1e-6 && (g[1] - g[2]).abs() < 1e-6);
    }

    #[test]
    fn sky_detected_on_synthetic_landscape() {
        // Nửa trên: trời lam sáng phẳng; nửa dưới: đất tối có kết cấu.
        let (w, h) = (200u32, 120u32);
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                if y < 50 {
                    data.extend_from_slice(&[0.25, 0.35, 0.6]);
                } else {
                    let t = if (x / 3 + y / 3) % 2 == 0 { 0.02 } else { 0.08 };
                    data.extend_from_slice(&[t, t * 1.3, t * 0.6]);
                }
            }
        }
        let img = rawka_sys::LinearImage { width: w, height: h, data };
        let r = detect_sky(&img, w, h, Up::Top);
        assert!(r.sample(0.5, 0.2) > 0.9, "{}", r.sample(0.5, 0.2));
        assert!(r.sample(0.5, 0.8) < 0.1, "{}", r.sample(0.5, 0.8));
        // Ảnh xoay: "phía trên" là mép phải của nguồn -> không có trời ở mép đó.
        let r2 = detect_sky(&img, w, h, Up::Bottom);
        assert!(r2.sample(0.5, 0.2) < 0.1);
    }

    #[test]
    fn sanitize_limits() {
        let mut m = Mask::default();
        m.adjust.exposure = 99.0;
        m.amount = f32::NAN;
        m.strokes = vec![
            Stroke { points: vec![], ..Default::default() },
            Stroke { radius: 9.0, points: vec![[f32::NAN, 0.0], [0.5, 0.5]], ..Default::default() },
        ];
        let s = m.sanitized();
        assert_eq!(s.adjust.exposure, 4.0);
        assert_eq!(s.amount, 100.0);
        assert_eq!(s.strokes.len(), 1);
        assert_eq!(s.strokes[0].points, vec![[0.5, 0.5]]);
        assert_eq!(s.strokes[0].radius, 0.5);
    }
}
