//! Upright tự động: tìm đoạn thẳng trong ảnh rồi chọn góc xoay và độ nghiêng phối cảnh sao cho
//! các đường gần dọc thành dọc, gần ngang thành ngang.
//!
//! 1. Tìm cạnh (Sobel + loại điểm không cực đại theo hướng dốc) trên ảnh thu nhỏ ≤ 1024 px.
//! 2. Biến đổi Hough (θ bước 0,5°, chỉ bỏ phiếu quanh hướng pháp tuyến của từng điểm cạnh), lấy
//!    các đỉnh, gom điểm cạnh dọc theo mỗi đường thành đoạn liền dài nhất.
//! 3. Tìm lưới thô rồi tinh (góc, Dọc, Ngang) cực tiểu tổng độ lệch góc (bình phương, cắt ngọn để
//!    bỏ qua đường xiên thật) có trọng số độ dài, cộng một phạt nhỏ cho độ nghiêng lớn.
//!
//! Đánh giá qua `GeomMap` thật nên kết quả khớp đúng với cách ảnh được kết xuất.

use crate::geometry::GeomMap;
use crate::params::{EditParams, Geometry, Perspective};
use rawka_sys::LinearImage;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UprightMode {
    /// Chỉ xoay cho thẳng (đường chân trời).
    Level,
    /// Xoay + sửa nghiêng dọc (nhà cao tầng).
    Vertical,
    /// Xoay + dọc + ngang.
    Full,
    /// Như Full nhưng thận trọng hơn (phạt nghiêng mạnh hơn).
    Auto,
}

/// Đoạn thẳng theo toạ độ ảnh nguồn gốc (điểm ảnh độ phân giải gốc).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub a: (f64, f64),
    pub b: (f64, f64),
}

impl Segment {
    fn len(&self) -> f64 {
        ((self.b.0 - self.a.0).powi(2) + (self.b.1 - self.a.1).powi(2)).sqrt()
    }
}

