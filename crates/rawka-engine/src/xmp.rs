//! Sao / nhãn màu / cờ loại có sẵn từ phần mềm khác hoặc từ máy ảnh:
//!   1. file XMP đi kèm (`ANH.xmp` hoặc `ANH.CR2.xmp`, do Lightroom, Bridge, darktable… ghi);
//!   2. gói XMP nhúng ở đầu file RAW (CR3, DNG, một số máy ghi vào);
//!   3. thẻ EXIF `Rating` (0x4746) trong IFD0 của RAW dạng TIFF (CR2, NEF, ARW, DNG…).
//!
//! Chỉ dùng khi người dùng chưa tự đặt sao/nhãn/cờ trong Rawka (`LibraryMeta::manual`).
//! Chỉ đọc 64 KB đầu của file RAW nên quét thư mục vẫn nhanh.

use crate::params::{ColorLabel, Flag, LibraryMeta};
use std::io::Read;
use std::path::{Path, PathBuf};

const HEAD_BYTES: usize = 64 * 1024;

/// Giá trị của thuộc tính hoặc phần tử `name` trong XMP (`name="v"` hoặc `<name>v</name>`).
fn xmp_value<'a>(xmp: &'a str, name: &str) -> Option<&'a str> {
    let attr = format!("{name}=");
    if let Some(i) = xmp.find(&attr) {
        let rest = &xmp[i + attr.len()..];
        let q = rest.chars().next()?;
        if q == '"' || q == '\'' {
            let end = rest[1..].find(q)?;
            return Some(rest[1..1 + end].trim());
        }
    }
    let open = format!("<{name}>");
    let i = xmp.find(&open)?;
    let rest = &xmp[i + open.len()..];
    let end = rest.find('<')?;
    Some(rest[..end].trim())
}

fn label_from(name: &str) -> Option<ColorLabel> {
    Some(match name.trim().to_lowercase().as_str() {
        "red" | "đỏ" => ColorLabel::Red,
        "yellow" | "vàng" => ColorLabel::Yellow,
        "green" | "lục" | "xanh lá" => ColorLabel::Green,
        "blue" | "lam" | "xanh dương" => ColorLabel::Blue,
        "purple" | "tím" => ColorLabel::Purple,
        _ => return None,
    })
}

/// (sao, nhãn) từ văn bản XMP; sao -1 = ảnh bị loại.
fn parse_xmp(xmp: &str) -> (Option<i32>, Option<ColorLabel>) {
    let rating = xmp_value(xmp, "xmp:Rating").and_then(|v| v.parse::<f32>().ok()).map(|v| v.round() as i32);
    let label = xmp_value(xmp, "xmp:Label").and_then(label_from);
    (rating, label)
}

