//! Lịch sử chỉnh sửa dạng nén (sidecar v5).
//!
//! Mỗi bước lịch sử là toàn bộ tham số tại bước đó. Nếu lưu thẳng, nét cọ thứ N xuất hiện lại
//! trong mọi bước sau nó, nên kích thước tăng theo bình phương số nét (60 nét × 300 điểm đã
//! cho sidecar ~55 MB). Ở đây mỗi nét cọ khác nhau chỉ lưu một lần trong `strokes`; các bước
//! giữ tham số với mặt nạ để trống `strokes` và trỏ tới nét theo chỉ số (`refs`).
//!
//! Giao diện gửi/nhận đúng dạng này qua IPC (xem `packHistory` / `unpackHistory` trong
//! ui/main.js). Đọc được cả dạng cũ (v2–v4: mảng các `HistoryEntry`).

use crate::masks::Stroke;
use crate::params::{EditParams, HistoryEntry};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher};

/// Một bước lịch sử đã nén.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackedEntry {
    pub label: String,
    /// Tham số của bước; mặt nạ có `refs` tương ứng thì `strokes` để trống.
    pub params: EditParams,
    /// `refs[i]`: chỉ số trong `PackedHistory::strokes` của các nét thuộc mặt nạ thứ i.
    /// Thiếu phần tử thứ i thì mặt nạ i giữ nguyên `strokes` của nó.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<Vec<u32>>,
}

/// Lịch sử chỉnh sửa, mỗi nét cọ lưu một lần.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "HistoryRepr")]
pub struct PackedHistory {
    pub strokes: Vec<Stroke>,
    pub entries: Vec<PackedEntry>,
}

/// Dạng trên đĩa: dạng nén (v5) hoặc mảng bước đầy đủ (v2–v4).
#[derive(Deserialize)]
#[serde(untagged)]
enum HistoryRepr {
    Legacy(Vec<HistoryEntry>),
    Packed {
        #[serde(default)]
        strokes: Vec<Stroke>,
        #[serde(default)]
        entries: Vec<PackedEntry>,
    },
}

impl From<HistoryRepr> for PackedHistory {
    fn from(r: HistoryRepr) -> Self {
        match r {
            HistoryRepr::Legacy(entries) => PackedHistory::from_entries(&entries),
            HistoryRepr::Packed { strokes, entries } => PackedHistory { strokes, entries }.normalized(),
        }
    }
}

fn stroke_hash(s: &Stroke) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash_into(&mut h);
    h.finish()
}

/// Bảng tra nét đã có trong `strokes` (băm -> các chỉ số có cùng băm).
fn build_index(strokes: &[Stroke]) -> HashMap<u64, Vec<u32>> {
    let mut index: HashMap<u64, Vec<u32>> = HashMap::with_capacity(strokes.len());
    for (i, s) in strokes.iter().enumerate() {
        index.entry(stroke_hash(s)).or_default().push(i as u32);
    }
    index
}

fn intern(strokes: &mut Vec<Stroke>, index: &mut HashMap<u64, Vec<u32>>, s: &Stroke) -> u32 {
    let ids = index.entry(stroke_hash(s)).or_default();
    if let Some(&i) = ids.iter().find(|&&i| strokes[i as usize] == *s) {
        return i;
    }
    let i = strokes.len() as u32;
    strokes.push(s.clone());
    ids.push(i);
    i
}

fn pack_entry(
    strokes: &mut Vec<Stroke>,
    index: &mut HashMap<u64, Vec<u32>>,
    label: String,
    params: &EditParams,
) -> PackedEntry {
    if params.masks.iter().all(|m| m.strokes.is_empty()) {
        return PackedEntry { label, params: params.clone(), refs: Vec::new() };
    }
    let mut p = params.clone();
    let refs = p
        .masks
        .iter_mut()
        .map(|m| std::mem::take(&mut m.strokes).iter().map(|s| intern(strokes, index, s)).collect())
        .collect();
    PackedEntry { label, params: p, refs }
}

