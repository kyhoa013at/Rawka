//! Tự động: ước lượng cân trắng và các thanh tông (phơi sáng, tương phản, vùng sáng/tối,
//! trắng/đen) cho ảnh đang mở, như nút "Auto" của Lightroom.
//!
//! Không có công thức riêng cho từng thanh: mỗi thanh được giải bằng cách develop thử ảnh thu
//! nhỏ (cùng đường develop toàn cục với xem trước, xem `colormatch::develop`) rồi đo thống kê độ
//! sáng hiển thị, nên kết quả luôn khớp với cách thanh trượt thực sự tác động lên ảnh.

use crate::colormatch::{develop, Oklab, Px};
use crate::params::EditParams;
use crate::pipeline;
use rawka_sys::LinearImage;

/// Cạnh dài của ảnh dùng để ước lượng.
pub const AUTO_EDGE: u32 = 256;

/// Độ sáng cảm nhận (Y^(1/2.2)) mục tiêu của tông giữa, hơi dưới xám hiển thị 18% (0.46) để ảnh
/// tông tối không bị kéo sáng bằng ảnh thường.
const MID_TARGET: f32 = 0.42;
/// Giới hạn phơi sáng tự động.
const EXPOSURE_RANGE: (f32, f32) = (-2.5, 2.5);
/// Khoảng tứ phân vị (p75 − p25) chấp nhận được; ngoài khoảng thì chỉnh tương phản.
const IQR_RANGE: (f32, f32) = (0.24, 0.50);
/// Vùng sáng: p97 không vượt mức này (còn chi tiết trên mây, da sáng).
const HIGHLIGHT_P97: f32 = 0.90;
/// Vùng tối: p5 không thấp hơn mức này.
const SHADOW_P05: f32 = 0.10;
/// Trắng: p99 chạm gần trắng (chấp nhận ~1% cháy: đèn, mặt trời phản chiếu); đen: p0.5 gần đen.
const WHITE_Q: f32 = 0.99;
const WHITE_TARGET: f32 = 0.96;
const BLACK_Q: f32 = 0.005;
const BLACK_TARGET: f32 = 0.03;

/// Cân trắng: phần độ lệch được sửa, và độ lệch tối đa so với lúc chụp (nhiệt độ theo mired).
const WB_STRENGTH: f32 = 0.75;
const WB_MAX_TEMP: f32 = 70.0;
const WB_MAX_TINT: f32 = 30.0;

/// Thanh nào cần tự động.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoWhat {
    pub tone: bool,
    pub white_balance: bool,
}

/// Độ sáng đã sắp xếp của ảnh develop, để lấy phân vị.
struct Lums(Vec<f32>);

impl Lums {
    fn of(px: &[Px]) -> Self {
        let mut v: Vec<f32> = px.iter().map(|x| x.lum).filter(|v| v.is_finite()).collect();
        v.sort_unstable_by(f32::total_cmp);
        Lums(v)
    }
    fn q(&self, f: f32) -> f32 {
        if self.0.is_empty() {
            return 0.0;
        }
        let i = (f * (self.0.len() - 1) as f32).round() as usize;
        self.0[i.min(self.0.len() - 1)]
    }
    /// Thước đo tông giữa: trung bình của trung vị và trung bình cộng (trung vị một mình nhảy
    /// mạnh khi ảnh có hai mảng lớn sáng/tối).
    fn mid(&self) -> f32 {
        if self.0.is_empty() {
            return 0.0;
        }
        let mean = self.0.iter().sum::<f32>() / self.0.len() as f32;
        0.5 * (self.q(0.5) + mean)
    }
}

/// Tìm x trong [lo, hi] để f(x) = target, với f đơn điệu (tăng hay giảm đều được). Mục tiêu
/// nằm ngoài khoảng thì trả đầu mút gần nhất.
fn solve(f: impl Fn(f32) -> f32, lo: f32, hi: f32, target: f32) -> f32 {
    let (flo, fhi) = (f(lo), f(hi));
    let rising = fhi >= flo;
    let (min, max) = if rising { (flo, fhi) } else { (fhi, flo) };
    if target <= min {
        return if rising { lo } else { hi };
    }
    if target >= max {
        return if rising { hi } else { lo };
    }
    let (mut a, mut b) = (lo, hi);
    for _ in 0..14 {
        let m = 0.5 * (a + b);
        if (f(m) < target) == rising {
            a = m;
        } else {
            b = m;
        }
    }
    0.5 * (a + b)
}

