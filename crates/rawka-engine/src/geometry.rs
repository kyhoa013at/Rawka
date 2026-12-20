//! Hình học: xoay 90°/lật, chỉnh phối cảnh (Upright), xoay tinh (thẳng ảnh) và cắt.
//!
//! Các không gian toạ độ (liên tục, đơn vị = điểm ảnh độ phân giải gốc, tâm điểm ảnh ở +0.5):
//! - **nguồn** S: ảnh sau giải mã (và sau sửa ống kính), kích thước W×H;
//! - **định hướng** O: sau `rotate90` lần xoay 90° theo chiều kim đồng hồ rồi lật ngang, W'×H';
//! - **phối cảnh** P: O qua phép chiếu `Perspective::homography` (nghiêng dọc/ngang quanh tâm,
//!   tỉ lệ khung, phóng, dời), cùng kích thước W'×H';
//! - **khung xoay**: P xoay `angle` độ quanh tâm;
//! - **đầu ra**: vùng `crop` (chuẩn hoá theo W'×H') của khung xoay.
//!
//! Cả chuỗi đầu ra -> nguồn là một phép chiếu 3×3 (`GeomMap::matrix`). Giao diện tính giống hệt
//! (ui/masks.js: geom, toSource, fromSource).

use crate::params::{Geometry, Perspective};

pub type Mat3 = [[f64; 3]; 3];

const ID: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

pub fn mat_mul(a: &Mat3, b: &Mat3) -> Mat3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

pub fn mat_inv(m: &Mat3) -> Mat3 {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let k = 1.0 / det;
    [
        [(e * i - f * h) * k, (c * h - b * i) * k, (b * f - c * e) * k],
        [(f * g - d * i) * k, (a * i - c * g) * k, (c * d - a * f) * k],
        [(d * h - e * g) * k, (b * g - a * h) * k, (a * e - b * d) * k],
    ]
}

#[inline]
pub fn project(m: &Mat3, x: f64, y: f64) -> (f64, f64) {
    let w = m[2][0] * x + m[2][1] * y + m[2][2];
    let w = if w.abs() < 1e-12 { 1e-12f64.copysign(w) } else { w };
    ((m[0][0] * x + m[0][1] * y + m[0][2]) / w, (m[1][0] * x + m[1][1] * y + m[1][2]) / w)
}

fn translate(x: f64, y: f64) -> Mat3 {
    [[1.0, 0.0, x], [0.0, 1.0, y], [0.0, 0.0, 1.0]]
}

/// Góc nghiêng tối đa (độ) của Dọc/Ngang ở ±100.
pub const PERSPECTIVE_MAX_DEG: f64 = 30.0;

impl Perspective {
    /// Phép chiếu O -> P (trước khi bù phóng của "giữ trong ảnh") cho khung `w`×`h`.
    ///
    /// Nghiêng: xoay camera quanh trục ngang (Dọc) và trục đứng (Ngang) qua tâm ảnh, tiêu cự
    /// giả định bằng cạnh dài. Dọc âm = kéo phần trên ra (sửa nhà cao bị chụm khi chụp ngước).
    fn raw_homography(&self, w: f64, h: f64) -> Mat3 {
        let (cx, cy) = (w / 2.0, h / 2.0);
        let f = w.max(h);
        let tv = (-self.vertical as f64 / 100.0 * PERSPECTIVE_MAX_DEG).to_radians();
        let th = (self.horizontal as f64 / 100.0 * PERSPECTIVE_MAX_DEG).to_radians();
        let (sv, cv) = tv.sin_cos();
        let (sh, ch) = th.sin_cos();
        // R = Ry(th) · Rx(tv)
        let rx: Mat3 = [[1.0, 0.0, 0.0], [0.0, cv, -sv], [0.0, sv, cv]];
        let ry: Mat3 = [[ch, 0.0, sh], [0.0, 1.0, 0.0], [-sh, 0.0, ch]];
        let r = mat_mul(&ry, &rx);
        let k: Mat3 = [[f, 0.0, cx], [0.0, f, cy], [0.0, 0.0, 1.0]];
        let kinv: Mat3 = [[1.0 / f, 0.0, -cx / f], [0.0, 1.0 / f, -cy / f], [0.0, 0.0, 1.0]];
        let hm = mat_mul(&k, &mat_mul(&r, &kinv));
        // Giữ tâm ảnh đứng yên (phép chiếu làm tâm trôi khi nghiêng cả hai chiều).
        let (pcx, pcy) = project(&hm, cx, cy);
        let hm = mat_mul(&translate(cx - pcx, cy - pcy), &hm);
        // Tỉ lệ khung, phóng, dời quanh tâm.
        let a = self.aspect as f64 / 100.0;
        let (sx, sy) = (2f64.powf(a * 0.5).sqrt(), 1.0 / 2f64.powf(a * 0.5).sqrt());
        let s = self.scale as f64 / 100.0;
        let (ox, oy) = (self.x_offset as f64 / 100.0 * w * 0.25, self.y_offset as f64 / 100.0 * h * 0.25);
        let post: Mat3 = [[sx * s, 0.0, cx + ox - sx * s * cx], [0.0, sy * s, cy + oy - sy * s * cy], [0.0, 0.0, 1.0]];
        mat_mul(&post, &hm)
    }