impl PackedHistory {
    pub fn from_entries(entries: &[HistoryEntry]) -> Self {
        let mut h = PackedHistory::default();
        let mut index = HashMap::new();
        for e in entries {
            let pe = pack_entry(&mut h.strokes, &mut index, e.label.clone(), &e.params);
            h.entries.push(pe);
        }
        h
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Bước thứ `i` ở dạng đầy đủ.
    pub fn entry(&self, i: usize) -> Option<HistoryEntry> {
        let e = self.entries.get(i)?;
        let mut params = e.params.clone();
        for (m, refs) in params.masks.iter_mut().zip(&e.refs) {
            m.strokes = refs.iter().filter_map(|&k| self.strokes.get(k as usize).cloned()).collect();
        }
        Some(HistoryEntry { label: e.label.clone(), params })
    }

    /// Mọi bước ở dạng đầy đủ (tốn bộ nhớ theo bình phương số nét: chỉ dùng cho kiểm thử, công cụ).
    pub fn to_entries(&self) -> Vec<HistoryEntry> {
        (0..self.len()).filter_map(|i| self.entry(i)).collect()
    }

    /// Thêm một bước ở cuối.
    pub fn push(&mut self, label: impl Into<String>, params: &EditParams) {
        let mut index = build_index(&self.strokes);
        let e = pack_entry(&mut self.strokes, &mut index, label.into(), params);
        self.entries.push(e);
    }

    /// Giữ `n` bước đầu (bỏ các bước "làm lại").
    pub fn truncate(&mut self, n: usize) {
        if n < self.entries.len() {
            self.entries.truncate(n);
            self.gc();
        }
    }

    /// Giữ tối đa `max` bước: bỏ các bước cũ nhất nhưng giữ bước đầu tiên (trạng thái lúc mở).
    pub fn trim(&mut self, max: usize) {
        if self.entries.len() > max && max >= 1 {
            let cut = self.entries.len() - max;
            self.entries.drain(1..=cut);
            self.gc();
        }
    }

    /// Bỏ tham chiếu hỏng (dữ liệu sửa tay, file hỏng) và nét không còn bước nào dùng.
    pub fn normalized(mut self) -> Self {
        let n = self.strokes.len() as u32;
        for e in &mut self.entries {
            e.refs.truncate(e.params.masks.len());
            for r in &mut e.refs {
                r.retain(|&k| k < n);
            }
        }
        self.gc();
        self
    }

    /// Xoá nét không được bước nào tham chiếu và đánh lại chỉ số.
    fn gc(&mut self) {
        let mut used = vec![false; self.strokes.len()];
        for k in self.entries.iter().flat_map(|e| e.refs.iter().flatten()) {
            if let Some(u) = used.get_mut(*k as usize) {
                *u = true;
            }
        }
        if used.iter().all(|u| *u) {
            return;
        }
        let mut remap = vec![u32::MAX; used.len()];
        let mut next = 0u32;
        for (i, u) in used.iter().enumerate() {
            if *u {
                remap[i] = next;
                next += 1;
            }
        }
        let mut i = 0;
        self.strokes.retain(|_| {
            let keep = used[i];
            i += 1;
            keep
        });
        for r in self.entries.iter_mut().flat_map(|e| e.refs.iter_mut()) {
            for k in r.iter_mut() {
                *k = remap[*k as usize];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::masks::{Mask, Stroke};

    fn stroke(seed: f32, n: usize) -> Stroke {
        Stroke { points: (0..n).map(|i| [seed, i as f32 / n as f32]).collect(), ..Default::default() }
    }

    /// Lịch sử giống khi vẽ: bước thứ k có k nét.
    fn painting(n: usize) -> Vec<HistoryEntry> {
        let mut p = EditParams { masks: vec![Mask::default()], ..Default::default() };
        let mut out = vec![HistoryEntry { label: "Mở ảnh".into(), params: p.clone() }];
        for k in 0..n {
            p.masks[0].strokes.push(stroke(k as f32 / n as f32, 50));
            out.push(HistoryEntry { label: format!("vẽ {k}"), params: p.clone() });
        }
        out
    }

    #[test]
    fn roundtrip_and_each_stroke_stored_once() {
        let entries = painting(20);
        let h = PackedHistory::from_entries(&entries);
        assert_eq!(h.strokes.len(), 20);
        assert_eq!(h.to_entries(), entries);
        // Qua JSON vẫn giữ nguyên.
        let back: PackedHistory = serde_json::from_str(&serde_json::to_string(&h).unwrap()).unwrap();
        assert_eq!(back, h);
    }

    #[test]
    fn packed_size_grows_linearly() {
        let size = |n| serde_json::to_string(&PackedHistory::from_entries(&painting(n))).unwrap().len();
        let (a, b) = (size(20), size(40));
        // Gấp đôi số nét: dạng nén ~ gấp đôi kích thước (dạng đầy đủ sẽ ~ gấp bốn).
        assert!(b < a * 5 / 2, "{a} -> {b}");
    }

    #[test]
    fn reads_legacy_array() {
        let entries = painting(3);
        let json = serde_json::to_string(&entries).unwrap();
        let h: PackedHistory = serde_json::from_str(&json).unwrap();
        assert_eq!(h.strokes.len(), 3);
        assert_eq!(h.to_entries(), entries);
        let empty: PackedHistory = serde_json::from_str("[]").unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn truncate_trim_push_collect_unused_strokes() {
        let entries = painting(10);
        let mut h = PackedHistory::from_entries(&entries);
        h.truncate(4); // Mở ảnh + 3 nét
        assert_eq!(h.strokes.len(), 3);
        assert_eq!(h.to_entries(), entries[..4]);
        h.push("lại", &entries[10].params);
        assert_eq!(h.strokes.len(), 10);
        assert_eq!(h.entry(4).unwrap().params, entries[10].params);
        h.trim(2); // giữ "Mở ảnh" + bước cuối
        assert_eq!(h.len(), 2);
        assert_eq!(h.entry(0).unwrap().label, "Mở ảnh");
        assert_eq!(h.entry(1).unwrap().params, entries[10].params);
        assert_eq!(h.strokes.len(), 10);
    }

    #[test]
    fn bad_refs_are_dropped() {
        let json = r#"{"strokes":[{"points":[[0.1,0.2]]}],
            "entries":[{"label":"a","params":{"masks":[{"name":"m"}]},"refs":[[0,7],[0]]}]}"#;
        let h: PackedHistory = serde_json::from_str(json).unwrap();
        assert_eq!(h.entries[0].refs, vec![vec![0]]);
        assert_eq!(h.entry(0).unwrap().params.masks[0].strokes.len(), 1);
    }
}