/// Tự động các thanh tông của `p` (giữ cân trắng, đường cong, HSL…).
fn fit_tone(o: &Oklab, src: &[f32], p: &mut EditParams) {
    p.exposure = 0.0;
    p.contrast = 0.0;
    p.highlights = 0.0;
    p.shadows = 0.0;
    p.whites = 0.0;
    p.blacks = 0.0;
    let stats = |q: &EditParams| Lums::of(&develop(o, src, q));

    // 1. Phơi sáng: tông giữa về xám 18%. Ảnh tối hẳn (đêm) không đẩy quá +3 EV.
    p.exposure = round_to(
        solve(
            |e| stats(&EditParams { exposure: e, ..p.clone() }).mid(),
            EXPOSURE_RANGE.0,
            EXPOSURE_RANGE.1,
            MID_TARGET,
        ),
        0.05,
    );

    // 2. Tương phản: ảnh bẹt (sương, ngược sáng) thêm tương phản, ảnh gắt bớt đi.
    let iqr = |q: &EditParams| {
        let l = stats(q);
        l.q(0.75) - l.q(0.25)
    };
    let cur = iqr(p);
    if cur < IQR_RANGE.0 {
        p.contrast = solve(|c| iqr(&EditParams { contrast: c, ..p.clone() }), 0.0, 30.0, IQR_RANGE.0).round();
    } else if cur > IQR_RANGE.1 {
        p.contrast = solve(|c| iqr(&EditParams { contrast: c, ..p.clone() }), -15.0, 0.0, IQR_RANGE.1).round();
    }

    // 3. Vùng sáng: kéo xuống khi phần sáng nhất sát trắng.
    if stats(p).q(0.97) > HIGHLIGHT_P97 {
        p.highlights =
            solve(|h| stats(&EditParams { highlights: h, ..p.clone() }).q(0.97), -70.0, 0.0, HIGHLIGHT_P97).round();
    }
    // 4. Vùng tối: nâng khi phần tối chìm hẳn.
    if stats(p).q(0.05) < SHADOW_P05 {
        p.shadows = solve(|s| stats(&EditParams { shadows: s, ..p.clone() }).q(0.05), 0.0, 60.0, SHADOW_P05).round();
    }
    // 5. Trắng, đen: dùng hết dải hiển thị, cắt rất ít.
    fit_ends(&stats, p);

    // 6. Các thanh sau làm lệch tông giữa (nhiều khi ảnh có dải tương phản rất rộng): chỉnh lại
    //    phơi sáng, rồi đen/trắng theo phơi sáng mới.
    let e = p.exposure;
    p.exposure = round_to(
        solve(
            |e| stats(&EditParams { exposure: e, ..p.clone() }).mid(),
            (e - 1.0).max(EXPOSURE_RANGE.0),
            (e + 1.0).min(EXPOSURE_RANGE.1),
            MID_TARGET,
        ),
        0.05,
    );
    fit_ends(&stats, p);
}

/// Trắng và đen: dùng hết dải hiển thị, trong biên vừa phải (cháy thật thì để Vùng sáng lo).
fn fit_ends(stats: &impl Fn(&EditParams) -> Lums, p: &mut EditParams) {
    p.whites = solve(|w| stats(&EditParams { whites: w, ..p.clone() }).q(WHITE_Q), -40.0, 40.0, WHITE_TARGET).round();
    p.blacks = solve(|b| stats(&EditParams { blacks: b, ..p.clone() }).q(BLACK_Q), -40.0, 30.0, BLACK_TARGET).round();
}

fn round_to(v: f32, step: f32) -> f32 {
    ((v / step).round() * step * 100.0).round() / 100.0
}

/// Trọng số "gần xám": chỉ màu rất nhạt mới tính (Gauss theo sắc độ Oklab), nghiêng về vùng
/// sáng (giấy, tường, mây thường là trắng thật; vùng tối dễ ám màu phản xạ và nhiễu), bỏ điểm
/// cháy và vùng quá tối.
fn grey_weight(x: &Px, sigma: f32) -> f32 {
    if x.clipped || x.lum < 0.15 || x.lum > 0.97 {
        0.0
    } else {
        (-(x.chroma / sigma).powi(2)).exp() * x.lum * x.lum
    }
}