    pub fn is_identity(&self) -> bool {
        *self == Perspective::default()
    }

    /// Phép chiếu O -> P cho khung `w`×`h`. Có "giữ trong ảnh" thì phóng thêm quanh tâm vừa đủ để
    /// cả khung P lấy mẫu trong ảnh (không lộ góc trống).
    pub fn homography(&self, w: f64, h: f64) -> Mat3 {
        let hm = self.raw_homography(w, h);
        if !self.constrain || self.is_identity_shape() {
            return hm;
        }
        let z = constrain_zoom(&hm, w, h);
        let (cx, cy) = (w / 2.0, h / 2.0);
        let zm: Mat3 = [[z, 0.0, cx - z * cx], [0.0, z, cy - z * cy], [0.0, 0.0, 1.0]];
        mat_mul(&zm, &hm)
    }

    /// Không nghiêng, không đổi tỉ lệ khung: "giữ trong ảnh" không cần phóng.
    fn is_identity_shape(&self) -> bool {
        self.vertical == 0.0
            && self.horizontal == 0.0
            && self.aspect == 0.0
            && self.x_offset == 0.0
            && self.y_offset == 0.0
    }
}

/// Hệ số phóng nhỏ nhất (>= 1 lần so với hiện tại... có thể < 1 nếu đang phóng to) để mọi điểm trên
/// biên khung P ánh xạ ngược vào trong ảnh O. Tìm nhị phân 40 bước, giống ui/masks.js.
fn constrain_zoom(hm: &Mat3, w: f64, h: f64) -> f64 {
    let (cx, cy) = (w / 2.0, h / 2.0);
    let inside = |z: f64| {
        let zm: Mat3 = [[z, 0.0, cx - z * cx], [0.0, z, cy - z * cy], [0.0, 0.0, 1.0]];
        let inv = mat_inv(&mat_mul(&zm, hm));
        (0..=16).all(|k| {
            let t = k as f64 / 16.0;
            [(t * w, 0.0), (t * w, h), (0.0, t * h), (w, t * h)].iter().all(|&(x, y)| {
                let (sx, sy) = project(&inv, x, y);
                sx >= -0.5 && sy >= -0.5 && sx <= w + 0.5 && sy <= h + 0.5
            })
        })
    };
    let (mut lo, mut hi) = (0.25f64, 8.0f64);
    if inside(lo) {
        // Rất co lại mà vẫn trong ảnh: lấy nhỏ nhất có thể trong khoảng.
        hi = lo;
    }
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if inside(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

#[derive(Debug, Clone, Copy)]
pub struct GeomMap {
    /// Đầu ra -> nguồn.
    m: Mat3,
    /// Nguồn -> đầu ra.
    inv: Mat3,
    /// Có phép chiếu thật sự (không chỉ affine).
    projective: bool,
    pub out_w: u32,
    pub out_h: u32,
}

/// Kích thước sau định hướng (xoay 90° lẻ lần thì đổi chiều).
pub fn oriented_dims(w: u32, h: u32, g: &Geometry) -> (u32, u32) {
    if g.rotate90 % 2 == 1 {
        (h, w)
    } else {
        (w, h)
    }
}

/// Kích thước ảnh đầu ra (độ phân giải gốc). Giao diện tính giống hệt (ui/main.js: outputDims).
pub fn output_dims(w: u32, h: u32, g: &Geometry) -> (u32, u32) {
    let (ow, oh) = oriented_dims(w, h, g);
    let cw = ((g.crop.w as f64 * ow as f64).round() as u32).clamp(1, ow.max(1));
    let ch = ((g.crop.h as f64 * oh as f64).round() as u32).clamp(1, oh.max(1));
    (cw, ch)
}

/// Phép biến đổi O -> S (ngược của định hướng): xoay 90° `rot` lần rồi lật ngang.
fn orient_to_source(w: f64, h: f64, ow: f64, rot: u8, flip: bool) -> Mat3 {
    let flip_m: Mat3 = if flip { [[-1.0, 0.0, ow], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] } else { ID };
    let r: Mat3 = match rot {
        // (x, y) -> (y, H - x)
        1 => [[0.0, 1.0, 0.0], [-1.0, 0.0, h], [0.0, 0.0, 1.0]],
        2 => [[-1.0, 0.0, w], [0.0, -1.0, h], [0.0, 0.0, 1.0]],
        // (x, y) -> (W - y, x)
        3 => [[0.0, -1.0, w], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        _ => ID,
    };
    mat_mul(&r, &flip_m)
}

impl GeomMap {
    pub fn new(w: u32, h: u32, g: &Geometry) -> Self {
        let g = g.sanitized();
        let (ow, oh) = oriented_dims(w, h, &g);
        let (out_w, out_h) = output_dims(w, h, &g);
        let (owf, ohf) = (ow as f64, oh as f64);
        let (cx, cy) = (owf / 2.0, ohf / 2.0);
        let t = (g.angle as f64).to_radians();
        let (sn, cs) = t.sin_cos();
        // Đầu ra -> khung xoay (dời theo vùng cắt) -> P (xoay ngược quanh tâm).
        let crop = translate(g.crop.x as f64 * owf, g.crop.y as f64 * ohf);
        let rot: Mat3 = [[cs, sn, cx - cs * cx - sn * cy], [-sn, cs, cy + sn * cx - cs * cy], [0.0, 0.0, 1.0]];
        let persp = mat_inv(&g.perspective.homography(owf, ohf));
        let orient = orient_to_source(w as f64, h as f64, owf, g.rotate90 % 4, g.flip_h);
        let m = mat_mul(&orient, &mat_mul(&persp, &mat_mul(&rot, &crop)));
        GeomMap { m, inv: mat_inv(&m), projective: !g.perspective.is_identity(), out_w, out_h }
    }

    /// Ma trận chiếu đầu ra -> nguồn.
    pub fn matrix(&self) -> Mat3 {
        self.m
    }

    pub fn is_projective(&self) -> bool {
        self.projective
    }

    /// Đầu ra (u, v) -> nguồn (x, y).
    #[inline]
    pub fn to_source(&self, u: f64, v: f64) -> (f64, f64) {
        project(&self.m, u, v)
    }

    /// Nguồn (x, y) -> đầu ra (u, v).
    #[inline]
    pub fn from_source(&self, x: f64, y: f64) -> (f64, f64) {
        project(&self.inv, x, y)
    }

    /// Hình chữ nhật bao (trong toạ độ nguồn) của vùng đầu ra [u0,u1]×[v0,v1]. Phép chiếu biến
    /// hình chữ nhật thành tứ giác lồi, nên bốn góc là đủ.
    pub fn source_bounds(&self, u0: f64, v0: f64, u1: f64, v1: f64) -> (f64, f64, f64, f64) {
        let pts = [self.to_source(u0, v0), self.to_source(u1, v0), self.to_source(u0, v1), self.to_source(u1, v1)];
        let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (x, y) in pts {
            b.0 = b.0.min(x);
            b.1 = b.1.min(y);
            b.2 = b.2.max(x);
            b.3 = b.3.max(y);
        }
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::CropRect;

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
    }

    #[test]
    fn identity() {
        let m = GeomMap::new(400, 300, &Geometry::default());
        assert_eq!((m.out_w, m.out_h), (400, 300));
        assert!(close(m.to_source(10.5, 20.5), (10.5, 20.5)));
        assert!(!m.is_projective());
    }

    #[test]
    fn rotations_map_corners() {
        // Góc trên-trái của đầu ra sau khi xoay 90° CW là góc dưới-trái của ảnh nguồn.
        let g = Geometry { rotate90: 1, ..Default::default() };
        let m = GeomMap::new(400, 300, &g);
        assert_eq!((m.out_w, m.out_h), (300, 400));
        assert!(close(m.to_source(0.0, 0.0), (0.0, 300.0)));
        let g = Geometry { rotate90: 2, ..Default::default() };
        assert!(close(GeomMap::new(400, 300, &g).to_source(0.0, 0.0), (400.0, 300.0)));
        let g = Geometry { rotate90: 3, ..Default::default() };
        assert!(close(GeomMap::new(400, 300, &g).to_source(0.0, 0.0), (400.0, 0.0)));
        let g = Geometry { flip_h: true, ..Default::default() };
        assert!(close(GeomMap::new(400, 300, &g).to_source(0.0, 0.0), (400.0, 0.0)));
        let g = Geometry { rotate90: 1, flip_h: true, ..Default::default() };
        // Lật sau khi xoay: góc trên-trái đầu ra = góc trên-trái của ảnh đã xoay lật = (0, 0) nguồn.
        assert!(close(GeomMap::new(400, 300, &g).to_source(0.0, 0.0), (0.0, 0.0)));
    }

    #[test]
    fn crop_and_angle() {
        let g = Geometry { crop: CropRect { x: 0.25, y: 0.5, w: 0.5, h: 0.5 }, ..Default::default() };
        let m = GeomMap::new(400, 300, &g);
        assert_eq!((m.out_w, m.out_h), (200, 150));
        assert!(close(m.to_source(0.0, 0.0), (100.0, 150.0)));
        // Tâm ảnh bất biến khi xoay tinh.
        let g = Geometry { angle: 7.0, ..Default::default() };
        let m = GeomMap::new(400, 300, &g);
        assert!(close(m.to_source(200.0, 150.0), (200.0, 150.0)));
        // Xoay 90° tinh == một lần rotate90 (cho ảnh vuông).
        let a = GeomMap::new(300, 300, &Geometry { angle: 45.0, ..Default::default() });
        let p = a.to_source(150.0 + 10.0, 150.0);
        assert!((p.0 - (150.0 + 10.0 * 0.5f64.sqrt())).abs() < 1e-9);
        // Ngược lại.
        let q = a.from_source(p.0, p.1);
        assert!(close(q, (160.0, 150.0)));
    }

    #[test]
    fn negative_vertical_widens_top() {
        let g = Geometry { perspective: Perspective { vertical: -50.0, ..Default::default() }, ..Default::default() };
        let m = GeomMap::new(400, 300, &g);
        assert!(m.is_projective());
        // Tâm đứng yên.
        let c = m.to_source(200.0, 150.0);
        assert!((c.0 - 200.0).abs() < 1e-6 && (c.1 - 150.0).abs() < 1e-6, "{c:?}");
        // Hàng trên của đầu ra lấy từ đoạn nguồn hẹp hơn hàng dưới: phần trên được kéo giãn ra.
        let top = m.to_source(400.0, 0.0).0 - m.to_source(0.0, 0.0).0;
        let bottom = m.to_source(400.0, 300.0).0 - m.to_source(0.0, 300.0).0;
        assert!(top < bottom, "{top} {bottom}");
        // Đường dọc giữa vẫn dọc.
        assert!((m.to_source(200.0, 0.0).0 - 200.0).abs() < 1e-6);
    }

    #[test]
    fn constrain_keeps_frame_inside_source() {
        let p = Perspective { vertical: 60.0, horizontal: -30.0, constrain: true, ..Default::default() };
        let m = GeomMap::new(600, 400, &Geometry { perspective: p, ..Default::default() });
        for (u, v) in [(0.0, 0.0), (600.0, 0.0), (0.0, 400.0), (600.0, 400.0), (300.0, 0.0), (0.0, 200.0)] {
            let (x, y) = m.to_source(u, v);
            assert!((-0.6..=600.6).contains(&x) && (-0.6..=400.6).contains(&y), "({u},{v}) -> ({x},{y})");
        }
        // Không giữ thì có góc rơi ra ngoài.
        let m = GeomMap::new(
            600,
            400,
            &Geometry { perspective: Perspective { constrain: false, ..p }, ..Default::default() },
        );
        let outside = [(0.0, 0.0), (600.0, 0.0), (0.0, 400.0), (600.0, 400.0)].iter().any(|&(u, v)| {
            let (x, y) = m.to_source(u, v);
            !(-0.6..=600.6).contains(&x) || !(-0.6..=400.6).contains(&y)
        });
        assert!(outside);
    }

    /// Giá trị tham chiếu cho ui/masks.js (chạy `node` trên cùng tham số phải ra cùng số).
    #[test]
    fn reference_values_for_ui() {
        let g = Geometry {
            rotate90: 1,
            flip_h: true,
            angle: 3.0,
            crop: CropRect { x: 0.1, y: 0.05, w: 0.8, h: 0.9 },
            perspective: Perspective {
                vertical: -40.0,
                horizontal: 25.0,
                aspect: 10.0,
                scale: 110.0,
                x_offset: 5.0,
                y_offset: -8.0,
                constrain: true,
            },
        };
        let m = GeomMap::new(6000, 4000, &g);
        let p = m.to_source(1234.5, 2345.5);
        eprintln!("tham chiếu: {p:?}");
        let back = m.from_source(p.0, p.1);
        assert!(close((back.0 * 1e-3, back.1 * 1e-3), (1.2345, 2.3455)));
    }
}
