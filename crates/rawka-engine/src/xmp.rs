//! Sao / nhãn màu / cờ loại có sẵn từ phần mềm khác hoặc từ máy ảnh:
//!   1. file XMP đi kèm (`ANH.xmp` hoặc `ANH.CR2.xmp`, do Lightroom, Bridge, darktable… ghi);
//!   2. gói XMP nhúng ở đầu file RAW (CR3, DNG, một số máy ghi vào);
//!   3. thẻ EXIF `Rating` (0x4746) trong IFD0 của RAW dạng TIFF (CR2, NEF, ARW, DNG…).
//!
//! Chỉ dùng khi người dùng chưa tự đặt sao/nhãn/cờ trong Rawka (`LibraryMeta::manual`).
//! Chỉ đọc 64 KB đầu của file RAW nên quét thư mục vẫn nhanh.
//!
//! Chiều ngược lại, `write_library_meta` ghi sao/nhãn đặt trong Rawka ra file XMP đi kèm để phần
//! mềm khác thấy: sửa đúng thuộc tính `xmp:Rating` / `xmp:Label` trong file có sẵn (giữ nguyên
//! mọi thứ khác), hoặc tạo `ANH.xmp` nếu chưa có. Ảnh bị loại ghi Rating = -1 (quy ước của Bridge).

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
pub(crate) fn parse_xmp(xmp: &str) -> (Option<i32>, Option<ColorLabel>) {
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

const XMP_NS: &str = "http://ns.adobe.com/xap/1.0/";
const DC_NS: &str = "http://purl.org/dc/elements/1.1/";

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Từ khoá trong `dc:subject` (danh sách `rdf:li` trong `rdf:Bag`) của một gói XMP.
pub(crate) fn parse_keywords(xmp: &str) -> Vec<String> {
    let Some(start) = xmp.find("<dc:subject") else { return Vec::new() };
    let Some(end) = xmp[start..].find("</dc:subject>").map(|e| e + start) else { return Vec::new() };
    let block = &xmp[start..end];
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = block[from..].find("<rdf:li").map(|i| i + from) {
        let Some(gt) = block[i..].find('>').map(|g| g + i + 1) else { break };
        if block[..gt].ends_with("/>") {
            from = gt;
            continue;
        }
        let Some(close) = block[gt..].find("</rdf:li>").map(|c| c + gt) else { break };
        out.push(xml_unescape(block[gt..close].trim()));
        from = close;
    }
    crate::params::clean_keywords(out)
}

/// Từ khoá có sẵn trong file XMP đi kèm `raw` (Lightroom, Bridge, darktable…).
pub fn external_keywords(raw: &Path) -> Vec<String> {
    for p in sidecar_candidates(raw) {
        if let Ok(text) = std::fs::read_to_string(&p) {
            let kw = parse_keywords(&text);
            if !kw.is_empty() {
                return kw;
            }
        }
    }
    Vec::new()
}

/// Từ khoá thật sự dùng: của Rawka nếu đã đặt, ngược lại của file XMP đi kèm.
pub fn effective_keywords(raw: &Path, own: Option<Vec<String>>) -> Vec<String> {
    match own {
        Some(k) => k,
        None if crate::vcopy::is_virtual(raw) => Vec::new(),
        None => external_keywords(raw),
    }
}

/// Đặt `dc:subject` trong `text` thành `kw` (bỏ hẳn khi rỗng). `None` nếu không có chỗ để thêm.
fn set_keywords(text: &str, kw: &[String]) -> Option<String> {
    let bag = if kw.is_empty() {
        String::new()
    } else {
        let items: String = kw.iter().map(|k| format!("<rdf:li>{}</rdf:li>", xml_escape(k))).collect();
        format!("<dc:subject><rdf:Bag>{items}</rdf:Bag></dc:subject>")
    };
    if let Some(start) = text.find("<dc:subject") {
        let end = text[start..].find("</dc:subject>")? + start + "</dc:subject>".len();
        return Some(format!("{}{}{}", &text[..start], bag, &text[end..]));
    }
    if kw.is_empty() {
        return Some(text.to_string());
    }
    let d = find_name(text, "rdf:Description", |r| r.starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>'))?;
    let gt = d + text[d..].find('>')?;
    let self_closing = text[..gt].ends_with('/');
    let ns = if text.contains("xmlns:dc=") { String::new() } else { format!(" xmlns:dc=\"{DC_NS}\"") };
    let at = d + "rdf:Description".len();
    let head = format!("{}{ns}{}", &text[..at], &text[at..if self_closing { gt - 1 } else { gt }]);
    Some(if self_closing {
        format!("{head}>{bag}</rdf:Description>{}", &text[gt + 1..])
    } else {
        format!("{head}>{bag}{}", &text[gt + 1..])
    })
}

/// Ghi từ khoá ra file XMP đi kèm `raw` (tạo `ANH.xmp` nếu chưa có và có từ khoá).
pub fn write_keywords(raw: &Path, kw: &[String]) -> std::io::Result<()> {
    let existing = sidecar_candidates(raw).into_iter().find(|p| p.is_file());
    let (path, text) = match existing {
        Some(p) => {
            let text = std::fs::read_to_string(&p)?;
            (p, text)
        }
        None if kw.is_empty() => return Ok(()),
        None => (raw.with_extension("xmp"), new_packet(&LibraryMeta::default())),
    };
    let out = set_keywords(&text, kw).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{} không có rdf:Description", path.display()))
    })?;
    if out == text {
        return Ok(());
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, out)?;
    std::fs::rename(&tmp, &path)
}

