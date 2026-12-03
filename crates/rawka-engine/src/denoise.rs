//! Giảm nhiễu trên dữ liệu tuyến tính (trước sửa ống kính và hình học).
//!
//! 1. Ổn định phương sai: nhiễu photon tỉ lệ với căn bậc hai tín hiệu, nên chuyển từng kênh
//!    qua `f(x) = sign(x)·(√(|x|+k) − √k)` để nhiễu gần như đồng đều ở mọi độ sáng.
//! 2. Tách độ sáng/màu: Y = (R+G+B)/3, C1 = (R−B)/2, C2 = (R+B)/2 − G.
//! 3. Biến đổi wavelet "à trous" B3-spline 5 mức; co mềm (soft threshold) hệ số chi tiết
//!    với ngưỡng tỉ lệ với độ lệch chuẩn nhiễu ước lượng (MAD) của từng mặt phẳng.
//!    Độ sáng và màu có cường độ riêng; nhiễu màu thường loang lổ ở tần số thấp nên được xử lý
//!    mạnh hơn ở các mức thô.
//!
//! Vùng phụ thuộc của 5 mức là ±62 điểm ảnh, nên khi xử lý theo vùng cần lấy thêm `MARGIN`.

use rayon::prelude::*;

/// Viền cần thêm quanh vùng xử lý để kết quả không phụ thuộc vào cách chia vùng.
pub const MARGIN: i32 = 64;
const LEVELS: usize = 5;
const K0: f32 = 1e-3;
/// Độ lệch chuẩn của hệ số chi tiết từng mức với nhiễu trắng đơn vị (B3-spline 2D).
const LEVEL_NOISE: [f32; LEVELS] = [0.889, 0.200, 0.086, 0.041, 0.020];

/// Độ lệch chuẩn nhiễu (trong miền đã ổn định) cho Y, C1, C2.
pub type NoiseSigma = [f32; 3];

#[inline]
fn vst(x: f32) -> f32 {
    let s = K0.sqrt();
    x.signum() * ((x.abs() + K0).sqrt() - s)
}

#[inline]
fn inv_vst(v: f32) -> f32 {
    let s = K0.sqrt();
    let a = v.abs() + s;
    v.signum() * (a * a - K0)
}

fn to_planes(rgb: &[f32]) -> [Vec<f32>; 3] {
    let n = rgb.len() / 3;
    let mut y = vec![0f32; n];
    let mut c1 = vec![0f32; n];
    let mut c2 = vec![0f32; n];
    y.par_iter_mut().zip(c1.par_iter_mut()).zip(c2.par_iter_mut()).enumerate().for_each(|(i, ((y, c1), c2))| {
        let (r, g, b) = (vst(rgb[i * 3]), vst(rgb[i * 3 + 1]), vst(rgb[i * 3 + 2]));
        *y = (r + g + b) / 3.0;
        *c1 = (r - b) / 2.0;
        *c2 = (r + b) / 2.0 - g;
    });
    [y, c1, c2]
}

fn from_planes(p: &[Vec<f32>; 3], rgb: &mut [f32]) {
    rgb.par_chunks_mut(3).enumerate().for_each(|(i, px)| {
        let (y, c1, c2) = (p[0][i], p[1][i], p[2][i]);
        let m = y + c2 / 3.0;
        let g = y - 2.0 * c2 / 3.0;
        px[0] = inv_vst(m + c1);
        px[1] = inv_vst(g);
        px[2] = inv_vst(m - c1);
    });
}

#[inline]
fn mirror(i: isize, n: isize) -> usize {
    let mut i = i;
    if n == 1 {
        return 0;
    }
    loop {
        if i < 0 {
            i = -i;
        } else if i >= n {
            i = 2 * (n - 1) - i;
        } else {
            return i as usize;
        }
    }
}

/// Làm mờ B3-spline [1 4 6 4 1]/16 có lỗ (bước `step`), tách hai chiều, biên phản chiếu.
fn blur(src: &[f32], w: usize, h: usize, step: usize, tmp: &mut [f32], dst: &mut [f32]) {
    const K: [f32; 5] = [1.0 / 16.0, 4.0 / 16.0, 6.0 / 16.0, 4.0 / 16.0, 1.0 / 16.0];
    let s = step as isize;
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let line = &src[y * w..(y + 1) * w];
        for x in 0..w {
            let mut acc = 0.0;
            for (k, kv) in K.iter().enumerate() {
                acc += kv * line[mirror(x as isize + (k as isize - 2) * s, w as isize)];
            }
            row[x] = acc;
        }
    });
    dst.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let rows: [usize; 5] = std::array::from_fn(|k| mirror(y as isize + (k as isize - 2) * s, h as isize) * w);
        for x in 0..w {
            let mut acc = 0.0;
            for k in 0..5 {
                acc += K[k] * tmp[rows[k] + x];
            }
            row[x] = acc;
        }
    });
}

#[inline]
fn shrink(d: f32, t: f32) -> f32 {
    if d > t {
        d - t
    } else if d < -t {
        d + t
    } else {
        0.0
    }
}

