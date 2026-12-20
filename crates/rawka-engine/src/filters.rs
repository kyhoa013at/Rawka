//! Bộ lọc ảnh một kênh dùng chung (độ phức tạp không phụ thuộc bán kính): lọc hộp, Gauss xấp xỉ
//! bằng ba lần lọc hộp, lọc min (van Herk / Gil-Werman), lọc dẫn hướng (guided filter, He et al.).
//!
//! Mép ảnh: lặp lại điểm biên. Khi xử lý một cửa sổ của ảnh lớn, cửa sổ cần lề bằng `support`
//! của chuỗi lọc thì kết quả bên trong mới trùng với khi xử lý cả ảnh.

use rayon::prelude::*;

/// Chuyển vị ảnh `w`×`h` (hàng trước) thành `h`×`w`.
pub fn transpose(src: &[f32], w: usize, h: usize) -> Vec<f32> {
    debug_assert_eq!(src.len(), w * h);
    let mut out = vec![0f32; w * h];
    const B: usize = 32;
    out.par_chunks_mut(h * B).enumerate().for_each(|(bx, chunk)| {
        // chunk = các hàng x của ảnh chuyển vị từ bx*B.
        let x0 = bx * B;
        let xs = chunk.len() / h;
        for y0 in (0..h).step_by(B) {
            for y in y0..(y0 + B).min(h) {
                let row = &src[y * w..];
                for dx in 0..xs {
                    chunk[dx * h + y] = row[x0 + dx];
                }
            }
        }
    });
    out
}

/// Trung bình trượt theo hàng, bán kính `r` (cửa sổ 2r+1).
fn box_rows(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    if r == 0 {
        return src.to_vec();
    }
    let mut out = vec![0f32; w * h];
    let norm = 1.0 / (2 * r + 1) as f64;
    out.par_chunks_mut(w).zip(src.par_chunks(w)).for_each(|(o, s)| {
        let at = |i: isize| s[i.clamp(0, w as isize - 1) as usize] as f64;
        let mut acc: f64 = (-(r as isize)..=r as isize).map(at).sum();
        for (x, v) in o.iter_mut().enumerate() {
            *v = (acc * norm) as f32;
            let x = x as isize;
            acc += at(x + r as isize + 1) - at(x - r as isize);
        }
    });
    out
}

/// Lọc hộp hai chiều bán kính `r`.
pub fn box_blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    if r == 0 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let a = box_rows(src, w, h, r);
    let t = transpose(&a, w, h);
    let b = box_rows(&t, h, w, r);
    transpose(&b, h, w)
}

/// Bán kính hộp sao cho ba lần lọc hộp có phương sai gần σ² (phương sai một lần = r(r+1)/3).
pub fn gauss_box_radius(sigma: f32) -> usize {
    (((1.0 + 4.0 * sigma * sigma).sqrt() - 1.0) / 2.0).round().max(0.0) as usize
}

/// Gauss xấp xỉ (ba lần lọc hộp).
pub fn gauss(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let r = gauss_box_radius(sigma);
    if r == 0 {
        return src.to_vec();
    }
    let a = box_blur(src, w, h, r);
    let b = box_blur(&a, w, h, r);
    box_blur(&b, w, h, r)
}

/// Phạm vi ảnh hưởng (số điểm ảnh) của `gauss`.
pub fn gauss_support(sigma: f32) -> usize {
    3 * gauss_box_radius(sigma)
}

/// Min trượt theo hàng (van Herk / Gil-Werman, O(1) mỗi điểm).
fn min_rows(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    if r == 0 {
        return src.to_vec();
    }
    let k = 2 * r + 1;
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).zip(src.par_chunks(w)).for_each(|(o, s)| {
        // Dãy mở rộng (lặp điểm biên) dài w + 2r, chia khối k.
        let n = w + 2 * r;
        let ext: Vec<f32> = (0..n).map(|i| s[(i as isize - r as isize).clamp(0, w as isize - 1) as usize]).collect();
        let mut g = ext.clone();
        let mut hh = ext.clone();
        for i in 1..n {
            if i % k != 0 {
                g[i] = g[i].min(g[i - 1]);
            }
        }
        for i in (0..n - 1).rev() {
            if (i + 1) % k != 0 {
                hh[i] = hh[i].min(hh[i + 1]);
            }
        }
        for (x, v) in o.iter_mut().enumerate() {
            // Cửa sổ ext[x .. x + k).
            *v = hh[x].min(g[x + k - 1]);
        }
    });
    out
}