/// Gói XMP trong một đoạn byte (thường nằm ở đầu file RAW).
fn embedded_xmp(head: &[u8]) -> Option<&str> {
    let start = find(head, b"<x:xmpmeta")?;
    let end = find(&head[start..], b"</x:xmpmeta>")? + start + b"</x:xmpmeta>".len();
    std::str::from_utf8(&head[start..end]).ok()
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Thẻ EXIF Rating (0x4746) trong IFD0 của file TIFF.
fn exif_rating(head: &[u8]) -> Option<i32> {
    let le = match head.get(0..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |o: usize| -> Option<u16> {
        let b: [u8; 2] = head.get(o..o + 2)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |o: usize| -> Option<u32> {
        let b: [u8; 4] = head.get(o..o + 4)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let ifd = u32_at(4)? as usize;
    let n = u16_at(ifd)? as usize;
    for k in 0..n.min(512) {
        let e = ifd + 2 + k * 12;
        if u16_at(e)? == 0x4746 {
            // SHORT, nằm ngay trong ô giá trị.
            return Some(u16_at(e + 8)? as i16 as i32);
        }
    }
    None
}

fn sidecar_candidates(raw: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    for ext in ["xmp", "XMP"] {
        v.push(raw.with_extension(ext));
        let mut full = raw.as_os_str().to_owned();
        full.push(".");
        full.push(ext);
        v.push(PathBuf::from(full));
    }
    v
}

fn to_meta(rating: Option<i32>, label: Option<ColorLabel>) -> Option<LibraryMeta> {
    if rating.is_none() && label.is_none() {
        return None;
    }
    let r = rating.unwrap_or(0);
    Some(LibraryMeta { rating: r.clamp(0, 5) as u8, label, flag: (r < 0).then_some(Flag::Reject), manual: false })
}

/// Sao/nhãn có sẵn cho ảnh `raw` (theo thứ tự ưu tiên ở đầu module), `None` nếu không có.
pub fn external_meta(raw: &Path) -> Option<LibraryMeta> {
    for p in sidecar_candidates(raw) {
        if let Ok(text) = std::fs::read_to_string(&p) {
            let (r, l) = parse_xmp(&text);
            if let Some(m) = to_meta(r.filter(|r| *r != 0), l) {
                return Some(m);
            }
        }
    }
    let mut head = Vec::with_capacity(HEAD_BYTES);
    std::fs::File::open(raw).ok()?.take(HEAD_BYTES as u64).read_to_end(&mut head).ok()?;
    let (rating, label) = embedded_xmp(&head).map(parse_xmp).unwrap_or((None, None));
    let rating = rating.or_else(|| exif_rating(&head));
    to_meta(rating.filter(|r| *r != 0), label)
}

/// Thông tin thư viện thật sự dùng: của Rawka nếu người dùng đã đặt, ngược lại sao/nhãn có sẵn.
pub fn effective(raw: &Path, own: LibraryMeta) -> LibraryMeta {
    if own.manual || own != LibraryMeta::default() {
        return own;
    }
    external_meta(raw).unwrap_or(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_attribute_and_element_forms() {
        let a = r#"<rdf:Description xmp:Rating="4" xmp:Label="Green"/>"#;
        assert_eq!(parse_xmp(a), (Some(4), Some(ColorLabel::Green)));
        let b = "<xmp:Rating>-1</xmp:Rating>";
        assert_eq!(parse_xmp(b), (Some(-1), None));
        assert_eq!(parse_xmp("<x/>"), (None, None));
        let m = to_meta(Some(-1), None).unwrap();
        assert_eq!((m.rating, m.flag), (0, Some(Flag::Reject)));
    }

    #[test]
    fn reads_exif_rating_and_embedded_packet() {
        // TIFF little-endian, IFD0 ở byte 8 với một thẻ Rating = 3.
        let mut t = vec![b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0];
        t.extend_from_slice(&0x4746u16.to_le_bytes());
        t.extend_from_slice(&3u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&[3, 0, 0, 0]);
        t.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(exif_rating(&t), Some(3));
        let mut with_xmp = t.clone();
        with_xmp.extend_from_slice(
            br#"....<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:Description xmp:Rating="5"/></x:xmpmeta>"#,
        );
        assert_eq!(embedded_xmp(&with_xmp).map(parse_xmp), Some((Some(5), None)));
    }

    #[test]
    fn sidecar_xmp_used_until_rated_in_rawka() {
        let dir = std::env::temp_dir().join(format!("rawka-xmp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("A.CR2");
        std::fs::write(&raw, b"not a tiff").unwrap();
        assert_eq!(external_meta(&raw), None);
        std::fs::write(
            dir.join("A.xmp"),
            r#"<x:xmpmeta><rdf:Description xmp:Rating="2" xmp:Label="Red"/></x:xmpmeta>"#,
        )
        .unwrap();
        let ext = effective(&raw, LibraryMeta::default());
        assert_eq!((ext.rating, ext.label), (2, Some(ColorLabel::Red)));
        // Người dùng đặt 0 sao trong Rawka: không quay về XMP nữa.
        let own = LibraryMeta { manual: true, ..Default::default() };
        assert_eq!(effective(&raw, own).rating, 0);
        std::fs::remove_dir_all(&dir).ok();
    }
}