/// Ánh màu (a, b) trung bình của vùng gần xám và tỉ lệ trọng số trên số điểm ảnh.
fn grey_cast(px: &[Px], sigma: f32) -> Option<[f32; 2]> {
    let (mut w, mut a, mut b) = (0f64, 0f64, 0f64);
    for x in px {
        let k = grey_weight(x, sigma) as f64;
        w += k;
        a += k * x.lab[1] as f64;
        b += k * x.lab[2] as f64;
    }
    // Ít hơn ~1% ảnh là vùng gần xám: không đủ căn cứ.
    (w > 0.01 * px.len() as f64).then(|| [(a / w) as f32, (b / w) as f32])
}

/// Cân trắng tự động: Gauss-Newton trên (nhiệt độ, tint) để vùng gần xám thành xám. Hai lượt:
/// ngưỡng sắc độ rộng (ám màu mạnh, vd. đèn sợi đốt với cân trắng ánh ngày, làm xám thật cũng
/// có sắc độ cao) rồi ngưỡng hẹp. Không tìm được vùng xám thì giữ cân trắng lúc chụp.
fn fit_white_balance(o: &Oklab, src: &[f32], p: &mut EditParams) {
    const H: f32 = 8.0;
    let (mut temp, mut tint) = (0f32, 0f32);
    let mut ok = false;
    for sigma in [0.12, 0.04] {
        let measure = |temp: f32, tint: f32| {
            grey_cast(&develop(o, src, &EditParams { temperature: temp, tint, ..p.clone() }), sigma)
        };
        for _ in 0..8 {
            let (Some(f0), Some(ft), Some(fi)) =
                (measure(temp, tint), measure(temp + H, tint), measure(temp, tint + H))
            else {
                break;
            };
            ok = true;
            let j = [[(ft[0] - f0[0]) / H, (fi[0] - f0[0]) / H], [(ft[1] - f0[1]) / H, (fi[1] - f0[1]) / H]];
            let det = j[0][0] * j[1][1] - j[0][1] * j[1][0];
            if det.abs() < 1e-12 {
                break;
            }
            let r = [-f0[0], -f0[1]];
            let dt = ((r[0] * j[1][1] - r[1] * j[0][1]) / det).clamp(-80.0, 80.0);
            let dti = ((j[0][0] * r[1] - j[1][0] * r[0]) / det).clamp(-40.0, 40.0);
            let nt = (temp + dt).clamp(pipeline::TEMPERATURE_MIN, pipeline::TEMPERATURE_MAX - H);
            let nti = (tint + dti).clamp(-100.0, 100.0 - H);
            let moved = (nt - temp).abs() + (nti - tint).abs();
            (temp, tint) = (nt, nti);
            if moved < 0.3 {
                break;
            }
        }
    }
    if ok {
        // Không trung hoà hẳn: vùng gần xám nhiều khi thật sự mang màu ánh sáng (nắng chiều, đèn
        // vàng), tẩy sạch thì mất không khí của ảnh. Giữ lại một phần và giới hạn độ lệch.
        p.temperature = (temp * WB_STRENGTH).clamp(-WB_MAX_TEMP, WB_MAX_TEMP).round();
        p.tint = (tint * WB_STRENGTH).clamp(-WB_MAX_TINT, WB_MAX_TINT).round();
    } else {
        p.temperature = 0.0;
        p.tint = 0.0;
    }
}

