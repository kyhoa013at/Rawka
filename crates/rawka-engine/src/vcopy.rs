//! Bản sao ảo ("Virtual Copy" của Lightroom): nhiều bộ chỉnh sửa độc lập cho cùng một file RAW.
//!
//! Bản sao số `n` của `IMG_0001.CR3` có tên `IMG_0001#n.CR3` (n ≥ 2). Tên này không phải file
//! thật nhưng vẫn mang đuôi RAW, nên mọi nơi dùng đường dẫn làm danh tính (thư viện, catalog,
//! sidecar, preset, xuất, sao/nhãn) chạy như với ảnh thường: sidecar riêng là
//! `IMG_0001#n.CR3.rawka.json`. Chỉ các chỗ đọc dữ liệu ảnh mới đổi về file thật qua `raw_file`.
//! Một file có thật trên đĩa không bao giờ bị coi là bản sao, kể cả khi tên có dạng `#n`.

use crate::history::PackedHistory;
use crate::params::{self, EditParams, Sidecar};
use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Tách tên dạng `STEM#n.EXT` thành (`STEM.EXT`, n). Chỉ xét cú pháp.
fn parse_name(name: &str) -> Option<(String, u32)> {
    let (stem, ext) = name.rsplit_once('.')?;
    let (base, num) = stem.rsplit_once('#')?;
    if base.is_empty() || num.is_empty() || num.len() > 4 || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u32 = num.parse().ok()?;
    (n >= 2 && !num.starts_with('0')).then(|| (format!("{base}.{ext}"), n))
}

/// Khoá sắp xếp theo tên để bản sao đứng ngay sau ảnh gốc: `b#2.ARW` -> `b.arw` + số thứ tự.
pub fn sort_key(name: &str) -> String {
    match parse_name(name) {
        Some((master, n)) => format!("{}\u{1}{n:04}", master.to_lowercase()),
        None => name.to_lowercase(),
    }
}

/// Nếu `id` là bản sao ảo (không có file thật mang tên đó, và file gốc tồn tại): (file gốc, n).
pub fn parse(id: &Path) -> Option<(PathBuf, u32)> {
    let (master, n) = parse_name(id.file_name()?.to_str()?)?;
    if id.exists() {
        return None;
    }
    let master = id.with_file_name(master);
    master.is_file().then_some((master, n))
}

pub fn is_virtual(id: &Path) -> bool {
    parse(id).is_some()
}

/// File RAW thật chứa dữ liệu ảnh của `id` (chính nó nếu không phải bản sao ảo).
pub fn raw_file(id: &Path) -> Cow<'_, Path> {
    match parse(id) {
        Some((master, _)) => Cow::Owned(master),
        None => Cow::Borrowed(id),
    }
}

/// Tên bản sao số `n` của file gốc `master`.
pub fn copy_id(master: &Path, n: u32) -> PathBuf {
    let name = master.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let new = match name.rsplit_once('.') {
        Some((stem, ext)) => format!("{stem}#{n}.{ext}"),
        None => format!("{name}#{n}"),
    };
    master.with_file_name(new)
}

/// Các bản sao ảo trong một thư mục, từ danh sách tên file của thư mục đó (đã đọc sẵn khi quét):
/// sidecar `STEM#n.EXT.rawka.json` mà `STEM.EXT` là file RAW có trong `raw_names`.
pub fn copies_in(dir: &Path, names: &HashSet<String>, raw_names: &HashSet<String>) -> Vec<(PathBuf, PathBuf)> {
    let mut out: Vec<(PathBuf, PathBuf)> = names
        .iter()
        .filter_map(|name| {
            let id_name = name.strip_suffix(".rawka.json")?;
            let (master, _) = parse_name(id_name)?;
            (raw_names.contains(&master) && !names.contains(id_name)).then(|| (dir.join(id_name), dir.join(master)))
        })
        .collect();
    out.sort();
    out
}

/// Tạo bản sao ảo của `source` (ảnh gốc hoặc một bản sao khác) với tham số `params`, kèm bước lịch
/// sử đầu tiên "Bản sao ảo". Trả về danh tính của bản sao mới.
pub fn create(source: &Path, params: &EditParams) -> std::io::Result<PathBuf> {
    let master = raw_file(source).into_owned();
    if !master.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "không thấy file"));
    }
    let id = (2..10_000)
        .map(|n| copy_id(&master, n))
        .find(|id| !id.exists() && !params::sidecar_path(id).exists())
        .ok_or_else(|| std::io::Error::other("quá nhiều bản sao ảo"))?;
    let params = params.sanitized();
    let mut history = PackedHistory::default();
    history.push("Bản sao ảo", &params);
    params::write_sidecar(&id, &Sidecar::new(params, history, 0))?;
    Ok(id)
}

/// Xoá bản sao ảo (chỉ sidecar của nó; file RAW gốc không bị động tới).
pub fn delete(id: &Path) -> std::io::Result<()> {
    if !is_virtual(id) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "không phải bản sao ảo"));
    }
    std::fs::remove_file(params::sidecar_path(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(parse_name("IMG_1#2.CR3"), Some(("IMG_1.CR3".into(), 2)));
        assert_eq!(parse_name("a#b#12.nef"), Some(("a#b.nef".into(), 12)));
        for bad in ["IMG_1.CR3", "IMG#1.CR3", "IMG#02.CR3", "#2.CR3", "IMG#x.CR3", "IMG#2", "IMG#.CR3"] {
            assert_eq!(parse_name(bad), None, "{bad}");
        }
        assert_eq!(copy_id(Path::new("/a/IMG_1.CR3"), 3), PathBuf::from("/a/IMG_1#3.CR3"));
    }

    #[test]
    fn create_list_delete() {
        let dir = std::env::temp_dir().join(format!("rawka-vcopy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("IMG_1.CR3");
        std::fs::write(&raw, b"x").unwrap();
        // File thật có tên dạng bản sao: vẫn là ảnh thường.
        let real = dir.join("IMG_1#5.CR3");
        std::fs::write(&real, b"y").unwrap();
        assert!(!is_virtual(&real));
        assert_eq!(raw_file(&real), real.as_path());

        let p = EditParams { exposure: 0.5, ..Default::default() };
        let a = create(&raw, &p).unwrap();
        assert_eq!(a, dir.join("IMG_1#2.CR3"));
        assert!(is_virtual(&a));
        assert_eq!(raw_file(&a), raw.as_path());
        let sc = params::load_sidecar_full(&a).unwrap();
        assert_eq!(sc.params.exposure, 0.5);
        assert_eq!(sc.history.entries[0].label, "Bản sao ảo");
        // Bản sao của bản sao: số tiếp theo, cùng file gốc.
        let b = create(&a, &EditParams::default()).unwrap();
        assert_eq!(b, dir.join("IMG_1#3.CR3"));

        let names: HashSet<String> =
            std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let raws: HashSet<String> = ["IMG_1.CR3", "IMG_1#5.CR3"].map(String::from).into();
        let found = copies_in(&dir, &names, &raws);
        assert_eq!(found, vec![(a.clone(), raw.clone()), (b.clone(), raw.clone())]);

        delete(&a).unwrap();
        assert!(!params::sidecar_path(&a).exists());
        assert!(raw.exists());
        assert!(delete(&raw).is_err());
        assert!(delete(&a).is_err()); // sidecar đã xoá
        std::fs::remove_dir_all(&dir).ok();
    }
}
