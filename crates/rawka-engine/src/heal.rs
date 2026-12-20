//! Xoá vết (healing / clone) trên ảnh đã sửa ống kính, theo toạ độ ảnh nguồn.
//!
//! Mỗi vết là một đĩa đích (x, y, bán kính) lấy điểm ảnh từ một đĩa nguồn cùng cỡ (sx, sy).
//! - Clone: chép thẳng.
//! - Heal: chép nguồn rồi cộng thêm phần chênh lệch giữa viền đĩa đích và viền đĩa nguồn, nội
//!   suy điều hoà vào trong (tích phân Poisson trên đĩa = nghiệm phương trình Laplace, tức
//!   "seamless cloning"). Kết cấu lấy từ nguồn, còn màu và độ sáng khớp với xung quanh đích.
//!
//! Vết áp dụng theo thứ tự, vết sau có thể lấy từ chỗ đã sửa bởi vết trước. Để vùng xem 100% và
//! xuất file theo dải khớp với ảnh toàn bộ, `expand_bounds` nới vùng cần đọc cho đủ đĩa nguồn và
//! đĩa đích của mọi vết chạm vào vùng.

use crate::params::{EditParams, Spot, SpotMode};
use rawka_sys::{LinearImage, Rect};

/// Vết đã đổi sang toạ độ điểm ảnh của mức đang xử lý (tâm điểm ảnh i ở i).
#[derive(Debug, Clone, Copy, PartialEq)]
struct LSpot {
    cx: f64,
    cy: f64,
    sx: f64,
    sy: f64,
    r: f64,
    /// Bán kính phần cứng (không mềm).
    hard: f64,
    opacity: f32,
    heal: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HealOp {
    spots: Vec<LSpot>,
}

impl HealOp {
    /// `factor` = kích thước gốc / kích thước mức.
    pub fn from_params(p: &EditParams, full_w: u32, full_h: u32, factor: f64) -> Option<Self> {
        let long = full_w.max(full_h) as f64;
        let spots: Vec<LSpot> = p
            .spots
            .iter()
            .filter(|s| s.opacity > 0.0)
            .map(|s: &Spot| {
                let r = (s.radius as f64 * long / factor).max(1.0);
                LSpot {
                    cx: s.x as f64 * full_w as f64 / factor - 0.5,
                    cy: s.y as f64 * full_h as f64 / factor - 0.5,
                    sx: s.sx as f64 * full_w as f64 / factor - 0.5,
                    sy: s.sy as f64 * full_h as f64 / factor - 0.5,
                    r,
                    hard: r * (1.0 - s.feather as f64 / 100.0),
                    opacity: s.opacity / 100.0,
                    heal: s.mode == SpotMode::Heal,
                }
            })
            .collect();
        (!spots.is_empty()).then_some(HealOp { spots })
    }