/// Tham số tự động cho ảnh `src` (ảnh nền tuyến tính cảnh, đã thu nhỏ còn khoảng `AUTO_EDGE`).
/// Giữ mọi thứ khác của `base`; mặt nạ không ảnh hưởng tới ước lượng.
pub fn auto_adjust(src: &LinearImage, base: &EditParams, what: AutoWhat) -> EditParams {
    let mut p = base.sanitized();
    if src.data.is_empty() {
        return p;
    }
    let masks = std::mem::take(&mut p.masks);
    let o = Oklab::new();
    // Cân trắng trước: tông đo trên ảnh đã cân trắng.
    if what.white_balance {
        fit_white_balance(&o, &src.data, &mut p);
    }
    if what.tone {
        fit_tone(&o, &src.data, &mut p);
    }
    p.masks = masks;
    p.sanitized()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cảnh tổng hợp: dải độ sáng logarit, một phần ba xám, còn lại có màu; `gain` nhân độ sáng,
    /// `cast` nhân từng kênh (ám màu).
    fn scene(gain: f32, cast: [f32; 3]) -> LinearImage {
        let (w, h) = (96u32, 64u32);
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                // 7 stop, cắt ở 1.0 như cảm biến.
                let l = (0.008 * 2f32.powf(7.0 * x as f32 / (w - 1) as f32) * gain).min(1.0);
                let rgb = match y % 3 {
                    0 => [l, l, l],
                    1 => [l * 1.3, l * 0.9, l * 0.6],
                    _ => [l * 0.6, l * 0.95, l * 1.2],
                };
                data.extend((0..3).map(|c| (rgb[c] * cast[c]).min(1.0)));
            }
        }
        LinearImage { width: w, height: h, data }
    }

    fn mid(img: &LinearImage, p: &EditParams) -> f32 {
        Lums::of(&develop(&Oklab::new(), &img.data, p)).mid()
    }

    #[test]
    fn solve_both_directions_and_clamps() {
        assert!((solve(|x| 2.0 * x, -1.0, 1.0, 1.0) - 0.5).abs() < 1e-3);
        assert!((solve(|x| -x, -1.0, 1.0, 0.25) + 0.25).abs() < 1e-3);
        assert_eq!(solve(|x| x, 0.0, 1.0, 5.0), 1.0);
        assert_eq!(solve(|x| -x, 0.0, 1.0, 5.0), 0.0);
    }

    #[test]
    fn exposure_brings_dark_and_bright_to_mid() {
        let what = AutoWhat { tone: true, white_balance: false };
        let dark = scene(0.15, [1.0; 3]);
        let bright = scene(4.0, [1.0; 3]);
        let pd = auto_adjust(&dark, &EditParams::default(), what);
        let pb = auto_adjust(&bright, &EditParams::default(), what);
        assert!(pd.exposure > 1.0, "ảnh tối phải tăng sáng: {}", pd.exposure);
        assert!(pb.exposure < -0.5, "ảnh sáng phải giảm: {}", pb.exposure);
        for (img, p) in [(&dark, &pd), (&bright, &pb)] {
            let m = mid(img, p);
            assert!(
                (m - MID_TARGET).abs() < 0.05,
                "tông giữa {m} {:?}",
                (p.exposure, p.contrast, p.highlights, p.shadows, p.whites, p.blacks)
            );
        }
        // Chạy lại trên kết quả: gần như không đổi (không phụ thuộc giá trị đang có).
        let again = auto_adjust(&dark, &pd, what);
        assert_eq!(again.exposure, pd.exposure);
        assert_eq!(again.whites, pd.whites);
    }

    #[test]
    fn white_balance_removes_cast() {
        let o = Oklab::new();
        let what = AutoWhat { tone: false, white_balance: true };
        // Ám cam (ánh đèn sợi đốt): xám bị đỏ/vàng.
        let warm = scene(1.0, [1.35, 1.0, 0.65]);
        let before = grey_cast(&develop(&o, &warm.data, &EditParams::default()), 0.12).unwrap();
        let p = auto_adjust(&warm, &EditParams::default(), what);
        assert!(p.temperature < -20.0, "phải làm lạnh: {}", p.temperature);
        let grey: Vec<f32> = warm.data.chunks_exact(3 * 96).step_by(3).flatten().copied().collect();
        let after = grey_cast(&develop(&o, &grey, &p), 0.12).unwrap();
        let (b, a) = (before[0].hypot(before[1]), after[0].hypot(after[1]));
        assert!(a < b * 0.6, "ám màu {b} -> {a}");
        // Giữ nguyên các thanh khác.
        let base = EditParams { exposure: 0.7, contrast: 12.0, ..Default::default() };
        let q = auto_adjust(&warm, &base, what);
        assert_eq!((q.exposure, q.contrast), (0.7, 12.0));
    }

    #[test]
    fn keeps_masks_and_handles_empty() {
        let empty = LinearImage { width: 0, height: 0, data: vec![] };
        let base = EditParams { exposure: 1.0, ..Default::default() };
        let all = AutoWhat { tone: true, white_balance: true };
        assert_eq!(auto_adjust(&empty, &base, all).exposure, 1.0);
    }
}