/// Vị trí của tên `name` đứng riêng: trước nó là khoảng trắng hoặc `<`, phần sau nó thoả `after`.
fn find_name(text: &str, name: &str, after: impl Fn(&str) -> bool) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = text[from..].find(name).map(|i| i + from) {
        let before_ok = text[..i].chars().next_back().is_some_and(|c| c.is_whitespace() || c == '<');
        if before_ok && after(&text[i + name.len()..]) {
            return Some(i);
        }
        from = i + name.len();
    }
    None
}

/// Đặt (hoặc bỏ, khi `value` là `None`) thuộc tính đơn giản `name` của XMP trong `text`.
/// `None` nếu không có chỗ để thêm (không có `rdf:Description`).
fn set_property(text: &str, name: &str, value: Option<&str>) -> Option<String> {
    // Dạng thuộc tính: name="v"
    if let Some(i) = find_name(text, name, |r| r.trim_start().starts_with('=')) {
        let eq = i + text[i..].find('=')?;
        let rest = &text[eq + 1..];
        let q_off = rest.find(['"', '\''])?;
        let q = rest[q_off..].chars().next()?;
        let v_start = eq + 1 + q_off + 1;
        let v_end = v_start + text[v_start..].find(q)?;
        return Some(match value {
            Some(v) => format!("{}{}{}", &text[..v_start], v, &text[v_end..]),
            None => {
                let start = text[..i].trim_end().len();
                format!("{}{}", &text[..start], &text[v_end + 1..])
            }
        });
    }
    // Dạng phần tử: <name>v</name>
    if let Some(i) = find_name(text, name, |r| r.starts_with('>')) {
        let open_end = i + text[i..].find('>')? + 1;
        let close = format!("</{name}>");
        let close_at = open_end + text[open_end..].find(&close)?;
        return Some(match value {
            Some(v) => format!("{}{}{}", &text[..open_end], v, &text[close_at..]),
            None => {
                let start = text[..i - 1].trim_end().len();
                format!("{}{}", &text[..start], &text[close_at + close.len()..])
            }
        });
    }
    let Some(v) = value else { return Some(text.to_string()) };
    // Chưa có: thêm thuộc tính vào rdf:Description đầu tiên (kèm khai báo namespace nếu thiếu).
    let d = find_name(text, "rdf:Description", |r| r.starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>'))?;
    let at = d + "rdf:Description".len();
    let ns = if text.contains("xmlns:xmp=") { String::new() } else { format!(" xmlns:xmp=\"{XMP_NS}\"") };
    Some(format!("{}{ns} {name}=\"{v}\"{}", &text[..at], &text[at..]))
}

/// Gói XMP mới chỉ chứa sao/nhãn.
fn new_packet(lib: &LibraryMeta) -> String {
    let label = lib.label.map(|l| format!(" xmp:Label=\"{}\"", crate::exif::label_name(l))).unwrap_or_default();
    format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"{}\">\n \
         <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  \
         <rdf:Description rdf:about=\"\" xmlns:xmp=\"{XMP_NS}\" xmp:Rating=\"{}\"{label}/>\n \
         </rdf:RDF>\n</x:xmpmeta>\n",
        crate::exif::SOFTWARE,
        crate::exif::xmp_rating(lib),
    )
}