/// Khử nhiễu một mặt phẳng tại chỗ. `thresholds[j]` là ngưỡng tuyệt đối của mức j.
fn denoise_plane(plane: &mut [f32], w: usize, h: usize, thresholds: &[f32; LEVELS]) {
    let n = w * h;
    let mut cur = plane.to_vec();
    let mut next = vec![0f32; n];
    let mut tmp = vec![0f32; n];
    let mut out = vec![0f32; n];
    for (j, &t) in thresholds.iter().enumerate() {
        blur(&cur, w, h, 1 << j, &mut tmp, &mut next);
        out.par_iter_mut().zip(cur.par_iter().zip(next.par_iter())).for_each(|(o, (c, nx))| {
            *o += shrink(c - nx, t);
        });
        std::mem::swap(&mut cur, &mut next);
    }
    plane.par_iter_mut().zip(out.par_iter().zip(cur.par_iter())).for_each(|(p, (o, c))| *p = o + c);
}

fn mad_sigma(plane: &[f32], w: usize, h: usize) -> f32 {
    let n = w * h;
    let mut tmp = vec![0f32; n];
    let mut next = vec![0f32; n];
    blur(plane, w, h, 1, &mut tmp, &mut next);
    let mut d: Vec<f32> = plane.iter().zip(&next).map(|(a, b)| (a - b).abs()).collect();
    if d.is_empty() {
        return 0.0;
    }
    let mid = d.len() / 2;
    let (_, m, _) = d.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    *m / 0.6745 / LEVEL_NOISE[0]
}

/// Ước lượng nhiễu trên một vùng giữa ảnh (tối đa 1024×1024). Gọi một lần cho mỗi mức
/// phân giải rồi dùng lại, để mọi vùng/dải của cùng một ảnh dùng chung ngưỡng.
pub fn estimate_noise(rgb: &[f32], w: usize, h: usize) -> NoiseSigma {
    let cw = w.min(1024);
    let ch = h.min(1024);
    if cw < 8 || ch < 8 {
        return [0.0; 3];
    }
    let (x0, y0) = ((w - cw) / 2, (h - ch) / 2);
    let mut crop = Vec::with_capacity(cw * ch * 3);
    for y in y0..y0 + ch {
        crop.extend_from_slice(&rgb[(y * w + x0) * 3..(y * w + x0 + cw) * 3]);
    }
    let planes = to_planes(&crop);
    [mad_sigma(&planes[0], cw, ch), mad_sigma(&planes[1], cw, ch), mad_sigma(&planes[2], cw, ch)]
}

/// Khử nhiễu ảnh RGB tuyến tính (w×h) tại chỗ. `luma`, `chroma` trong 0..100.
pub fn denoise(rgb: &mut [f32], w: usize, h: usize, sigma: NoiseSigma, luma: f32, chroma: f32) {
    if (luma <= 0.0 && chroma <= 0.0) || w < 2 || h < 2 {
        return;
    }
    let mut planes = to_planes(rgb);
    // Độ sáng: tới 3σ ở 100, giảm dần ở mức thô để giữ chi tiết lớn.
    const LUMA_W: [f32; LEVELS] = [1.0, 0.9, 0.7, 0.5, 0.3];
    // Màu: tới 4σ ở 100, mạnh hơn ở mức thô (nhiễu màu loang lổ).
    const CHROMA_W: [f32; LEVELS] = [1.0, 1.2, 1.5, 1.8, 2.0];
    let thresholds = |sigma: f32, k: f32, weights: &[f32; LEVELS]| -> [f32; LEVELS] {
        std::array::from_fn(|j| k * sigma * LEVEL_NOISE[j] * weights[j])
    };
    if luma > 0.0 {
        let t = thresholds(sigma[0], 3.0 * luma / 100.0, &LUMA_W);
        denoise_plane(&mut planes[0], w, h, &t);
    }
    if chroma > 0.0 {
        for c in 1..3 {
            let t = thresholds(sigma[c], 4.0 * chroma / 100.0, &CHROMA_W);
            denoise_plane(&mut planes[c], w, h, &t);
        }
    }
    from_planes(&planes, rgb);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: &mut u64) -> f32 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*seed >> 33) as f32 / (1u64 << 31) as f32) - 0.5
    }

    #[test]
    fn vst_roundtrip() {
        for x in [-0.3f32, -1e-4, 0.0, 1e-4, 0.01, 0.5, 1.0, 3.0] {
            assert!((inv_vst(vst(x)) - x).abs() < 1e-5, "{x}");
        }
    }

    #[test]
    fn zero_strength_is_noop() {
        let mut a: Vec<f32> = (0..300).map(|i| i as f32 / 300.0).collect();
        let b = a.clone();
        denoise(&mut a, 10, 10, [0.01; 3], 0.0, 0.0);
        assert_eq!(a, b);
    }

    #[test]
    fn reduces_noise_on_flat_patch() {
        let (w, h) = (128, 128);
        let mut seed = 7;
        let mut img: Vec<f32> = (0..w * h * 3).map(|_| 0.2 + 0.02 * lcg(&mut seed)).collect();
        let var = |v: &[f32]| {
            let m = v.iter().sum::<f32>() / v.len() as f32;
            v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / v.len() as f32
        };
        let before = var(&img);
        let sigma = estimate_noise(&img, w, h);
        assert!(sigma.iter().all(|s| *s > 0.0));
        denoise(&mut img, w, h, sigma, 100.0, 100.0);
        let after = var(&img);
        assert!(after < before * 0.2, "trước {before}, sau {after}");
        // Giữ nguyên độ sáng trung bình.
        let mean = img.iter().sum::<f32>() / img.len() as f32;
        assert!((mean - 0.2).abs() < 0.005, "{mean}");
    }
}
