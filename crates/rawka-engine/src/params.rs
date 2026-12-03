//! Tham số chỉnh sửa (không phá huỷ): chỉ lưu tham số, ảnh gốc không bao giờ bị ghi đè.
//!
//! Tham số được lưu cạnh file RAW dưới dạng sidecar JSON `<tên file>.rawka.json`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// v2: thêm lịch sử chỉnh sửa (`history`, `history_index`). Đọc được sidecar v1.
pub const SIDECAR_VERSION: u32 = 2;
/// Số bước lịch sử tối đa lưu trong sidecar.
pub const HISTORY_MAX: usize = 200;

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
    /// Thành phần hiệu chỉnh ống kính được bật (khi `lens_correction`).
    pub lens_distortion: bool,
    pub lens_tca: bool,
    pub lens_vignetting: bool,
    /// Cắt, xoay, lật.
    pub geometry: Geometry,
    /// Giảm nhiễu độ sáng (0..100).
    pub nr_luma: f32,
    /// Giảm nhiễu màu (0..100).
    pub nr_chroma: f32,
    /// Thuật toán demosaic (đổi thì phải giải mã lại).
    pub demosaic: DemosaicMethod,
}

impl Default for EditParams {
    fn default() -> Self {
        EditParams {
            exposure: 0.0,
            temperature: 0.0,
            tint: 0.0,
            contrast: 0.0,
            lens_correction: false,
            lens_distortion: true,
            lens_tca: true,
            lens_vignetting: true,
            geometry: Geometry::default(),
            nr_luma: 0.0,
            nr_chroma: 25.0,
            demosaic: DemosaicMethod::default(),
        }
    }
}

/// Thuật toán demosaic, lưu trong sidecar dạng chuỗi ("rcd", "ahd", ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DemosaicMethod {
    #[default]
    Rcd,
    Ahd,
    Dht,
    Dcb,
    Aahd,
}

impl DemosaicMethod {
    pub fn to_core(self) -> rawka_sys::Demosaic {
        match self {
            DemosaicMethod::Rcd => rawka_sys::Demosaic::Rcd,
            DemosaicMethod::Ahd => rawka_sys::Demosaic::Ahd,
            DemosaicMethod::Dht => rawka_sys::Demosaic::Dht,
            DemosaicMethod::Dcb => rawka_sys::Demosaic::Dcb,
            DemosaicMethod::Aahd => rawka_sys::Demosaic::Aahd,
        }
    }
}

/// Vùng cắt, chuẩn hoá 0..1 theo khung ảnh đã xoay 90°/lật (trước khi cắt).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CropRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Default for CropRect {
    fn default() -> Self {
        CropRect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }
    }
}

/// Hình học: xoay 90° theo chiều kim đồng hồ `rotate90` lần, lật ngang, xoay tinh
/// `angle` độ (dương = theo chiều kim đồng hồ) quanh tâm, rồi cắt `crop`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Geometry {
    pub rotate90: u8,
    pub flip_h: bool,
    pub angle: f32,
    pub crop: CropRect,
}

impl Geometry {
    pub fn sanitized(mut self) -> Self {
        fn f(v: f32, lo: f32, hi: f32, d: f32) -> f32 {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                d
            }
        }
        self.rotate90 %= 4;
        self.angle = f(self.angle, -45.0, 45.0, 0.0);
        let c = &mut self.crop;
        c.w = f(c.w, 0.01, 1.0, 1.0);
        c.h = f(c.h, 0.01, 1.0, 1.0);
        c.x = f(c.x, 0.0, 1.0 - c.w, 0.0);
        c.y = f(c.y, 0.0, 1.0 - c.h, 0.0);
        self
    }

    pub fn is_identity(&self) -> bool {
        *self == Geometry::default()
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
        self.nr_luma = c(self.nr_luma, 0.0, 100.0);
        self.nr_chroma = c(self.nr_chroma, 0.0, 100.0);
        self.geometry = self.geometry.sanitized();
        self
    }
}

/// Một bước trong lịch sử chỉnh sửa.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub label: String,
    pub params: EditParams,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sidecar {
    pub version: u32,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub params: EditParams,
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
    /// Bước đang chọn trong `history` (các bước sau nó là "làm lại").
    #[serde(default)]
    pub history_index: usize,
}