/// Nội dung XMP mới: `existing` đã đặt sao/nhãn theo `lib`, hoặc gói mới nếu chưa có file.
fn updated_xmp(existing: Option<&str>, lib: &LibraryMeta) -> Option<String> {
    let Some(text) = existing else { return Some(new_packet(lib)) };
    let rating = crate::exif::xmp_rating(lib).to_string();
    let t = set_property(text, "xmp:Rating", Some(&rating))?;
    set_property(&t, "xmp:Label", lib.label.map(crate::exif::label_name))
}

/// Ghi sao/nhãn ra file XMP đi kèm `raw` (xem đầu module). Không tạo file mới cho ảnh không có
/// sao, nhãn hay cờ loại.
pub fn write_library_meta(raw: &Path, lib: &LibraryMeta) -> std::io::Result<()> {
    let existing = sidecar_candidates(raw).into_iter().find(|p| p.is_file());
    let blank = xmp_rating_is_blank(lib);
    let (path, text) = match existing {
        Some(p) => {
            let text = std::fs::read_to_string(&p)?;
            (p, Some(text))
        }
        None if blank => return Ok(()),
        None => (raw.with_extension("xmp"), None),
    };
    let out = updated_xmp(text.as_deref(), lib).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{} không có rdf:Description", path.display()))
    })?;
    if Some(&out) == text.as_ref() {
        return Ok(());
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, out)?;
    std::fs::rename(&tmp, &path)
}

fn xmp_rating_is_blank(lib: &LibraryMeta) -> bool {
    crate::exif::xmp_rating(lib) == 0 && lib.label.is_none()
}