/// Lọc min hai chiều (cửa sổ vuông 2r+1).
pub fn min_filter(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    if r == 0 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let a = min_rows(src, w, h, r);
    let t = transpose(&a, w, h);
    let b = min_rows(&t, h, w, r);
    transpose(&b, h, w)
}

/// Lọc dẫn hướng: làm mượt `p` theo cấu trúc của ảnh dẫn `guide` (giữ cạnh). `eps` cùng đơn vị
/// với bình phương giá trị của `guide`: cạnh có độ chênh lớn hơn ~sqrt(eps) được giữ.
/// Phạm vi ảnh hưởng: 2r.
pub fn guided(guide: &[f32], p: &[f32], w: usize, h: usize, r: usize, eps: f32) -> Vec<f32> {
    let mean_i = box_blur(guide, w, h, r);
    let mean_p = box_blur(p, w, h, r);
    let ip: Vec<f32> = guide.par_iter().zip(p).map(|(a, b)| a * b).collect();
    let ii: Vec<f32> = guide.par_iter().map(|a| a * a).collect();
    let mean_ip = box_blur(&ip, w, h, r);
    let mean_ii = box_blur(&ii, w, h, r);
    drop((ip, ii));
    let mut a = vec![0f32; w * h];
    let mut b = vec![0f32; w * h];
    a.par_iter_mut().zip(b.par_iter_mut()).enumerate().for_each(|(i, (av, bv))| {
        let var = (mean_ii[i] - mean_i[i] * mean_i[i]).max(0.0);
        let cov = mean_ip[i] - mean_i[i] * mean_p[i];
        *av = cov / (var + eps);
        *bv = mean_p[i] - *av * mean_i[i];
    });
    let ma = box_blur(&a, w, h, r);
    let mb = box_blur(&b, w, h, r);
    guide.par_iter().enumerate().map(|(i, g)| ma[i] * g + mb[i]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(w: usize, h: usize) -> Vec<f32> {
        (0..w * h).map(|i| ((i * 7919) % 101) as f32 / 101.0 + (i % w) as f32 * 0.01).collect()
    }

    #[test]
    fn transpose_roundtrip() {
        let (w, h) = (37, 23);
        let a = img(w, h);
        let t = transpose(&a, w, h);
        assert_eq!(t[5 * h + 3], a[3 * w + 5]);
        assert_eq!(transpose(&t, h, w), a);
    }

    #[test]
    fn box_matches_naive() {
        let (w, h, r) = (19, 11, 3);
        let a = img(w, h);
        let b = box_blur(&a, w, h, r);
        let at =
            |x: isize, y: isize| a[(y.clamp(0, h as isize - 1) as usize) * w + x.clamp(0, w as isize - 1) as usize];
        for y in 0..h as isize {
            for x in 0..w as isize {
                let mut s = 0.0;
                for dy in -3..=3 {
                    for dx in -3..=3 {
                        s += at(x + dx, y + dy);
                    }
                }
                assert!((b[y as usize * w + x as usize] - s / 49.0).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn min_matches_naive() {
        let (w, h, r) = (23, 17, 4);
        let a = img(w, h);
        let m = min_filter(&a, w, h, r);
        let at =
            |x: isize, y: isize| a[(y.clamp(0, h as isize - 1) as usize) * w + x.clamp(0, w as isize - 1) as usize];
        for y in 0..h as isize {
            for x in 0..w as isize {
                let mut v = f32::MAX;
                for dy in -4..=4 {
                    for dx in -4..=4 {
                        v = v.min(at(x + dx, y + dy));
                    }
                }
                assert_eq!(m[y as usize * w + x as usize], v, "({x},{y})");
            }
        }
    }

    #[test]
    fn guided_keeps_edges_and_smooths_flat() {
        let (w, h) = (40, 10);
        let noisy: Vec<f32> =
            (0..w * h).map(|i| if i % w < w / 2 { 0.0 } else { 1.0 } + ((i * 31) % 7) as f32 * 0.002).collect();
        let g = guided(&noisy, &noisy, w, h, 4, 0.01);
        // Hai bên cạnh vẫn cách xa nhau; vùng phẳng mượt hơn.
        assert!(g[5 * w + w / 2] - g[5 * w + w / 2 - 1] > 0.8);
        let spread = |v: &[f32]| {
            let r = &v[5 * w + 2..5 * w + 12];
            r.iter().cloned().fold(f32::MIN, f32::max) - r.iter().cloned().fold(f32::MAX, f32::min)
        };
        assert!(spread(&g) < spread(&noisy));
    }
}
