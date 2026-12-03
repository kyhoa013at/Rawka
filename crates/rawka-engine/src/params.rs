//! Tham số chỉnh sửa (không phá huỷ): chỉ lưu tham số, ảnh gốc không bao giờ bị ghi đè.
//!
//! Tham số được lưu cạnh file RAW dưới dạng sidecar JSON `<tên file>.rawka.json`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const SIDECAR_VERSION: u32 = 1;

/// Số dải màu của HSL: đỏ, cam, vàng, lục, lơ (aqua), lam, tím, đỏ tía (magenta).
pub const HSL_BANDS: usize = 8;
/// Số điểm tối đa trên một đường cong tông.
pub const CURVE_MAX_POINTS: usize = 16;

/// Đường cong tông dạng điểm, toạ độ (vào, ra) trong 0..1 theo thang cảm nhận
/// (gần với giá trị hiển thị trên màn hình). Nội suy bằng spline đơn điệu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToneCurve {
    /// Đường cong chung cho cả ba kênh.
    pub rgb: Vec<[f32; 2]>,
    pub red: Vec<[f32; 2]>,
    pub green: Vec<[f32; 2]>,
    pub blue: Vec<[f32; 2]>,
}

impl Default for ToneCurve {
    fn default() -> Self {
        ToneCurve { rgb: identity_curve(), red: identity_curve(), green: identity_curve(), blue: identity_curve() }
    }
}

pub fn identity_curve() -> Vec<[f32; 2]> {
    vec![[0.0, 0.0], [1.0, 1.0]]
}

/// Làm sạch danh sách điểm: bỏ giá trị lỗi, kẹp về 0..1, sắp xếp theo trục vào,
/// bỏ điểm trùng hoành độ, giới hạn số điểm, luôn có điểm đầu (x=0) và cuối (x=1).
pub fn sanitize_curve(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut pts: Vec<[f32; 2]> = points
        .iter()
        .filter(|p| p[0].is_finite() && p[1].is_finite())
        .map(|p| [p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)])
        .collect();
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]));
    pts.dedup_by(|b, a| (b[0] - a[0]).abs() < 1e-3);
    if pts.first().is_none_or(|p| p[0] > 0.0) {
        pts.insert(0, [0.0, 0.0]);
    }
    if pts.last().is_none_or(|p| p[0] < 1.0) {
        pts.push([1.0, 1.0]);
    }
    if pts.len() > CURVE_MAX_POINTS {
        let last = pts[pts.len() - 1];
        pts.truncate(CURVE_MAX_POINTS - 1);
        pts.push(last);
    }
    pts
}

impl ToneCurve {
    pub fn sanitized(&self) -> Self {
        ToneCurve {
            rgb: sanitize_curve(&self.rgb),
            red: sanitize_curve(&self.red),
            green: sanitize_curve(&self.green),
            blue: sanitize_curve(&self.blue),
        }
    }
}

/// Chỉnh màu theo từng dải sắc (giống bảng HSL của Lightroom). Mỗi giá trị -100..+100.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hsl {
    /// Xoay sắc độ (±100 ~ ±30°).
    pub hue: [f32; HSL_BANDS],
    /// Độ bão hoà (-100 = xám hoàn toàn).
    pub saturation: [f32; HSL_BANDS],
    /// Độ sáng của riêng dải màu đó (xám không bị ảnh hưởng).
    pub luminance: [f32; HSL_BANDS],
}

