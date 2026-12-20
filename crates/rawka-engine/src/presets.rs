//! Preset: một phần tham số chỉnh sửa có tên, lưu thành file JSON trong thư mục cấu hình.
//!
//! Preset chỉ chứa các khoá được chọn khi lưu (ví dụ chỉ cân bằng trắng + tông). Áp preset là
//! ghép (merge) các khoá đó vào tham số hiện có, đệ quy với đối tượng lồng nhau, nên preset cũ
//! vẫn dùng được khi `EditParams` có thêm trường mới.

use crate::history::PackedHistory;
use crate::params::{self, EditParams, Sidecar};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    /// Tham số (một phần) dạng đối tượng JSON.
    pub params: Map<String, Value>,
}

/// Tên file an toàn cho preset (giữ chữ có dấu, bỏ ký tự cấm trên Windows/macOS/Linux).
fn file_name(name: &str) -> String {
    let clean: String =
        name.trim().chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let clean = clean.trim_matches(|c| c == '.' || c == ' ').to_string();
    format!("{}.json", if clean.is_empty() { "preset".to_string() } else { clean })
}

pub fn list(dir: &Path) -> Vec<Preset> {
    let mut out: Vec<Preset> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_str::<Preset>(&std::fs::read_to_string(e.path()).ok()?).ok())
        .collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

pub fn find(dir: &Path, name: &str) -> Option<Preset> {
    list(dir).into_iter().find(|p| p.name == name)
}

/// Lưu (ghi đè nếu trùng tên).
pub fn save(dir: &Path, preset: &Preset) -> std::io::Result<PathBuf> {
    if preset.name.trim().is_empty() {
        return Err(std::io::Error::other("tên preset trống"));
    }
    std::fs::create_dir_all(dir)?;
    let path = dir.join(file_name(&preset.name));
    let text = serde_json::to_string_pretty(preset).map_err(std::io::Error::other)?;
    std::fs::write(&path, text)?;
    Ok(path)
}

pub fn delete(dir: &Path, name: &str) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)?.flatten() {
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        if serde_json::from_str::<Preset>(&text).is_ok_and(|p| p.name == name) {
            std::fs::remove_file(e.path())?;
        }
    }
    Ok(())
}

fn merge_value(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                match b.get_mut(k) {
                    Some(slot) if slot.is_object() && v.is_object() => merge_value(slot, v),
                    _ => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (b, p) => *b = p.clone(),
    }
}

/// Ghép preset vào tham số.
pub fn merge(params: &EditParams, partial: &Map<String, Value>) -> EditParams {
    let mut v = serde_json::to_value(params).unwrap_or(Value::Null);
    merge_value(&mut v, &Value::Object(partial.clone()));
    serde_json::from_value::<EditParams>(v).unwrap_or_else(|_| params.clone()).sanitized()
}

/// Áp preset cho một file RAW chưa mở: đọc sidecar (hoặc mặc định), ghép, thêm bước lịch sử,
/// ghi lại. Không cần giải mã ảnh.
pub fn apply_to_file(raw_path: &Path, preset: &Preset) -> std::io::Result<()> {
    apply_partial_to_file(raw_path, &format!("Preset: {}", preset.name), &preset.params)
}

/// Ghép một phần tham số (preset, thiết lập sao chép từ ảnh khác) vào sidecar của file RAW,
/// thêm bước lịch sử `label`. Bước "Mở ảnh" bị cắt phần redo như khi chỉnh trong giao diện.
pub fn apply_partial_to_file(raw_path: &Path, label: &str, partial: &Map<String, Value>) -> std::io::Result<()> {
    if !crate::vcopy::raw_file(raw_path).is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "không thấy file"));
    }
    let sc = params::load_sidecar_full(raw_path);
    let (base, mut history, idx, lib, snaps, kw) = match sc {
        Some(s) => (s.params, s.history, s.history_index, s.library, s.snapshots, s.keywords),
        None => (EditParams::default(), PackedHistory::default(), 0, Default::default(), Vec::new(), None),
    };
    if history.is_empty() {
        history.push("Mở ảnh", &base);
    } else {
        history.truncate(idx + 1);
    }
    let next = merge(&base, partial);
    history.push(label, &next);
    let idx = history.len() - 1;
    params::write_sidecar(
        raw_path,
        &Sidecar::new(next, history, idx).with_library(lib).with_snapshots(snaps).with_keywords(kw),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rawka-preset-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn merge_partial_and_nested() {
        let base = EditParams { exposure: 1.0, contrast: 10.0, ..Default::default() };
        let partial: Map<String, Value> =
            serde_json::from_str(r#"{"contrast": 30, "geometry": {"angle": 2.5}, "khoa_la": 1}"#).unwrap();
        let m = merge(&base, &partial);
        assert_eq!(m.exposure, 1.0);
        assert_eq!(m.contrast, 30.0);
        assert_eq!(m.geometry.angle, 2.5);
        assert_eq!(m.geometry.crop.w, 1.0); // giữ phần còn lại của đối tượng lồng nhau
    }

    #[test]
    fn save_list_apply_delete() {
        let dir = tmpdir("store");
        let p = Preset {
            name: "Ấm áp / chiều".into(),
            params: serde_json::from_str(r#"{"temperature": 25, "tint": 5}"#).unwrap(),
        };
        save(&dir, &p).unwrap();
        let all = list(&dir);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "Ấm áp / chiều");

        let raw = dir.join("IMG_1.CR2");
        std::fs::write(&raw, b"x").unwrap();
        apply_to_file(&raw, &find(&dir, &p.name).unwrap()).unwrap();
        let sc = params::load_sidecar_full(&raw).unwrap();
        assert_eq!(sc.params.temperature, 25.0);
        assert_eq!(sc.history.len(), 2);
        assert_eq!(sc.history.entries[1].label, "Preset: Ấm áp / chiều");
        assert_eq!(sc.history_index, 1);
        // File không tồn tại -> lỗi, không tạo sidecar.
        assert!(apply_to_file(&dir.join("khong_co.NEF"), &p).is_err());

        // Dán thiết lập: thêm bước lịch sử với nhãn riêng, giữ khoá không được dán.
        let partial: Map<String, Value> = serde_json::from_str(r#"{"exposure": 0.5}"#).unwrap();
        apply_partial_to_file(&raw, "Dán thiết lập", &partial).unwrap();
        let sc = params::load_sidecar_full(&raw).unwrap();
        assert_eq!(sc.params.exposure, 0.5);
        assert_eq!(sc.params.temperature, 25.0);
        assert_eq!(sc.history.entries[2].label, "Dán thiết lập");
        assert_eq!(sc.history_index, 2);

        delete(&dir, &p.name).unwrap();
        assert!(list(&dir).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
