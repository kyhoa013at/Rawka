//! Hình học: xoay 90°/lật, xoay tinh (thẳng ảnh) và cắt.
//!
//! Các không gian toạ độ (liên tục, đơn vị = điểm ảnh độ phân giải gốc, tâm điểm ảnh ở +0.5):
//! - **nguồn** S: ảnh sau giải mã (và sau sửa ống kính), kích thước W×H;
//! - **định hướng** O: sau `rotate90` lần xoay 90° theo chiều kim đồng hồ rồi lật ngang, W'×H';
//! - **khung xoay**: O xoay `angle` độ quanh tâm, cùng kích thước W'×H';
//! - **đầu ra**: vùng `crop` (chuẩn hoá theo W'×H') của khung xoay.
//!
//! `GeomMap::to_source` ánh xạ ngược đầu ra -> nguồn để lấy mẫu.

use crate::params::Geometry;

#[derive(Debug, Clone, Copy)]
pub struct GeomMap {
    w: f64,
    h: f64,
    ow: f64,
    rot: u8,
    flip: bool,
    cos: f64,
    sin: f64,
    cx: f64,
    cy: f64,
    crop_x: f64,
    crop_y: f64,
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

impl GeomMap {
    pub fn new(w: u32, h: u32, g: &Geometry) -> Self {
        let g = g.sanitized();
        let (ow, oh) = oriented_dims(w, h, &g);
        let (out_w, out_h) = output_dims(w, h, &g);
        let t = (g.angle as f64).to_radians();
        GeomMap {
            w: w as f64,
            h: h as f64,
            ow: ow as f64,
            rot: g.rotate90 % 4,
            flip: g.flip_h,
            cos: t.cos(),
            sin: t.sin(),
            cx: ow as f64 / 2.0,
            cy: oh as f64 / 2.0,
            crop_x: g.crop.x as f64 * ow as f64,
            crop_y: g.crop.y as f64 * oh as f64,
            out_w,
            out_h,
        }
    }

    /// Đầu ra (u, v) -> nguồn (x, y).
    #[inline]
    pub fn to_source(&self, u: f64, v: f64) -> (f64, f64) {
        // Khung xoay -> O: xoay ngược quanh tâm.
        let (px, py) = (u + self.crop_x - self.cx, v + self.crop_y - self.cy);
        let mut x = self.cos * px + self.sin * py + self.cx;
        let y = -self.sin * px + self.cos * py + self.cy;
        if self.flip {
            x = self.ow - x;
        }
        // O -> S: ngược phép xoay 90°.
        match self.rot {
            1 => (y, self.h - x),
            2 => (self.w - x, self.h - y),
            3 => (self.w - y, x),
            _ => (x, y),
        }
    }

    /// Hình chữ nhật bao (trong toạ độ nguồn) của vùng đầu ra [u0,u1]×[v0,v1].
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
    }
}