/// Thông tin thư viện thật sự dùng: của Rawka nếu người dùng đã đặt, ngược lại sao/nhãn có sẵn.
pub fn effective(raw: &Path, own: LibraryMeta) -> LibraryMeta {
    // Bản sao ảo: chỉ có sao/nhãn đặt trong Rawka.
    if own.manual || own != LibraryMeta::default() || crate::vcopy::is_virtual(raw) {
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
    fn update_existing_xmp_keeps_everything_else() {
        let lr = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF><rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:MicrosoftPhoto="http://ns.microsoft.com/photo/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   MicrosoftPhoto:Rating="50" xmp:Rating="3" xmp:Label="Red" crs:Exposure2012="+0.50"/></rdf:RDF></x:xmpmeta>"#;
        let lib = LibraryMeta { rating: 5, label: Some(ColorLabel::Blue), ..Default::default() };
        let out = updated_xmp(Some(lr), &lib).unwrap();
        assert_eq!(parse_xmp(&out), (Some(5), Some(ColorLabel::Blue)));
        assert!(out.contains(r#"MicrosoftPhoto:Rating="50""#) && out.contains(r#"crs:Exposure2012="+0.50""#));
        // Bỏ nhãn, loại ảnh.
        let lib = LibraryMeta { flag: Some(Flag::Reject), ..Default::default() };
        let out = updated_xmp(Some(&out), &lib).unwrap();
        assert_eq!(parse_xmp(&out), (Some(-1), None));
        assert!(!out.contains("xmp:Label"));
        // Chỉ khác: bỏ ` xmp:Label="Red"`, "3" thành "-1".
        assert_eq!(out.len(), lr.len() - r#" xmp:Label="Red""#.len() + 1);

        // Dạng phần tử, và file chưa có thuộc tính xmp nào (darktable cũ).
        let el = "<rdf:Description><xmp:Rating>1</xmp:Rating><xmp:Label>Green</xmp:Label></rdf:Description>";
        let out = updated_xmp(Some(el), &LibraryMeta { rating: 2, ..Default::default() }).unwrap();
        assert_eq!(out, "<rdf:Description><xmp:Rating>2</xmp:Rating></rdf:Description>");
        let dt =
            r#"<rdf:Description rdf:about="" xmlns:darktable="http://darktable.sf.net/" darktable:xmp_version="5"/>"#;
        let out = updated_xmp(Some(dt), &LibraryMeta { rating: 4, ..Default::default() }).unwrap();
        assert_eq!(parse_xmp(&out), (Some(4), None));
        assert!(out.contains("xmlns:xmp=") && out.contains("darktable:xmp_version"));
        assert!(updated_xmp(Some("không phải xmp"), &LibraryMeta { rating: 1, ..Default::default() }).is_none());
    }

    #[test]
    fn write_creates_and_updates_sidecar_files() {
        let dir = std::env::temp_dir().join(format!("rawka-xmpw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("A.NEF"), dir.join("B.CR2"));
        // Không sao/nhãn: không tạo file.
        write_library_meta(&a, &LibraryMeta::default()).unwrap();
        assert!(!dir.join("A.xmp").exists());
        write_library_meta(&a, &LibraryMeta { rating: 3, label: Some(ColorLabel::Yellow), ..Default::default() })
            .unwrap();
        let ext = external_meta(&a).unwrap();
        assert_eq!((ext.rating, ext.label), (3, Some(ColorLabel::Yellow)));
        // File kiểu darktable (B.CR2.xmp) có sẵn: sửa file đó, không tạo B.xmp.
        std::fs::write(dir.join("B.CR2.xmp"), r#"<rdf:Description xmp:Rating="1"/>"#).unwrap();
        write_library_meta(&b, &LibraryMeta { rating: 0, ..Default::default() }).unwrap();
        assert!(!dir.join("B.xmp").exists());
        assert_eq!(std::fs::read_to_string(dir.join("B.CR2.xmp")).unwrap(), r#"<rdf:Description xmp:Rating="0"/>"#);
        std::fs::remove_dir_all(&dir).ok();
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

    #[test]
    fn keywords_roundtrip_in_xmp() {
        let lr = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
 <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="3">
  <dc:subject><rdf:Bag><rdf:li>Hà Nội</rdf:li><rdf:li>đám cưới &amp; tiệc</rdf:li></rdf:Bag></dc:subject>
 </rdf:Description></rdf:RDF></x:xmpmeta>"#;
        assert_eq!(parse_keywords(lr), vec!["Hà Nội", "đám cưới & tiệc"]);
        let kw = vec!["phố".to_string(), "a<b".to_string()];
        let out = set_keywords(lr, &kw).unwrap();
        assert_eq!(parse_keywords(&out), kw);
        assert!(out.contains("xmp:Rating=\"3\""));
        // Gói mới (rdf:Description tự đóng) nhận thêm dc:subject và khai báo namespace.
        let fresh = new_packet(&LibraryMeta { rating: 2, ..Default::default() });
        let out = set_keywords(&fresh, &kw).unwrap();
        assert_eq!(parse_keywords(&out), kw);
        assert!(out.contains("xmlns:dc="));
        assert_eq!(parse_xmp(&out).0, Some(2));
        // Bỏ hết từ khoá.
        assert!(parse_keywords(&set_keywords(&out, &[]).unwrap()).is_empty());
    }
}