/// Tìm đoạn thẳng trên ảnh `img` (mức thu nhỏ `factor` lần so với ảnh gốc).
pub fn detect_segments(img: &LinearImage, factor: f64) -> Vec<Segment> {
    let small = crate::downscale(img, 1024);
    let f = factor * img.width as f64 / small.width.max(1) as f64;
    let (w, h) = (small.width as usize, small.height as usize);
    if w < 16 || h < 16 {
        return Vec::new();
    }
    let l: Vec<f32> = small
        .data
        .chunks(3)
        .map(|p| (0.2627 * p[0] + 0.6780 * p[1] + 0.0593 * p[2]).max(0.0).powf(1.0 / 2.2))
        .collect();
    let l = crate::filters::gauss(&l, w, h, 1.0);
    let at = |x: usize, y: usize| l[y * w + x];
    let mut gx = vec![0f32; w * h];
    let mut gy = vec![0f32; w * h];
    let mut mag = vec![0f32; w * h];
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let dx = at(x + 1, y - 1) + 2.0 * at(x + 1, y) + at(x + 1, y + 1)
                - at(x - 1, y - 1)
                - 2.0 * at(x - 1, y)
                - at(x - 1, y + 1);
            let dy = at(x - 1, y + 1) + 2.0 * at(x, y + 1) + at(x + 1, y + 1)
                - at(x - 1, y - 1)
                - 2.0 * at(x, y - 1)
                - at(x + 1, y - 1);
            let i = y * w + x;
            gx[i] = dx / 8.0;
            gy[i] = dy / 8.0;
            mag[i] = (gx[i] * gx[i] + gy[i] * gy[i]).sqrt();
        }
    }
    // Ngưỡng thích nghi: ít nhất 0,02, hoặc nửa mức phân vị 90%.
    let mut sorted: Vec<f32> = mag.iter().copied().filter(|v| *v > 0.0).collect();
    let thr = if sorted.is_empty() {
        return Vec::new();
    } else {
        let k = (sorted.len() * 9 / 10).min(sorted.len() - 1);
        let (_, v, _) = sorted.select_nth_unstable_by(k, f32::total_cmp);
        (*v * 0.5).max(0.02)
    };
    // Điểm cạnh: cực đại theo hướng dốc.
    let mut edges: Vec<(f32, f32, f32)> = Vec::new(); // (x, y, góc pháp tuyến rad 0..π)
    for y in 2..h - 2 {
        for x in 2..w - 2 {
            let i = y * w + x;
            let m = mag[i];
            if m < thr {
                continue;
            }
            let (ux, uy) = (gx[i] / m, gy[i] / m);
            let (sx, sy) = (ux.round() as isize, uy.round() as isize);
            let n1 = mag[((y as isize + sy) as usize) * w + (x as isize + sx) as usize];
            let n2 = mag[((y as isize - sy) as usize) * w + (x as isize - sx) as usize];
            if m < n1 || m < n2 {
                continue;
            }
            let mut th = uy.atan2(ux);
            if th < 0.0 {
                th += std::f32::consts::PI;
            }
            if th >= std::f32::consts::PI {
                th -= std::f32::consts::PI;
            }
            edges.push((x as f32 + 0.5, y as f32 + 0.5, th));
        }
    }
    // Hough: ρ = x cosθ + y sinθ, θ ∈ [0, π).
    const NT: usize = 360;
    let diag = ((w * w + h * h) as f32).sqrt().ceil() as i32;
    let nr = (2 * diag + 1) as usize;
    let mut acc = vec![0u32; NT * nr];
    let (cos_t, sin_t): (Vec<f32>, Vec<f32>) =
        (0..NT).map(|t| (t as f32 * std::f32::consts::PI / NT as f32).sin_cos()).map(|(s, c)| (c, s)).unzip();
    for &(x, y, th) in &edges {
        let tc = (th / std::f32::consts::PI * NT as f32).round() as i32;
        for dt in -4..=4 {
            let t = (tc + dt).rem_euclid(NT as i32) as usize;
            let rho = (x * cos_t[t] + y * sin_t[t]).round() as i32 + diag;
            if (0..nr as i32).contains(&rho) {
                acc[t * nr + rho as usize] += 1;
            }
        }
    }
    let min_votes = (0.05 * w.min(h) as f32) as u32;
    let mut cells: Vec<(u32, usize)> =
        acc.iter().enumerate().filter(|(_, v)| **v >= min_votes).map(|(i, v)| (*v, i)).collect();
    cells.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let mut peaks: Vec<(usize, i32)> = Vec::new();
    for &(_, i) in &cells {
        if peaks.len() >= 80 {
            break;
        }
        let (t, r) = (i / nr, i as i32 % nr as i32 - diag);
        let near = peaks.iter().any(|&(pt, pr)| {
            let dt = (t as i32 - pt as i32).rem_euclid(NT as i32);
            let dt = dt.min(NT as i32 - dt);
            dt <= 4 && (r - pr).abs() <= 8
        });
        if !near {
            peaks.push((t, r));
        }
    }
    // Gom điểm cạnh thành đoạn.
    let min_len = 0.06 * w.max(h) as f32;
    let mut segs = Vec::new();
    for (t, r) in peaks {
        let (c, s) = (cos_t[t], sin_t[t]);
        let th = t as f32 * std::f32::consts::PI / NT as f32;
        let mut ts: Vec<f32> = edges
            .iter()
            .filter(|&&(x, y, e)| {
                let d = (e - th).abs();
                let d = d.min(std::f32::consts::PI - d);
                d < 0.09 && (x * c + y * s - r as f32).abs() < 1.5
            })
            .map(|&(x, y, _)| -x * s + y * c)
            .collect();
        if ts.len() < 2 {
            continue;
        }
        ts.sort_unstable_by(f32::total_cmp);
        let (mut best, mut start) = ((0.0f32, 0.0f32), ts[0]);
        for k in 1..=ts.len() {
            if k == ts.len() || ts[k] - ts[k - 1] > 5.0 {
                if ts[k - 1] - start > best.1 - best.0 {
                    best = (start, ts[k - 1]);
                }
                if k < ts.len() {
                    start = ts[k];
                }
            }
        }
        if best.1 - best.0 < min_len {
            continue;
        }
        // Điểm trên đường: chân pháp tuyến (r·c, r·s) + t·(−s, c).
        let p = |t: f32| (((r as f32) * c - t * s) as f64 * f, ((r as f32) * s + t * c) as f64 * f);
        segs.push(Segment { a: p(best.0), b: p(best.1) });
    }
    segs
}

