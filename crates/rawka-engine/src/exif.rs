//! Siêu dữ liệu cho file xuất: EXIF (máy, ống kính, thông số chụp, ngày chụp) và gói XMP
//! (sao, nhãn màu), để phần mềm khác (trình xem ảnh, Lightroom, web) đọc được.
//!
//! EXIF được dựng thành một khối TIFF little-endian nhỏ: IFD0 (Make, Model, Orientation, Software,
//! DateTime) trỏ tới Exif IFD (thời gian phơi sáng, khẩu độ, ISO, ngày chụp, tiêu cự, ống kính,
//! không gian màu). Ảnh xuất đã xoay sẵn nên Orientation luôn là 1.

use crate::params::{ColorLabel, Flag, LibraryMeta};

/// Thông tin chụp ghi vào file xuất.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PhotoMeta {
    pub make: String,
    pub model: String,
    pub lens: String,
    pub iso: f32,
    pub shutter_s: f32,
    pub aperture: f32,
    pub focal_mm: f32,
    /// "YYYY:MM:DD HH:MM:SS" (giờ địa phương), nếu biết.
    pub datetime: Option<String>,
    pub library: LibraryMeta,
}

/// Giá trị của một thẻ TIFF.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Ascii(String),
    Short(u16),
    Long(u32),
    Rational(u32, u32),
    /// Kiểu BYTE (1), vd. gói XMP trong TIFF (thẻ 700).
    Bytes(Vec<u8>),
    /// Kiểu UNDEFINED (7), vd. ExifVersion.
    Undefined(Vec<u8>),
    Shorts(Vec<u16>),
    Longs(Vec<u32>),
    Rationals(Vec<(u32, u32)>),
    /// Kiểu SRATIONAL (10), vd. ColorMatrix1 của DNG.
    SRationals(Vec<(i32, i32)>),
}

impl Val {
    fn kind(&self) -> u16 {
        match self {
            Val::Bytes(_) => 1,
            Val::Ascii(_) => 2,
            Val::Short(_) => 3,
            Val::Long(_) => 4,
            Val::Rational(..) | Val::Rationals(_) => 5,
            Val::Undefined(_) => 7,
            Val::Shorts(_) => 3,
            Val::Longs(_) => 4,
            Val::SRationals(_) => 10,
        }
    }

    fn payload(&self) -> (u32, Vec<u8>) {
        match self {
            Val::Ascii(s) => {
                let mut b: Vec<u8> = s.bytes().filter(|c| *c != 0).collect();
                b.push(0);
                (b.len() as u32, b)
            }
            Val::Short(v) => (1, v.to_le_bytes().to_vec()),
            Val::Long(v) => (1, v.to_le_bytes().to_vec()),
            Val::Rational(n, d) => (1, [n.to_le_bytes(), d.to_le_bytes()].concat()),
            Val::Bytes(b) | Val::Undefined(b) => (b.len() as u32, b.clone()),
            Val::Shorts(v) => (v.len() as u32, v.iter().flat_map(|x| x.to_le_bytes()).collect()),
            Val::Longs(v) => (v.len() as u32, v.iter().flat_map(|x| x.to_le_bytes()).collect()),
            Val::Rationals(v) => {
                (v.len() as u32, v.iter().flat_map(|(n, d)| [n.to_le_bytes(), d.to_le_bytes()].concat()).collect())
            }
            Val::SRationals(v) => {
                (v.len() as u32, v.iter().flat_map(|(n, d)| [n.to_le_bytes(), d.to_le_bytes()].concat()).collect())
            }
        }
    }
}

/// Số byte của một IFD (kể cả vùng dữ liệu ngoài theo sau nó).
pub fn ifd_size(entries: &[(u16, Val)]) -> u32 {
    let data: u32 = entries
        .iter()
        .map(|(_, v)| {
            let n = v.payload().1.len() as u32;
            if n > 4 {
                n + n % 2
            } else {
                0
            }
        })
        .sum();
    2 + 12 * entries.len() as u32 + 4 + data
}