    /// Nới `r` (điểm ảnh của mức) cho đủ mọi đĩa nguồn/đích của các vết liên quan.
    pub fn expand_bounds(&self, r: Rect) -> Rect {
        let (mut x0, mut y0, mut x1, mut y1) = (r.x as f64, r.y as f64, (r.x + r.w) as f64, (r.y + r.h) as f64);
        let mut used = vec![false; self.spots.len()];
        // Lặp tới khi ổn định: vết nới vùng có thể làm vùng chạm thêm vết khác.
        loop {
            let mut changed = false;
            for (k, s) in self.spots.iter().enumerate().rev() {
                if used[k] {
                    continue;
                }
                let m = s.r + 3.0;
                let touches = s.cx + m > x0 && s.cx - m < x1 && s.cy + m > y0 && s.cy - m < y1;
                if touches {
                    used[k] = true;
                    changed = true;
                    for (px, py) in [(s.cx, s.cy), (s.sx, s.sy)] {
                        x0 = x0.min(px - m);
                        y0 = y0.min(py - m);
                        x1 = x1.max(px + m);
                        y1 = y1.max(py + m);
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let (x0, y0) = (x0.floor() as i32, y0.floor() as i32);
        Rect { x: x0, y: y0, w: x1.ceil() as i32 - x0, h: y1.ceil() as i32 - y0 }
    }

    /// Áp dụng tại chỗ trên `buf` (w×h, góc trên-trái ở (ox, oy) theo điểm ảnh của mức). Mức có
    /// kích thước `lw`×`lh`: điểm lấy mẫu ra ngoài mức bị kẹp vào mép mức như nhau ở mọi vùng.
    pub fn apply(&self, buf: &mut [f32], w: usize, h: usize, ox: i32, oy: i32, lw: u32, lh: u32) {
        // Vùng hợp lệ để lấy mẫu (giao của buf với mức).
        let (vx0, vy0) = (ox.max(0) as f64, oy.max(0) as f64);
        let (vx1, vy1) = (((ox + w as i32).min(lw as i32) - 1) as f64, ((oy + h as i32).min(lh as i32) - 1) as f64);
        for s in &self.spots {
            apply_spot(buf, w, h, ox, oy, (vx0, vy0, vx1, vy1), s);
        }
    }
}

#[inline]
fn sample(buf: &[f32], w: usize, ox: i32, oy: i32, v: (f64, f64, f64, f64), x: f64, y: f64) -> [f32; 3] {
    let x = x.clamp(v.0, v.2) - ox as f64;
    let y = y.clamp(v.1, v.3) - oy as f64;
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let xmax = (v.2 as i32 - ox) as usize;
    let ymax = (v.3 as i32 - oy) as usize;
    let (x1, y1) = ((x0 + 1).min(xmax), (y0 + 1).min(ymax));
    let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
    let px = |xx: usize, yy: usize| &buf[(yy * w + xx) * 3..(yy * w + xx) * 3 + 3];
    let (a, b, c, d) = (px(x0, y0), px(x1, y0), px(x0, y1), px(x1, y1));
    std::array::from_fn(|k| {
        let t = a[k] + (b[k] - a[k]) * fx;
        let u = c[k] + (d[k] - c[k]) * fx;
        t + (u - t) * fy
    })
}

#[inline]
fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    if e1 <= e0 {
        return if x < e0 { 0.0 } else { 1.0 };
    }
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn apply_spot(buf: &mut [f32], w: usize, h: usize, ox: i32, oy: i32, v: (f64, f64, f64, f64), s: &LSpot) {
    // Phần đĩa đích nằm trong buf.
    let bx0 = ((s.cx - s.r).floor() as i32 - ox).max(0);
    let by0 = ((s.cy - s.r).floor() as i32 - oy).max(0);
    let bx1 = ((s.cx + s.r).ceil() as i32 - ox).min(w as i32 - 1);
    let by1 = ((s.cy + s.r).ceil() as i32 - oy).min(h as i32 - 1);
    if bx0 > bx1 || by0 > by1 {
        return;
    }
    let (dx, dy) = (s.sx - s.cx, s.sy - s.cy);

    // Chênh lệch trên viền (đích − nguồn), lấy trung bình qua 3 vòng sát mép.
    let n = ((std::f64::consts::TAU * s.r / 2.0).round() as usize).clamp(16, 160);
    let mut ring: Vec<(f64, f64, [f32; 3])> = Vec::with_capacity(n);
    if s.heal {
        for k in 0..n {
            let t = std::f64::consts::TAU * k as f64 / n as f64;
            let (c, sn) = (t.cos(), t.sin());
            let mut g = [0f32; 3];
            for rr in [s.r - 1.0, s.r, s.r + 1.0] {
                let rr = rr.max(0.5);
                let d = sample(buf, w, ox, oy, v, s.cx + c * rr, s.cy + sn * rr);
                let q = sample(buf, w, ox, oy, v, s.sx + c * rr, s.sy + sn * rr);
                for i in 0..3 {
                    g[i] += (d[i] - q[i]) / 3.0;
                }
            }
            ring.push((c, sn, g));
        }
    }

    // Chép phần nguồn ra trước (đĩa nguồn và đích có thể chồng nhau).
    let (pw, ph) = ((bx1 - bx0 + 1) as usize, (by1 - by0 + 1) as usize);
    let mut out = vec![0f32; pw * ph * 3];
    let mut alpha = vec![0f32; pw * ph];
    for j in 0..ph {
        for i in 0..pw {
            let x = (bx0 + i as i32 + ox) as f64;
            let y = (by0 + j as i32 + oy) as f64;
            let (ex, ey) = (x - s.cx, y - s.cy);
            let d = (ex * ex + ey * ey).sqrt();
            if d > s.r {
                continue;
            }
            let a = s.opacity as f64 * (1.0 - smoothstep(s.hard, s.r, d));
            if a <= 0.0 {
                continue;
            }
            let mut px = sample(buf, w, ox, oy, v, x + dx, y + dy);
            if s.heal {
                // Nhân Poisson rời rạc, chuẩn hoá: u(ρ,θ) = Σ P_k g_k / Σ P_k.
                let rho = (d / s.r).min(0.999);
                let (ux, uy) = if d > 1e-9 { (ex / d, ey / d) } else { (1.0, 0.0) };
                let rho2 = rho * rho;
                let (mut acc, mut wsum) = ([0f64; 3], 0.0);
                for (c, sn, g) in &ring {
                    let cosd = ux * c + uy * sn;
                    let pk = (1.0 - rho2) / (1.0 - 2.0 * rho * cosd + rho2);
                    wsum += pk;
                    for i in 0..3 {
                        acc[i] += pk * g[i] as f64;
                    }
                }
                for i in 0..3 {
                    px[i] = (px[i] + (acc[i] / wsum) as f32).max(0.0);
                }
            }
            let o = (j * pw + i) * 3;
            out[o..o + 3].copy_from_slice(&px);
            alpha[j * pw + i] = a as f32;
        }
    }
    for j in 0..ph {
        for i in 0..pw {
            let a = alpha[j * pw + i];
            if a <= 0.0 {
                continue;
            }
            let b = ((by0 as usize + j) * w + bx0 as usize + i) * 3;
            let o = (j * pw + i) * 3;
            for c in 0..3 {
                buf[b + c] += (out[o + c] - buf[b + c]) * a;
            }
        }
    }
}

/// Tìm chỗ lấy mẫu tự động cho vết tại (x, y) (chuẩn hoá 0..1), bán kính theo cạnh dài: đĩa
/// cùng cỡ gần đó có viền giống viền đích nhất và bên trong ít chi tiết lạ. Tìm trên `img` là
/// một mức thu nhỏ của ảnh gốc `full_w`×`full_h`.
pub fn find_source(img: &LinearImage, full_w: u32, full_h: u32, x: f32, y: f32, radius: f32) -> (f32, f32) {
    let f = full_w as f64 / img.width as f64;
    let (w, h) = (img.width as usize, img.height as usize);
    let long = full_w.max(full_h) as f64;
    let r = (radius as f64 * long / f).max(1.5);
    let cx = x as f64 * full_w as f64 / f - 0.5;
    let cy = y as f64 * full_h as f64 / f - 0.5;
    let v = (0.0, 0.0, (w - 1) as f64, (h - 1) as f64);
    let gamma = |p: [f32; 3]| p.map(|c| c.max(0.0).powf(1.0 / 2.2));
    let at = |px: f64, py: f64| gamma(sample(&img.data, w, 0, 0, v, px, py));
    const NR: usize = 24;
    let ring_of = |px: f64, py: f64| -> Vec<[f32; 3]> {
        let mut out = Vec::with_capacity(NR * 2);
        for k in 0..NR {
            let t = std::f64::consts::TAU * k as f64 / NR as f64;
            for rr in [1.05, 1.3] {
                out.push(at(px + t.cos() * r * rr, py + t.sin() * r * rr));
            }
        }
        out
    };
    // Độ "bận" bên trong: biến thiên độ sáng giữa các điểm lân cận trên lưới thưa.
    let busy = |px: f64, py: f64| -> f32 {
        let mut acc = 0.0;
        let mut n = 0;
        let st = (r / 3.0).max(1.0);
        for j in -2..=2 {
            for i in -2..=2 {
                let (qx, qy) = (px + i as f64 * st * 0.9, py + j as f64 * st * 0.9);
                let a = at(qx, qy);
                let b = at(qx + st * 0.5, qy);
                let c = at(qx, qy + st * 0.5);
                acc += (0..3).map(|k| (a[k] - b[k]).abs() + (a[k] - c[k]).abs()).sum::<f32>();
                n += 1;
            }
        }
        acc / n as f32
    };
    let dest_ring = ring_of(cx, cy);
    let dest_busy = {
        // Độ bận của vùng quanh vết (không lấy bên trong vì đó là vết cần xoá).
        let mut acc = 0.0;
        for k in 0..NR {
            let a = dest_ring[k * 2];
            let b = dest_ring[(k * 2 + 2) % dest_ring.len()];
            acc += (0..3).map(|i| (a[i] - b[i]).abs()).sum::<f32>();
        }
        acc / NR as f32
    };
    let mut best = (f32::MAX, cx + 2.5 * r, cy);
    for dist in [2.2, 2.8, 3.6, 4.6, 6.0] {
        for k in 0..24 {
            let t = std::f64::consts::TAU * k as f64 / 24.0;
            let (px, py) = (cx + t.cos() * r * dist, cy + t.sin() * r * dist);
            let m = r * 1.35;
            if px - m < 0.0 || py - m < 0.0 || px + m > (w - 1) as f64 || py + m > (h - 1) as f64 {
                continue;
            }
            let ring = ring_of(px, py);
            let ssd: f32 = ring
                .iter()
                .zip(&dest_ring)
                .map(|(a, b)| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>())
                .sum::<f32>()
                / ring.len() as f32;
            let cost = ssd + 0.02 * (busy(px, py) - dest_busy).max(0.0) + 0.0004 * dist as f32;
            if cost < best.0 {
                best = (cost, px, py);
            }
        }
    }
    let nx = ((best.1 + 0.5) * f / full_w as f64) as f32;
    let ny = ((best.2 + 0.5) * f / full_h as f64) as f32;
    (nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn textured(w: usize, h: usize) -> Vec<f32> {
        let mut v = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                // Gradient chậm + kết cấu mịn.
                let base = 0.1 + 0.4 * x as f32 / w as f32;
                let tex = 0.02 * (((x * 7 + y * 13) % 5) as f32 - 2.0);
                v.extend_from_slice(&[base + tex, base * 0.8 + tex, base * 0.6 + tex]);
            }
        }
        v
    }

    fn spot(x: f32, y: f32, sx: f32, sy: f32, mode: SpotMode) -> Spot {
        Spot { x, y, sx, sy, radius: 0.05, feather: 30.0, opacity: 100.0, mode }
    }

    #[test]
    fn heal_matches_surroundings_and_clone_copies() {
        let (w, h) = (200usize, 100usize);
        let mut img = textured(w, h);
        // Vết tối giữa ảnh.
        for y in 45..55 {
            for x in 95..105 {
                img[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&[0.0, 0.0, 0.0]);
            }
        }
        let orig = textured(w, h);
        let p = EditParams { spots: vec![spot(0.5, 0.5, 0.3, 0.5, SpotMode::Heal)], ..Default::default() };
        let op = HealOp::from_params(&p, w as u32, h as u32, 1.0).unwrap();
        let mut healed = img.clone();
        op.apply(&mut healed, w, h, 0, 0, w as u32, h as u32);
        // Nguồn ở x = 60 tối hơn (gradient) nhưng heal khớp lại độ sáng quanh đích.
        let px = |v: &[f32], x: usize, y: usize| v[(y * w + x) * 3];
        let err = (px(&healed, 100, 50) - px(&orig, 100, 50)).abs();
        assert!(err < 0.03, "heal lệch {err}");
        let mut cloned = img.clone();
        let p = EditParams { spots: vec![spot(0.5, 0.5, 0.3, 0.5, SpotMode::Clone)], ..Default::default() };
        HealOp::from_params(&p, w as u32, h as u32, 1.0).unwrap().apply(&mut cloned, w, h, 0, 0, w as u32, h as u32);
        // Clone giữ độ sáng của nguồn (tối hơn đích ~0.08).
        assert!((px(&cloned, 100, 50) - px(&orig, 60, 50)).abs() < 0.01);
        // Ngoài đĩa không đổi.
        assert_eq!(px(&healed, 10, 10), px(&img, 10, 10));
    }

    #[test]
    fn region_with_spots_matches_full() {
        let (w, h) = (200usize, 100usize);
        let img = textured(w, h);
        let p = EditParams {
            spots: vec![spot(0.5, 0.5, 0.2, 0.4, SpotMode::Heal), spot(0.2, 0.45, 0.8, 0.6, SpotMode::Heal)],
            ..Default::default()
        };
        let op = HealOp::from_params(&p, w as u32, h as u32, 1.0).unwrap();
        let mut full = img.clone();
        op.apply(&mut full, w, h, 0, 0, w as u32, h as u32);
        // Vùng nhỏ quanh vết 1, nới theo expand_bounds.
        let r = op.expand_bounds(Rect { x: 95, y: 45, w: 10, h: 10 });
        let r = Rect {
            x: r.x.max(0),
            y: r.y.max(0),
            w: (r.x + r.w).min(w as i32) - r.x.max(0),
            h: (r.y + r.h).min(h as i32) - r.y.max(0),
        };
        let mut sub: Vec<f32> = Vec::new();
        for y in r.y..r.y + r.h {
            let s = (y as usize * w + r.x as usize) * 3;
            sub.extend_from_slice(&img[s..s + r.w as usize * 3]);
        }
        op.apply(&mut sub, r.w as usize, r.h as usize, r.x, r.y, w as u32, h as u32);
        for y in 45..55 {
            for x in 95..105 {
                let a = sub[((y - r.y as usize) * r.w as usize + x - r.x as usize) * 3];
                let b = full[(y * w + x) * 3];
                assert!((a - b).abs() < 1e-5, "({x},{y}) {a} {b}");
            }
        }
    }

    #[test]
    fn finds_matching_source() {
        let (w, h) = (200u32, 100u32);
        let img = LinearImage { width: w, height: h, data: textured(w as usize, h as usize) };
        let (sx, sy) = find_source(&img, w, h, 0.5, 0.5, 0.05);
        // Gradient theo x: nguồn tốt nhất nằm cùng cột (lệch dọc), không lệch ngang nhiều.
        assert!((sx - 0.5).abs() < 0.08, "{sx} {sy}");
        assert!((sy - 0.5).abs() > 0.05);
    }
}