/// Góc (rad) của đoạn sau hình học `gm`, chuẩn hoá về (−π/2, π/2].
fn seg_angle(gm: &GeomMap, s: &Segment) -> f64 {
    let a = gm.from_source(s.a.0, s.a.1);
    let b = gm.from_source(s.b.0, s.b.1);
    let mut t = (b.1 - a.1).atan2(b.0 - a.0);
    if t <= -std::f64::consts::FRAC_PI_2 {
        t += std::f64::consts::PI;
    }
    if t > std::f64::consts::FRAC_PI_2 {
        t -= std::f64::consts::PI;
    }
    t
}

/// Ước lượng góc xoay và phối cảnh. `None` nếu không đủ đường thẳng để quyết định.
pub fn solve(segs: &[Segment], full_w: u32, full_h: u32, p: &EditParams, mode: UprightMode) -> Option<EditParams> {
    let base = Geometry { rotate90: p.geometry.rotate90, flip_h: p.geometry.flip_h, ..Default::default() };
    // Phân loại theo hướng trong khung đã định hướng (chưa xoay, chưa nghiêng).
    let gm0 = GeomMap::new(full_w, full_h, &base);
    let tol = 20f64.to_radians();
    let mut verts = Vec::new();
    let mut horiz = Vec::new();
    for s in segs {
        let a = seg_angle(&gm0, s);
        if a.abs() < tol {
            horiz.push((*s, s.len()));
        } else if std::f64::consts::FRAC_PI_2 - a.abs() < tol {
            verts.push((*s, s.len()));
        }
    }
    let total: f64 = verts.iter().chain(&horiz).map(|v| v.1).sum();
    let need_vert = matches!(mode, UprightMode::Vertical | UprightMode::Full | UprightMode::Auto);
    if total <= 0.0 || (need_vert && verts.len() < 2 && mode != UprightMode::Auto) {
        return None;
    }
    let cap = 3f64.to_radians().powi(2);
    let reg = match mode {
        UprightMode::Auto => 0.35,
        _ => 0.08,
    } * cap;
    let cost = |angle: f64, v: f64, hz: f64| -> f64 {
        let g = Geometry {
            angle: angle as f32,
            perspective: Perspective {
                vertical: v as f32,
                horizontal: hz as f32,
                constrain: false,
                ..Default::default()
            },
            ..base
        };
        let gm = GeomMap::new(full_w, full_h, &g);
        let mut c = 0.0;
        for (s, l) in &verts {
            let a = seg_angle(&gm, s);
            let d = std::f64::consts::FRAC_PI_2 - a.abs();
            c += l * (d * d).min(cap);
        }
        for (s, l) in &horiz {
            let a = seg_angle(&gm, s);
            // Nghiêng ngang chỉ làm đường ngang song song khi được chỉnh; còn lại chỉ góc xoay.
            c += l * (a * a).min(cap);
        }
        c / total + reg * ((v / 100.0).powi(2) + (hz / 100.0).powi(2))
    };
    // Đường dọc quá ít / quá ngắn thì không đủ tin để nghiêng phối cảnh.
    let vert_len: f64 = verts.iter().map(|v| v.1).sum();
    let horiz_len: f64 = horiz.iter().map(|v| v.1).sum();
    let short = full_w.min(full_h) as f64;
    let use_v = need_vert && verts.len() >= 2 && vert_len >= 0.6 * short;
    let use_h = matches!(mode, UprightMode::Full | UprightMode::Auto) && horiz.len() >= 2 && horiz_len >= 0.6 * short;
    let mut best = (f64::MAX, 0.0, 0.0, 0.0);
    let steps = |lo: f64, hi: f64, st: f64| {
        let n = ((hi - lo) / st).round() as i32;
        (0..=n).map(move |k| lo + k as f64 * st)
    };
    let vr: Vec<f64> = if use_v { steps(-60.0, 60.0, 5.0).collect() } else { vec![0.0] };
    let hr: Vec<f64> = if use_h { steps(-40.0, 40.0, 5.0).collect() } else { vec![0.0] };
    for &v in &vr {
        for &hz in &hr {
            for a in steps(-10.0, 10.0, 0.5) {
                let c = cost(a, v, hz);
                if c < best.0 {
                    best = (c, a, v, hz);
                }
            }
        }
    }
    // Tinh chỉnh quanh điểm tốt nhất.
    let (mut sa, mut sv, mut sh) = (0.25, if use_v { 2.5 } else { 0.0 }, if use_h { 2.5 } else { 0.0 });
    for _ in 0..4 {
        let (_, a0, v0, h0) = best;
        for da in [-1.0, 0.0, 1.0] {
            for dv in [-1.0, 0.0, 1.0] {
                for dh in [-1.0, 0.0, 1.0] {
                    let (a, v, hz) = (
                        (a0 + da * sa).clamp(-10.0, 10.0),
                        (v0 + dv * sv).clamp(-60.0, 60.0),
                        (h0 + dh * sh).clamp(-40.0, 40.0),
                    );
                    let c = cost(a, v, hz);
                    if c < best.0 {
                        best = (c, a, v, hz);
                    }
                }
            }
        }
        sa *= 0.5;
        sv *= 0.5;
        sh *= 0.5;
    }
    // Độ tin cậy: phần độ dài đường được làm thẳng (lệch < 1,5°) phải đủ lớn, và kết quả không
    // nằm ở biên khoảng tìm (dấu hiệu khớp nhầm vào đường xiên).
    let g = Geometry {
        angle: best.1 as f32,
        perspective: Perspective {
            vertical: best.2 as f32,
            horizontal: best.3 as f32,
            constrain: false,
            ..Default::default()
        },
        ..base
    };
    let gm = GeomMap::new(full_w, full_h, &g);
    let explained: Vec<f64> = verts
        .iter()
        .filter(|(s, _)| std::f64::consts::FRAC_PI_2 - seg_angle(&gm, s).abs() < 1.5f64.to_radians())
        .chain(horiz.iter().filter(|(s, _)| seg_angle(&gm, s).abs() < 1.5f64.to_radians()))
        .map(|v| v.1)
        .collect();
    let ok_len: f64 = explained.iter().sum();
    if explained.len() < 3 || ok_len < 0.4 * total || best.1.abs() >= 9.9 {
        return None;
    }
    let mut out = p.clone();
    let round1 = |x: f64| ((x * 10.0).round() / 10.0) as f32;
    out.geometry.angle = round1(best.1);
    out.geometry.perspective.vertical = round1(best.2);
    out.geometry.perspective.horizontal = round1(best.3);
    out.geometry.perspective.constrain = true;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ảnh thử: các sọc dọc trên nền, rồi biến dạng bằng chính phép phối cảnh (+ xoay) cần sửa.
    fn synthetic(w: u32, h: u32, g: &Geometry) -> LinearImage {
        let gm = GeomMap::new(w, h, g);
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                // Ảnh "méo" tại (x, y) = cảnh thẳng tại from_source(x, y)... nghĩa là cảnh thẳng
                // được nhìn qua phép biến đổi ngược: lấy toạ độ đầu ra của điểm nguồn này.
                let (u, v) = gm.from_source(x as f64 + 0.5, y as f64 + 0.5);
                let stripe = ((u / 40.0).floor() as i64).rem_euclid(2) == 0;
                let band = ((v / 90.0).floor() as i64).rem_euclid(3) == 0;
                let l = if stripe { 0.6 } else { 0.08 } * if band { 0.7 } else { 1.0 };
                data.extend_from_slice(&[l, l, l]);
            }
        }
        LinearImage { width: w, height: h, data }
    }

    #[test]
    fn recovers_rotation_and_vertical_tilt() {
        let truth = Geometry {
            angle: 3.0,
            perspective: Perspective { vertical: -25.0, constrain: false, ..Default::default() },
            ..Default::default()
        };
        let img = synthetic(600, 400, &truth);
        let segs = detect_segments(&img, 1.0);
        assert!(segs.len() >= 4, "{}", segs.len());
        let p = solve(&segs, 600, 400, &EditParams::default(), UprightMode::Vertical).unwrap();
        let g = p.geometry;
        assert!((g.angle - 3.0).abs() < 0.6, "{g:?}");
        assert!((g.perspective.vertical + 25.0).abs() < 6.0, "{g:?}");
        let lvl = solve(&segs, 600, 400, &EditParams::default(), UprightMode::Level).unwrap();
        assert_eq!(lvl.geometry.perspective.vertical, 0.0);
        assert!(solve(&[], 600, 400, &EditParams::default(), UprightMode::Full).is_none());
    }
}