impl Sidecar {
    pub fn new(params: EditParams, mut history: Vec<HistoryEntry>, history_index: usize) -> Self {
        // Giữ bước đầu ("Mở ảnh") và các bước mới nhất.
        if history.len() > HISTORY_MAX {
            let cut = history.len() - HISTORY_MAX;
            history.drain(1..=cut);
        }
        let history_index = history_index.min(history.len().saturating_sub(1));
        Sidecar {
            version: SIDECAR_VERSION,
            app: format!("rawka {}", env!("CARGO_PKG_VERSION")),
            params,
            history,
            history_index,
        }
    }
}

/// Đường dẫn sidecar cho một file RAW: `IMG_0001.CR3` -> `IMG_0001.CR3.rawka.json`.
pub fn sidecar_path(raw_path: &Path) -> PathBuf {
    let mut s = raw_path.as_os_str().to_owned();
    s.push(".rawka.json");
    PathBuf::from(s)
}

/// Đọc toàn bộ sidecar (tham số + lịch sử). `None` nếu chưa có hoặc hỏng.
pub fn load_sidecar_full(raw_path: &Path) -> Option<Sidecar> {
    let text = std::fs::read_to_string(sidecar_path(raw_path)).ok()?;
    let mut sc: Sidecar = serde_json::from_str(&text).ok()?;
    sc.params = sc.params.clone().sanitized();
    Some(sc)
}

pub fn load_sidecar(raw_path: &Path) -> Option<EditParams> {
    load_sidecar_full(raw_path).map(|sc| sc.params)
}

/// Ghi sidecar (ghi file tạm rồi đổi tên để không làm hỏng sidecar nếu bị ngắt giữa chừng).
pub fn write_sidecar(raw_path: &Path, sc: &Sidecar) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(sc).map_err(std::io::Error::other)?;
    let path = sidecar_path(raw_path);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)
}

/// Ghi tham số, giữ nguyên lịch sử đã có trong sidecar.
pub fn save_sidecar(raw_path: &Path, params: &EditParams) -> std::io::Result<()> {
    let (history, idx) = load_sidecar_full(raw_path).map(|s| (s.history, s.history_index)).unwrap_or_default();
    write_sidecar(raw_path, &Sidecar::new(params.clone(), history, idx))
}

/// Ghi tham số kèm lịch sử.
pub fn save_sidecar_with_history(
    raw_path: &Path,
    params: &EditParams,
    history: Vec<HistoryEntry>,
    history_index: usize,
) -> std::io::Result<()> {
    write_sidecar(raw_path, &Sidecar::new(params.clone(), history, history_index))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rawka-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("IMG_0001.CR3");
        let p = EditParams {
            exposure: 1.5,
            temperature: 20.0,
            tint: -5.0,
            contrast: 30.0,
            lens_correction: true,
            ..Default::default()
        };
        save_sidecar(&raw, &p).unwrap();
        assert!(dir.join("IMG_0001.CR3.rawka.json").exists());
        assert_eq!(load_sidecar(&raw), Some(p));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sidecar_keeps_history_and_reads_v1() {
        let dir = std::env::temp_dir().join(format!("rawka-test-h-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("A.NEF");
        // v1: chỉ có params.
        std::fs::write(sidecar_path(&raw), r#"{"version":1,"app":"rawka 0.1.0","params":{"exposure":0.5}}"#).unwrap();
        let sc = load_sidecar_full(&raw).unwrap();
        assert_eq!(sc.params.exposure, 0.5);
        assert!(sc.history.is_empty());
        let p1 = EditParams { exposure: 1.0, ..Default::default() };
        let hist: Vec<HistoryEntry> =
            (0..HISTORY_MAX + 10).map(|i| HistoryEntry { label: format!("b{i}"), params: p1.clone() }).collect();
        save_sidecar_with_history(&raw, &p1, hist, 5).unwrap();
        let sc = load_sidecar_full(&raw).unwrap();
        assert_eq!(sc.version, SIDECAR_VERSION);
        assert_eq!(sc.history.len(), HISTORY_MAX);
        assert_eq!(sc.history[0].label, "b0");
        assert_eq!(sc.history.last().unwrap().label, format!("b{}", HISTORY_MAX + 9));
        // Lưu chỉ tham số thì lịch sử vẫn giữ.
        save_sidecar(&raw, &EditParams::default()).unwrap();
        assert_eq!(load_sidecar_full(&raw).unwrap().history.len(), HISTORY_MAX);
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