impl Hsl {
    pub fn is_neutral(&self) -> bool {
        self.hue.iter().chain(&self.saturation).chain(&self.luminance).all(|v| *v == 0.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditParams {
    /// Phơi sáng, đơn vị EV (-5..+5).
    pub exposure: f32,
    /// Nhiệt độ màu tương đối so với "as shot" (-100..+100). Dương = ấm hơn.
    pub temperature: f32,
    /// Tint tương đối (-100..+100). Dương = hồng/magenta, âm = xanh lá.
    pub tint: f32,
    /// Tương phản của đường cong sigmoid (-100..+100).
    pub contrast: f32,
    /// Vùng sáng (-100..+100). Âm = kéo vùng sáng xuống, lấy lại chi tiết.
    pub highlights: f32,
    /// Vùng tối (-100..+100). Dương = nâng vùng tối.
    pub shadows: f32,
    /// Điểm trắng (-100..+100). Âm = thêm khoảng trống cho vùng cháy (cứu chi tiết thật
    /// từ dữ liệu RAW trên mức trắng), dương = đẩy vùng rất sáng lên trắng.
    pub whites: f32,
    /// Điểm đen (-100..+100). Âm = đen sâu hơn, dương = nâng đen.
    pub blacks: f32,
    /// Đường cong tông.
    pub curve: ToneCurve,
    /// HSL theo 8 dải màu.
    pub hsl: Hsl,
    /// Sửa lỗi ống kính bằng Lensfun (méo, TCA, tối góc).
    pub lens_correction: bool,
}

impl Default for EditParams {
    fn default() -> Self {
        EditParams {
            exposure: 0.0,
            temperature: 0.0,
            tint: 0.0,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            curve: ToneCurve::default(),
            hsl: Hsl::default(),
            lens_correction: false,
        }
    }
}

impl EditParams {
    /// Kẹp tham số về khoảng hợp lệ (dữ liệu từ UI/sidecar không đáng tin).
    pub fn sanitized(&self) -> Self {
        let mut s = self.clone();
        fn c(v: f32, lo: f32, hi: f32) -> f32 {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                0.0
            }
        }
        s.exposure = c(s.exposure, -5.0, 5.0);
        for v in [
            &mut s.temperature,
            &mut s.tint,
            &mut s.contrast,
            &mut s.highlights,
            &mut s.shadows,
            &mut s.whites,
            &mut s.blacks,
        ] {
            *v = c(*v, -100.0, 100.0);
        }
        for v in s.hsl.hue.iter_mut().chain(&mut s.hsl.saturation).chain(&mut s.hsl.luminance) {
            *v = c(*v, -100.0, 100.0);
        }
        s.curve = s.curve.sanitized();
        s
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sidecar {
    pub version: u32,
    pub app: String,
    pub params: EditParams,
}

/// Đường dẫn sidecar cho một file RAW: `IMG_0001.CR3` -> `IMG_0001.CR3.rawka.json`.
pub fn sidecar_path(raw_path: &Path) -> PathBuf {
    let mut s = raw_path.as_os_str().to_owned();
    s.push(".rawka.json");
    PathBuf::from(s)
}

pub fn load_sidecar(raw_path: &Path) -> Option<EditParams> {
    let text = std::fs::read_to_string(sidecar_path(raw_path)).ok()?;
    let sc: Sidecar = serde_json::from_str(&text).ok()?;
    Some(sc.params.sanitized())
}

pub fn save_sidecar(raw_path: &Path, params: &EditParams) -> std::io::Result<()> {
    let sc = Sidecar {
        version: SIDECAR_VERSION,
        app: format!("rawka {}", env!("CARGO_PKG_VERSION")),
        params: params.clone(),
    };
    let text = serde_json::to_string_pretty(&sc).map_err(std::io::Error::other)?;
    // Ghi ra file tạm rồi đổi tên để không làm hỏng sidecar nếu bị ngắt giữa chừng.
    let path = sidecar_path(raw_path);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rawka-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("IMG_0001.CR3");
        let mut p = EditParams {
            exposure: 1.5,
            temperature: 20.0,
            tint: -5.0,
            contrast: 30.0,
            lens_correction: true,
            ..Default::default()
        };
        p.shadows = 40.0;
        p.curve.rgb = vec![[0.0, 0.0], [0.25, 0.2], [0.75, 0.8], [1.0, 1.0]];
        p.hsl.saturation[3] = -50.0;
        save_sidecar(&raw, &p).unwrap();
        assert!(dir.join("IMG_0001.CR3.rawka.json").exists());
        assert_eq!(load_sidecar(&raw), Some(p));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_fields_use_defaults_and_clamp() {
        let p: EditParams = serde_json::from_str(r#"{"exposure": 99}"#).unwrap();
        let p = p.sanitized();
        assert_eq!(p.exposure, 5.0);
        assert_eq!(p.contrast, 0.0);
        assert_eq!(p.curve, ToneCurve::default());
    }

    #[test]
    fn old_sidecar_without_new_fields_loads() {
        let p: EditParams =
            serde_json::from_str(r#"{"exposure": 1, "contrast": 20, "lens_correction": true}"#).unwrap();
        assert_eq!(p.highlights, 0.0);
        assert!(p.hsl.is_neutral());
    }

    #[test]
    fn curve_sanitize() {
        let c = sanitize_curve(&[[0.8, 0.9], [f32::NAN, 0.0], [0.2, 0.1], [0.2001, 0.5], [2.0, -1.0]]);
        assert_eq!(c, vec![[0.0, 0.0], [0.2, 0.1], [0.8, 0.9], [1.0, 0.0]]);
        let many: Vec<[f32; 2]> = (0..40).map(|i| [i as f32 / 39.0, 0.5]).collect();
        let c = sanitize_curve(&many);
        assert_eq!(c.len(), CURVE_MAX_POINTS);
        assert_eq!(c.last().unwrap()[0], 1.0);
    }
}