/// Dựng IFD đặt ở vị trí `at` (tính từ đầu luồng TIFF): bảng thẻ (đã sắp tăng dần), rồi vùng dữ
/// liệu của các giá trị dài hơn 4 byte. `next` = vị trí IFD kế tiếp (0 = hết).
pub fn write_ifd(entries: &[(u16, Val)], at: u32, next: u32) -> Vec<u8> {
    let mut sorted: Vec<&(u16, Val)> = entries.iter().collect();
    sorted.sort_by_key(|(t, _)| *t);
    let mut table = Vec::with_capacity(2 + 12 * sorted.len() + 4);
    let mut data = Vec::new();
    let data_start = at + 2 + 12 * sorted.len() as u32 + 4;
    table.extend_from_slice(&(sorted.len() as u16).to_le_bytes());
    for (tag, v) in sorted {
        let (count, bytes) = v.payload();
        table.extend_from_slice(&tag.to_le_bytes());
        table.extend_from_slice(&v.kind().to_le_bytes());
        table.extend_from_slice(&count.to_le_bytes());
        if bytes.len() <= 4 {
            let mut cell = [0u8; 4];
            cell[..bytes.len()].copy_from_slice(&bytes);
            table.extend_from_slice(&cell);
        } else {
            table.extend_from_slice(&(data_start + data.len() as u32).to_le_bytes());
            data.extend_from_slice(&bytes);
            if data.len() % 2 == 1 {
                data.push(0);
            }
        }
    }
    table.extend_from_slice(&next.to_le_bytes());
    table.extend_from_slice(&data);
    table
}

/// Phân số gần đúng cho số thực dương (mẫu cố định, rút gọn).
fn rational(v: f32, den: u32) -> Val {
    let n = (v.max(0.0) as f64 * den as f64).round() as u64;
    let g = gcd(n, den as u64).max(1);
    Val::Rational((n / g).min(u32::MAX as u64) as u32, (den as u64 / g) as u32)
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// Thời gian phơi sáng: 1/x cho tốc độ nhanh (như máy ảnh ghi), phân số thập phân cho phơi lâu.
fn exposure_time(s: f32) -> Val {
    if s > 0.0 && s < 1.0 {
        Val::Rational(1, (1.0 / s).round() as u32)
    } else {
        rational(s, 10)
    }
}

pub const SOFTWARE: &str = concat!("Rawka ", env!("CARGO_PKG_VERSION"));

/// Các thẻ IFD0 (trừ con trỏ Exif IFD) cho file xuất.
pub fn ifd0_entries(m: &PhotoMeta) -> Vec<(u16, Val)> {
    let mut e = Vec::new();
    if !m.make.is_empty() {
        e.push((0x010F, Val::Ascii(m.make.clone())));
    }
    if !m.model.is_empty() {
        e.push((0x0110, Val::Ascii(m.model.clone())));
    }
    e.push((0x0112, Val::Short(1)));
    e.push((0x0131, Val::Ascii(SOFTWARE.into())));
    if let Some(d) = &m.datetime {
        e.push((0x0132, Val::Ascii(d.clone())));
    }
    e
}

/// Các thẻ của Exif IFD. `srgb`: ảnh xuất ở sRGB (ColorSpace = 1, ngược lại 0xFFFF "chưa hiệu
/// chuẩn", không gian thật nằm trong hồ sơ ICC nhúng).
pub fn exif_entries(m: &PhotoMeta, srgb: bool) -> Vec<(u16, Val)> {
    let mut e = vec![(0x9000, Val::Undefined(b"0232".to_vec()))];
    if m.shutter_s > 0.0 {
        e.push((0x829A, exposure_time(m.shutter_s)));
    }
    if m.aperture > 0.0 {
        e.push((0x829D, rational(m.aperture, 10)));
    }
    if m.iso > 0.0 {
        e.push((0x8827, Val::Short(m.iso.round().min(65535.0) as u16)));
    }
    if let Some(d) = &m.datetime {
        e.push((0x9003, Val::Ascii(d.clone())));
        e.push((0x9004, Val::Ascii(d.clone())));
    }
    if m.focal_mm > 0.0 {
        e.push((0x920A, rational(m.focal_mm, 10)));
    }
    e.push((0xA001, Val::Short(if srgb { 1 } else { 0xFFFF })));
    if !m.lens.is_empty() {
        e.push((0xA434, Val::Ascii(m.lens.clone())));
    }
    e
}

/// Khối TIFF chứa EXIF (cho APP1 của JPEG, sau tiền tố "Exif\0\0").
pub fn exif_tiff(m: &PhotoMeta, srgb: bool) -> Vec<u8> {
    let mut ifd0 = ifd0_entries(m);
    ifd0.push((0x8769, Val::Long(0)));
    let exif = exif_entries(m, srgb);
    let ifd0_at = 8;
    let exif_at = ifd0_at + ifd_size(&ifd0);
    ifd0.last_mut().unwrap().1 = Val::Long(exif_at);
    let mut out = vec![b'I', b'I', 42, 0];
    out.extend_from_slice(&ifd0_at.to_le_bytes());
    out.extend(write_ifd(&ifd0, ifd0_at, 0));
    out.extend(write_ifd(&exif, exif_at, 0));
    out
}

/// Nội dung APP1 EXIF của JPEG.
pub fn jpeg_exif_segment(m: &PhotoMeta, srgb: bool) -> Vec<u8> {
    let mut v = b"Exif\0\0".to_vec();
    v.extend(exif_tiff(m, srgb));
    v
}

pub fn label_name(l: ColorLabel) -> &'static str {
    match l {
        ColorLabel::Red => "Red",
        ColorLabel::Yellow => "Yellow",
        ColorLabel::Green => "Green",
        ColorLabel::Blue => "Blue",
        ColorLabel::Purple => "Purple",
    }
}

