//! Tham số chỉnh sửa (không phá huỷ): chỉ lưu tham số, ảnh gốc không bao giờ bị ghi đè.
//!
//! Tham số được lưu cạnh file RAW dưới dạng sidecar JSON `<tên file>.rawka.json`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const SIDECAR_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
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
    /// Sửa lỗi ống kính bằng Lensfun (méo, TCA, tối góc).
    pub lens_correction: bool,
}

impl Default for EditParams {
    fn default() -> Self {
        EditParams { exposure: 0.0, temperature: 0.0, tint: 0.0, contrast: 0.0, lens_correction: false }
    }
}

impl EditParams {
    /// Kẹp tham số về khoảng hợp lệ (dữ liệu từ UI/sidecar không đáng tin).
    pub fn sanitized(mut self) -> Self {
        fn c(v: f32, lo: f32, hi: f32) -> f32 {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                0.0
            }
        }
        self.exposure = c(self.exposure, -5.0, 5.0);
        self.temperature = c(self.temperature, -100.0, 100.0);
        self.tint = c(self.tint, -100.0, 100.0);
        self.contrast = c(self.contrast, -100.0, 100.0);
        self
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
    let sc = Sidecar { version: SIDECAR_VERSION, app: format!("rawka {}", env!("CARGO_PKG_VERSION")), params: *params };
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
        let p = EditParams { exposure: 1.5, temperature: 20.0, tint: -5.0, contrast: 30.0, lens_correction: true };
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
    }
}