/// Số sao theo quy ước XMP: -1 = bị loại.
pub fn xmp_rating(lib: &LibraryMeta) -> i32 {
    if lib.flag == Some(Flag::Reject) {
        -1
    } else {
        lib.rating as i32
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Gói XMP của file xuất: sao, nhãn màu, phần mềm, ngày chụp.
pub fn xmp_packet(m: &PhotoMeta) -> String {
    let mut attrs = format!(" xmp:CreatorTool=\"{}\"", xml_escape(SOFTWARE));
    attrs += &format!(" xmp:Rating=\"{}\"", xmp_rating(&m.library));
    if let Some(l) = m.library.label {
        attrs += &format!(" xmp:Label=\"{}\"", label_name(l));
    }
    if let Some(d) = &m.datetime {
        // EXIF "YYYY:MM:DD HH:MM:SS" -> ISO 8601 "YYYY-MM-DDTHH:MM:SS".
        if d.len() == 19 {
            let iso = format!("{}-{}-{}T{}", &d[0..4], &d[5..7], &d[8..10], &d[11..]);
            attrs += &format!(" xmp:CreateDate=\"{iso}\"");
        }
    }
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n \
         <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  \
         <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"{attrs}/>\n \
         </rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>"
    )
}

/// Nội dung APP1 XMP của JPEG.
pub fn jpeg_xmp_segment(m: &PhotoMeta) -> Vec<u8> {
    let mut v = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    v.extend_from_slice(xmp_packet(m).as_bytes());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PhotoMeta {
        PhotoMeta {
            make: "Canon".into(),
            model: "EOS R6".into(),
            lens: "RF24-105mm F4 L IS USM".into(),
            iso: 400.0,
            shutter_s: 1.0 / 250.0,
            aperture: 5.6,
            focal_mm: 50.0,
            datetime: Some("2024:05:17 14:03:21".into()),
            library: LibraryMeta { rating: 4, label: Some(ColorLabel::Green), ..Default::default() },
        }
    }

    fn u16le(b: &[u8], i: usize) -> u16 {
        u16::from_le_bytes([b[i], b[i + 1]])
    }
    fn u32le(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
    }

    /// Đọc một IFD: thẻ -> (kiểu, số phần tử, ô giá trị hoặc offset).
    fn read_ifd(b: &[u8], at: usize) -> std::collections::BTreeMap<u16, (u16, u32, u32)> {
        let n = u16le(b, at) as usize;
        let mut last = 0;
        (0..n)
            .map(|k| {
                let e = at + 2 + k * 12;
                let tag = u16le(b, e);
                assert!(tag > last, "thẻ phải tăng dần");
                last = tag;
                (tag, (u16le(b, e + 2), u32le(b, e + 4), u32le(b, e + 8)))
            })
            .collect()
    }

    fn ascii(b: &[u8], (_, n, off): (u16, u32, u32)) -> String {
        let s = if n <= 4 { &b[..0] } else { &b[off as usize..(off + n - 1) as usize] };
        String::from_utf8(s.to_vec()).unwrap()
    }

    #[test]
    fn exif_block_is_valid_tiff() {
        let b = exif_tiff(&sample(), true);
        assert_eq!(&b[..4], &[b'I', b'I', 42, 0]);
        let ifd0 = read_ifd(&b, u32le(&b, 4) as usize);
        assert_eq!(ascii(&b, ifd0[&0x010F]), "Canon");
        assert_eq!(ascii(&b, ifd0[&0x0110]), "EOS R6");
        assert_eq!(ascii(&b, ifd0[&0x0132]), "2024:05:17 14:03:21");
        assert_eq!(ifd0[&0x0112], (3, 1, 1));
        let exif = read_ifd(&b, ifd0[&0x8769].2 as usize);
        assert_eq!(exif[&0x9000].0, 7);
        let (_, _, off) = exif[&0x829A];
        assert_eq!((u32le(&b, off as usize), u32le(&b, off as usize + 4)), (1, 250));
        let (_, _, off) = exif[&0x829D];
        assert_eq!((u32le(&b, off as usize), u32le(&b, off as usize + 4)), (28, 5));
        assert_eq!(exif[&0x8827].2, 400);
        assert_eq!(exif[&0xA001].2, 1);
        assert_eq!(ascii(&b, exif[&0xA434]), "RF24-105mm F4 L IS USM");
        // Mọi offset nằm trong khối.
        for (_, (_, n, off)) in ifd0.iter().chain(exif.iter()) {
            assert!(*n <= 4 || (*off as usize) < b.len());
        }
    }

    #[test]
    fn xmp_has_rating_label_and_reject() {
        let x = xmp_packet(&sample());
        assert!(x.contains("xmp:Rating=\"4\"") && x.contains("xmp:Label=\"Green\""), "{x}");
        assert!(x.contains("xmp:CreateDate=\"2024-05-17T14:03:21\""));
        let mut m = sample();
        m.library.flag = Some(Flag::Reject);
        assert!(xmp_packet(&m).contains("xmp:Rating=\"-1\""));
        // Đọc lại bằng chính bộ đọc XMP của thư viện.
        assert!(crate::xmp::parse_xmp(&x) == (Some(4), Some(ColorLabel::Green)));
    }

    #[test]
    fn long_exposure_and_missing_fields() {
        assert_eq!(exposure_time(2.5), Val::Rational(5, 2));
        assert_eq!(exposure_time(1.0 / 8000.0), Val::Rational(1, 8000));
        let b = exif_tiff(&PhotoMeta::default(), false);
        let ifd0 = read_ifd(&b, 8);
        assert!(!ifd0.contains_key(&0x010F) && !ifd0.contains_key(&0x0132));
        let exif = read_ifd(&b, ifd0[&0x8769].2 as usize);
        assert_eq!(exif[&0xA001].2, 0xFFFF);
        assert!(!exif.contains_key(&0x829A));
    }
}
