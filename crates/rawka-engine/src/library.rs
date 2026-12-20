//! Thư viện ảnh: quét thư mục, thumbnail từ ảnh JPEG nhúng trong RAW (có bộ đệm trên đĩa),
//! sao và nhãn màu (lưu trong sidecar, xem `params::LibraryMeta`).
//!
//! Thumbnail được tạo từ ảnh xem trước mà máy ảnh nhúng sẵn trong file RAW nên rất nhanh
//! (vài chục ms một ảnh, không giải mã dữ liệu cảm biến). File không có ảnh nhúng thì giải mã
//! nửa kích thước và develop với tham số mặc định. Thumbnail phản ánh xoay 90°, lật và cắt
//! trong sidecar; các chỉnh màu/tông chưa được áp (ảnh nhúng là JPEG của máy ảnh).

use crate::params::{self, ColorLabel, EditParams, Flag, Geometry, LibraryMeta};
use crate::{pipeline, EngineError, Result};
use image::{imageops, DynamicImage, RgbImage};
use rawka_sys::{DecodeOptions, EmbeddedPreview};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Đuôi file RAW được nhận (chữ thường). Giao diện có danh sách giống hệt (ui/main.js: RAW_EXTS).
pub const RAW_EXTENSIONS: &[&str] = &[
    "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef", "dng", "srw", "x3f", "3fr",
    "iiq", "mos", "erf", "kdc", "mrw", "rwl",
];

/// Cạnh dài mặc định của thumbnail (đủ nét cho ô lưới lớn nhất trên màn hình HiDPI).
pub const THUMB_EDGE: u32 = 512;
/// Tăng khi đổi cách tạo thumbnail để bộ đệm cũ tự hết hiệu lực.
const THUMB_FORMAT_VERSION: u32 = 1;
const THUMB_QUALITY: u8 = 84;

pub fn is_raw(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| RAW_EXTENSIONS.iter().any(|r| r.eq_ignore_ascii_case(e)))
}

#[derive(Debug, Clone, Serialize)]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
    /// Số file RAW trực tiếp trong thư mục (không tính thư mục con).
    pub photo_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct PhotoEntry {
    pub path: String,
    pub file_name: String,
    pub size: u64,
    /// Thời điểm sửa file, giây Unix.
    pub modified: i64,
    pub rating: u8,
    pub label: Option<ColorLabel>,
    pub flag: Option<Flag>,
    /// Tham số trong sidecar khác mặc định.
    pub edited: bool,
    /// Bản sao ảo (xem `vcopy`).
    pub virtual_copy: bool,
    /// Từ khoá (của Rawka, hoặc `dc:subject` trong file XMP đi kèm).
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FolderListing {
    pub path: String,
    pub parent: Option<String>,
    pub folders: Vec<FolderEntry>,
    pub photos: Vec<PhotoEntry>,
}

fn sort_key(name: &str) -> String {
    crate::vcopy::sort_key(name)
}

fn mtime_secs(md: &std::fs::Metadata) -> i64 {
    md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn count_raws(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().filter(|e| is_raw(&e.path()) && e.file_type().is_ok_and(|t| !t.is_dir())).count())
        .unwrap_or(0)
}

/// Liệt kê thư mục con (bỏ thư mục ẩn) và file RAW của một thư mục, kèm sao/nhãn từ sidecar.
pub fn scan_folder(dir: &Path) -> Result<FolderListing> {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    let mut names = HashSet::new();
    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        names.insert(name.clone());
        let path = entry.path();
        // metadata() đi theo liên kết tượng trưng.
        let Ok(md) = std::fs::metadata(&path) else { continue };
        if md.is_dir() {
            folders.push((name, path));
        } else if md.is_file() && is_raw(&path) {
            files.push((name, path, md));
        }
    }
    // Bản sao ảo: kích thước, thời điểm sửa theo file RAW gốc.
    let raw_names: HashSet<String> = files.iter().map(|(n, _, _)| n.clone()).collect();
    let originals: HashMap<PathBuf, std::fs::Metadata> =
        files.iter().map(|(_, p, md)| (p.clone(), md.clone())).collect();
    for (id, master) in crate::vcopy::copies_in(dir, &names, &raw_names) {
        if let Some(md) = originals.get(&master) {
            let name = id.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            files.push((name, id, md.clone()));
        }
    }
    let mut folders: Vec<FolderEntry> = folders
        .into_par_iter()
        .map(|(name, path)| FolderEntry {
            photo_count: count_raws(&path),
            name,
            path: path.to_string_lossy().into_owned(),
        })
        .collect();
    folders.sort_by_cached_key(|f| sort_key(&f.name));

    let mut photos: Vec<PhotoEntry> = files
        .into_par_iter()
        .map(|(file_name, path, md)| {
            let (lib, edited, kw) = match params::load_listing(&path) {
                Some((lib, p, kw)) => (lib, !p.is_unedited(), kw),
                None => (LibraryMeta::default(), false, None),
            };
            let lib = crate::xmp::effective(&path, lib);
            let keywords = crate::xmp::effective_keywords(&path, kw);
            PhotoEntry {
                keywords,
                path: path.to_string_lossy().into_owned(),
                file_name,
                size: md.len(),
                modified: mtime_secs(&md),
                rating: lib.rating,
                label: lib.label,
                flag: lib.flag,
                edited,
                virtual_copy: crate::vcopy::is_virtual(&path),
            }
        })
        .collect();
    photos.sort_by_cached_key(|p| sort_key(&p.file_name));

    Ok(FolderListing {
        path: dir.to_string_lossy().into_owned(),
        parent: dir.parent().map(|p| p.to_string_lossy().into_owned()).filter(|p| !p.is_empty()),
        folders,
        photos,
    })
}

/// Thay đổi sao / nhãn / cờ cho nhiều ảnh. `None` = giữ nguyên; `Some(None)` = bỏ nhãn/cờ.
#[derive(Debug, Clone, Copy, Default)]
pub struct MetaChange {
    pub rating: Option<u8>,
    pub label: Option<Option<ColorLabel>>,
    pub flag: Option<Option<Flag>>,
    /// Ghi cả ra file XMP đi kèm cho phần mềm khác (xem `xmp::write_library_meta`).
    pub write_xmp: bool,
}

/// Cập nhật sao, nhãn màu, cờ cho nhiều ảnh (giữ phần không đổi, kể cả giá trị lấy từ XMP lúc
/// trước). Trả về (đường dẫn, lỗi) của các file không ghi được.
pub fn set_library_meta(paths: &[PathBuf], change: MetaChange) -> Vec<(String, String)> {
    paths
        .par_iter()
        .filter_map(|p| {
            let res = (|| {
                if !crate::vcopy::raw_file(p).is_file() {
                    return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "không thấy file"));
                }
                // Bắt đầu từ giá trị đang hiển thị (có thể lấy từ XMP), để đổi sao không làm mất
                // nhãn có sẵn.
                let mut lib = crate::xmp::effective(p, params::load_library_meta(p));
                if let Some(r) = change.rating {
                    lib.rating = r.min(5);
                }
                if let Some(l) = change.label {
                    lib.label = l;
                }
                if let Some(f) = change.flag {
                    lib.flag = f;
                }
                lib.manual = true;
                params::save_library_meta(p, lib)?;
                // Bản sao ảo không có file .xmp riêng (phần mềm khác không biết tới nó).
                if change.write_xmp && !crate::vcopy::is_virtual(p) {
                    crate::xmp::write_library_meta(p, &lib)
                        .map_err(|e| std::io::Error::new(e.kind(), format!("ghi XMP: {e}")))?;
                }
                Ok(())
            })();
            res.err().map(|e| (p.to_string_lossy().into_owned(), e.to_string()))
        })
        .collect()
}

/// Thêm/bớt từ khoá cho nhiều ảnh (so khớp không phân biệt hoa thường). Trả về (đường dẫn, lỗi)
/// của các file không ghi được.
pub fn set_keywords(paths: &[PathBuf], add: &[String], remove: &[String], write_xmp: bool) -> Vec<(String, String)> {
    let add = params::clean_keywords(add);
    let remove: Vec<String> = params::clean_keywords(remove).into_iter().map(|k| k.to_lowercase()).collect();
    paths
        .par_iter()
        .filter_map(|p| {
            let res = (|| {
                if !crate::vcopy::raw_file(p).is_file() {
                    return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "không thấy file"));
                }
                let own = params::load_listing(p).and_then(|l| l.2);
                let mut kw = crate::xmp::effective_keywords(p, own);
                kw.retain(|k| !remove.contains(&k.to_lowercase()));
                kw.extend(add.iter().cloned());
                let kw = params::clean_keywords(kw);
                params::save_keywords(p, kw.clone())?;
                if write_xmp && !crate::vcopy::is_virtual(p) {
                    crate::xmp::write_keywords(p, &kw)
                        .map_err(|e| std::io::Error::new(e.kind(), format!("ghi XMP: {e}")))?;
                }
                Ok(())
            })();
            res.err().map(|e| (p.to_string_lossy().into_owned(), e.to_string()))
        })
        .collect()
}

/// Thông tin chụp tóm tắt để lọc theo EXIF.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ExifSummary {
    pub path: String,
    pub camera: String,
    pub lens: String,
    pub iso: f32,
    pub aperture: f32,
    pub focal_mm: f32,
    pub shutter_s: f32,
    /// Giây Unix, 0 nếu không rõ.
    pub taken_at: i64,
}

/// Tên máy hiển thị (giống catalog): "Hãng Đời máy" gọn.
pub fn camera_name(make: &str, model: &str) -> String {
    if model.is_empty() {
        make.to_string()
    } else {
        crate::dcp::camera_key(make, model)
    }
}

/// Đọc thông tin chụp của nhiều ảnh (song song, chỉ đọc phần đầu file).
pub fn read_exif(paths: &[PathBuf]) -> Vec<ExifSummary> {
    paths
        .par_iter()
        .map(|p| {
            let info = crate::vcopy::raw_file(p).to_str().and_then(|s| rawka_sys::read_info(s).ok());
            match info {
                Some(i) => ExifSummary {
                    path: p.to_string_lossy().into_owned(),
                    camera: camera_name(&i.make, &i.model),
                    lens: i.lens,
                    iso: i.iso,
                    aperture: i.aperture,
                    focal_mm: i.focal_mm,
                    shutter_s: i.shutter_s,
                    taken_at: i.timestamp,
                },
                None => ExifSummary { path: p.to_string_lossy().into_owned(), ..Default::default() },
            }
        })
        .collect()
}

/// Thông tin chụp đọc cùng lúc với thumbnail.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PhotoInfo {
    pub make: String,
    pub model: String,
    pub lens: String,
    pub iso: f32,
    pub shutter_s: f32,
    pub aperture: f32,
    pub focal_mm: f32,
    /// Thời điểm chụp, giây Unix (0 nếu không rõ).
    pub timestamp: i64,
    pub width: u32,
    pub height: u32,
}

pub struct Thumbnail {
    pub info: PhotoInfo,
    /// JPEG sRGB.
    pub jpeg: Vec<u8>,
}

/// FNV-1a 64-bit: ổn định giữa các phiên bản Rust (khác `DefaultHasher`), đủ cho khoá bộ đệm.
fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for b in *part {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Bộ đệm thumbnail trên đĩa: `<khoá>.jpg` + `<khoá>.json` (thông tin chụp).
/// Khoá gồm đường dẫn, kích thước và thời điểm sửa file RAW nên file đổi thì tự tạo lại.
pub struct ThumbCache {
    dir: PathBuf,
}

impl ThumbCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        ThumbCache { dir: dir.into() }
    }

    fn key(raw: &Path, md: &std::fs::Metadata, edge: u32) -> String {
        let mtime =
            md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
        let h = fnv1a(&[
            raw.as_os_str().to_string_lossy().as_bytes(),
            &md.len().to_le_bytes(),
            &mtime.to_le_bytes(),
            &edge.to_le_bytes(),
            &THUMB_FORMAT_VERSION.to_le_bytes(),
        ]);
        format!("{h:016x}")
    }

    /// Thumbnail của ảnh gốc (đã xoay theo hướng máy), chưa áp hình học trong sidecar.
    pub fn base(&self, raw: &Path, edge: u32) -> Result<Thumbnail> {
        self.base_keyed(raw, edge).map(|(t, _)| t)
    }

    /// Như `base`, trả kèm khoá bộ đệm của ảnh gốc.
    fn base_keyed(&self, raw: &Path, edge: u32) -> Result<(Thumbnail, String)> {
        // Bản sao ảo dùng chung thumbnail gốc với file RAW của nó.
        let raw = &*crate::vcopy::raw_file(raw);
        let md = std::fs::metadata(raw)?;
        let key = Self::key(raw, &md, edge);
        let (jpg, json) = (self.dir.join(format!("{key}.jpg")), self.dir.join(format!("{key}.json")));
        if let (Ok(jpeg), Ok(text)) = (std::fs::read(&jpg), std::fs::read_to_string(&json)) {
            if let Ok(info) = serde_json::from_str(&text) {
                return Ok((Thumbnail { info, jpeg }, key));
            }
        }
        let t = make_thumbnail(raw, edge)?;
        // Bộ đệm chỉ là tối ưu: lỗi ghi (ổ đầy, không có quyền) không làm hỏng kết quả.
        if std::fs::create_dir_all(&self.dir).is_ok() {
            let ok = write_atomic(&jpg, &t.jpeg).is_ok();
            if ok {
                if let Ok(text) = serde_json::to_string(&t.info) {
                    let _ = write_atomic(&json, text.as_bytes());
                }
            }
        }
        Ok((t, key))
    }

    /// Đường dẫn bản thumbnail áp đủ chỉnh sửa cho tham số `p`, hoặc `None` nếu `p` không có
    /// chỉnh màu (khi đó dùng thumbnail ảnh nhúng + hình học là đủ).
    fn edited_path(&self, key: &str, p: &EditParams) -> Option<PathBuf> {
        let p = p.sanitized();
        if (EditParams { geometry: Geometry::default(), ..p.clone() }).is_unedited() {
            return None;
        }
        let h = fnv1a(&[serde_json::to_string(&p).unwrap_or_default().as_bytes()]);
        Some(self.dir.join(format!("{key}-e{h:016x}.jpg")))
    }

    /// Lưu thumbnail áp đủ chỉnh sửa (từ ảnh xem trước đã kết xuất, RGBA) cho tham số `p`.
    pub fn store_edited(&self, raw: &Path, edge: u32, p: &EditParams, w: u32, h: u32, rgba: &[u8]) -> Result<()> {
        let raw = &*crate::vcopy::raw_file(raw);
        let md = std::fs::metadata(raw)?;
        let key = Self::key(raw, &md, edge);
        let Some(path) = self.edited_path(&key, p) else { return Ok(()) };
        let rgb: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|px| [px[0], px[1], px[2]]).collect();
        let img = RgbImage::from_raw(w, h, rgb).ok_or_else(|| EngineError::Invalid("kích thước ảnh sai".into()))?;
        std::fs::create_dir_all(&self.dir)?;
        write_atomic(&path, &encode_jpeg(&fit(img, edge))?)?;
        Ok(())
    }

    /// Tạo bản thumbnail áp đủ chỉnh sửa bằng cách giải mã và kết xuất ảnh (chậm: ~1 s). Dùng
    /// cho ảnh được chỉnh mà chưa mở trong Develop (áp preset hàng loạt, sidecar từ máy khác).
    pub fn render_edited(&self, raw: &Path, edge: u32) -> Result<()> {
        // Mỗi lần một ảnh: mỗi lần kết xuất giữ cả ảnh gốc dạng float trong bộ nhớ.
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _g = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let p = params::load_summary(raw).map(|(_, p)| p).unwrap_or_default();
        let mut engine = crate::Engine::new(false);
        engine.open(raw)?;
        let f = engine.render_preview(&p)?;
        self.store_edited(raw, edge, &p, f.width, f.height, f.rgba())
    }

    /// Thumbnail để hiển thị. Trả kèm `true` nếu ảnh có chỉnh màu mà chưa có bản áp chỉnh sửa
    /// (khi đó trả bản ảnh nhúng + hình học; gọi `render_edited` ở nền rồi lấy lại).
    ///
    /// Ảnh không chỉnh màu: áp xoay 90°, lật và cắt trong sidecar lên ảnh nhúng. Bản này cũng
    /// được lưu đệm (`<khoá>-g<băm hình học>.jpg`), để cuộn lưới thư viện không phải giải mã rồi
    /// mã hoá lại JPEG mỗi lần.
    pub fn get_full(&self, raw: &Path, edge: u32) -> Result<(Thumbnail, bool)> {
        let (t, key) = self.base_keyed(raw, edge)?;
        let p = params::load_summary(raw).map(|(_, p)| p).unwrap_or_default();
        let mut stale = false;
        if let Some(ep) = self.edited_path(&key, &p) {
            if let Ok(jpeg) = std::fs::read(&ep) {
                return Ok((Thumbnail { info: t.info, jpeg }, false));
            }
            stale = true;
        }
        self.with_geometry(t, &key, &p.geometry).map(|t| (t, stale))
    }

    /// Như `get_full`, bỏ cờ.
    pub fn get(&self, raw: &Path, edge: u32) -> Result<Thumbnail> {
        self.get_full(raw, edge).map(|(t, _)| t)
    }

    fn with_geometry(&self, t: Thumbnail, key: &str, geometry: &Geometry) -> Result<Thumbnail> {
        let geometry = *geometry;
        // Thumbnail bỏ qua góc thẳng ảnh (xem apply_geometry).
        let g = Geometry { angle: 0.0, ..geometry }.sanitized();
        if g.is_identity() {
            return Ok(t);
        }
        let gkey = fnv1a(&[serde_json::to_string(&g).unwrap_or_default().as_bytes()]);
        let path = self.dir.join(format!("{key}-g{gkey:016x}.jpg"));
        if let Ok(jpeg) = std::fs::read(&path) {
            return Ok(Thumbnail { info: t.info, jpeg });
        }
        let img = image::load_from_memory_with_format(&t.jpeg, image::ImageFormat::Jpeg)?.to_rgb8();
        let jpeg = encode_jpeg(&apply_geometry(img, &g))?;
        // Ảnh gốc đã được ghi vào bộ đệm ở base_keyed nên thư mục đã có; lỗi ghi thì bỏ qua.
        let _ = write_atomic(&path, &jpeg);
        Ok(Thumbnail { info: t.info, jpeg })
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

fn encode_jpeg(img: &RgbImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, THUMB_QUALITY);
    img.write_with_encoder(enc)?;
    Ok(out)
}

/// Thu nhỏ để cạnh dài <= edge (không phóng to).
fn fit(img: RgbImage, edge: u32) -> RgbImage {
    let (w, h) = img.dimensions();
    let long = w.max(h);
    if long <= edge || long == 0 {
        return img;
    }
    let s = edge as f64 / long as f64;
    let (nw, nh) = (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1));
    imageops::resize(&img, nw, nh, imageops::FilterType::Triangle)
}

/// Xoay theo hướng máy (quy ước `flip` của LibRaw).
fn orient(img: RgbImage, flip: i32) -> RgbImage {
    match flip {
        3 => imageops::rotate180(&img),
        5 => imageops::rotate270(&img),
        6 => imageops::rotate90(&img),
        _ => img,
    }
}

/// Áp hình học của sidecar (bỏ qua góc thẳng ảnh): xoay 90° theo chiều kim đồng hồ, lật ngang, cắt.
pub fn apply_geometry(img: RgbImage, g: &Geometry) -> RgbImage {
    let g = g.sanitized();
    let mut img = match g.rotate90 % 4 {
        1 => imageops::rotate90(&img),
        2 => imageops::rotate180(&img),
        3 => imageops::rotate270(&img),
        _ => img,
    };
    if g.flip_h {
        imageops::flip_horizontal_in_place(&mut img);
    }
    let (w, h) = img.dimensions();
    let c = g.crop;
    let x = ((c.x as f64 * w as f64).round() as u32).min(w.saturating_sub(1));
    let y = ((c.y as f64 * h as f64).round() as u32).min(h.saturating_sub(1));
    let cw = ((c.w as f64 * w as f64).round() as u32).clamp(1, w - x);
    let ch = ((c.h as f64 * h as f64).round() as u32).clamp(1, h - y);
    if (x, y, cw, ch) == (0, 0, w, h) {
        return img;
    }
    imageops::crop_imm(&img, x, y, cw, ch).to_image()
}

/// Tạo thumbnail từ ảnh nhúng; không có thì giải mã nửa kích thước.
pub fn make_thumbnail(raw: &Path, edge: u32) -> Result<Thumbnail> {
    let raw = &*crate::vcopy::raw_file(raw);
    let path = raw.to_str().ok_or_else(|| EngineError::Invalid("đường dẫn không phải UTF-8".into()))?;
    let (ti, preview) = rawka_sys::read_thumbnail(path, edge)?;
    let info = PhotoInfo {
        make: ti.make,
        model: ti.model,
        lens: ti.lens,
        iso: ti.iso,
        shutter_s: ti.shutter_s,
        aperture: ti.aperture,
        focal_mm: ti.focal_mm,
        timestamp: ti.timestamp,
        width: ti.width,
        height: ti.height,
    };
    let embedded = match preview {
        Some(EmbeddedPreview::Jpeg(bytes)) => {
            image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok().map(|i| i.to_rgb8())
        }
        Some(EmbeddedPreview::Pixels { width, height, channels: 3, data }) => {
            RgbImage::from_raw(width, height, data[..width as usize * height as usize * 3].to_vec())
        }
        Some(EmbeddedPreview::Pixels { width, height, data, .. }) => {
            image::GrayImage::from_raw(width, height, data[..width as usize * height as usize].to_vec())
                .map(|g| DynamicImage::ImageLuma8(g).to_rgb8())
        }
        None => None,
    };
    // Ảnh nhúng quá nhỏ (vài máy cũ chỉ có 160×120) thì giải mã RAW để thumbnail không bị vỡ.
    let usable = embedded.filter(|i| i.width().max(i.height()) * 2 >= edge.min(ti.width.max(ti.height)));
    let img = match usable {
        Some(img) => {
            // Có máy nhúng ảnh đã xoay sẵn: với xoay 90° chỉ xoay khi chiều ảnh nhúng chưa khớp.
            let already = (img.width() > img.height()) == (ti.width > ti.height);
            let flip = if ti.flip & 4 != 0 && already { 0 } else { ti.flip };
            orient(fit(img, edge), flip)
        }
        None => develop_small(path, edge)?,
    };
    Ok(Thumbnail { info, jpeg: encode_jpeg(&img)? })
}

/// Dự phòng: giải mã nửa kích thước rồi develop với tham số mặc định (chậm hơn nhiều).
fn develop_small(path: &str, edge: u32) -> Result<RgbImage> {
    let (img, _) = rawka_sys::decode_file(path, DecodeOptions { half_size: true, ..Default::default() })?;
    let small = crate::downscale(&img, edge);
    let consts = pipeline::DevelopConstants::from_params(&EditParams::default());
    let rgba = pipeline::render_rgba8_cpu(&small.data, &consts);
    let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    RgbImage::from_raw(small.width, small.height, rgb)
        .ok_or_else(|| EngineError::Invalid("kích thước thumbnail sai".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::CropRect;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rawka-lib-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn raw_extensions() {
        assert!(is_raw(Path::new("/a/DSC00001.ARW")));
        assert!(is_raw(Path::new("x.cr3")));
        assert!(!is_raw(Path::new("x.jpg")));
        assert!(!is_raw(Path::new("x.ARW.rawka.json")));
        assert!(!is_raw(Path::new("ARW")));
    }

    #[test]
    fn scan_and_rate() {
        let dir = tmpdir("scan");
        std::fs::create_dir_all(dir.join("Đà Lạt")).unwrap();
        std::fs::create_dir_all(dir.join(".cache")).unwrap();
        std::fs::write(dir.join("Đà Lạt").join("a.NEF"), b"x").unwrap();
        for f in ["b.ARW", "A.arw", "ghi-chu.txt"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        // Ảnh đã chỉnh trước đó: sao/nhãn phải giữ nguyên tham số và lịch sử.
        let b = dir.join("b.ARW");
        let edited = EditParams { exposure: 1.0, ..Default::default() };
        params::save_sidecar_with_history(
            &b,
            &edited,
            crate::history::PackedHistory::from_entries(&[params::HistoryEntry {
                label: "Phơi sáng".into(),
                params: edited.clone(),
            }]),
            0,
        )
        .unwrap();

        let l = scan_folder(&dir).unwrap();
        assert_eq!(l.folders.len(), 1);
        assert_eq!(l.folders[0].name, "Đà Lạt");
        assert_eq!(l.folders[0].photo_count, 1);
        let names: Vec<_> = l.photos.iter().map(|p| p.file_name.as_str()).collect();
        assert_eq!(names, ["A.arw", "b.ARW"]);
        assert!(!l.photos[0].edited);
        assert!(l.photos[1].edited);

        let a = dir.join("A.arw");
        let failed = set_library_meta(
            &[a.clone(), b.clone()],
            MetaChange { rating: Some(4), label: Some(Some(ColorLabel::Red)), ..Default::default() },
        );
        assert!(failed.is_empty(), "{failed:?}");
        let failed = set_library_meta(
            std::slice::from_ref(&a),
            MetaChange { rating: Some(9), label: Some(None), flag: Some(Some(Flag::Reject)), write_xmp: false },
        );
        assert!(failed.is_empty());
        let failed =
            set_library_meta(&[dir.join("khong-co.ARW")], MetaChange { rating: Some(1), ..Default::default() });
        assert_eq!(failed.len(), 1);

        let l = scan_folder(&dir).unwrap();
        assert_eq!((l.photos[0].rating, l.photos[0].label, l.photos[0].flag), (5, None, Some(Flag::Reject)));
        assert_eq!((l.photos[1].rating, l.photos[1].label), (4, Some(ColorLabel::Red)));
        // Chấm sao không biến ảnh thành "đã chỉnh".
        assert!(!l.photos[0].edited);

        // Bản sao ảo: hiện sau ảnh gốc, sao/nhãn riêng, không ghi .xmp.
        let vc = crate::vcopy::create(&b, &EditParams { exposure: -1.0, ..Default::default() }).unwrap();
        let failed = set_library_meta(
            std::slice::from_ref(&vc),
            MetaChange { rating: Some(2), write_xmp: true, ..Default::default() },
        );
        assert!(failed.is_empty(), "{failed:?}");
        assert!(!dir.join("b#2.xmp").exists() && !dir.join("b#2.ARW.xmp").exists());
        let l = scan_folder(&dir).unwrap();
        let names: Vec<_> = l.photos.iter().map(|p| p.file_name.as_str()).collect();
        assert_eq!(names, ["A.arw", "b.ARW", "b#2.ARW"]);
        assert_eq!((l.photos[2].rating, l.photos[2].edited, l.photos[2].size), (2, true, 1));
        assert_eq!(l.photos[1].rating, 4);
        let sc = params::load_sidecar_full(&b).unwrap();
        assert_eq!(sc.params.exposure, 1.0);
        assert_eq!(sc.history.len(), 1);

        // Ghi tham số từ trình chỉnh sửa giữ nguyên sao/nhãn.
        params::save_sidecar(&b, &EditParams { exposure: 2.0, ..Default::default() }).unwrap();
        params::save_sidecar_with_history(&b, &edited, Default::default(), 0).unwrap();
        assert_eq!(
            params::load_library_meta(&b),
            LibraryMeta { rating: 4, label: Some(ColorLabel::Red), flag: None, manual: true }
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn geometry_on_thumbnail() {
        let img = RgbImage::from_fn(40, 20, |x, _| image::Rgb([x as u8, 0, 0]));
        let g = Geometry { rotate90: 1, ..Default::default() };
        assert_eq!(apply_geometry(img.clone(), &g).dimensions(), (20, 40));
        let g = Geometry { crop: CropRect { x: 0.5, y: 0.0, w: 0.5, h: 0.5 }, ..Default::default() };
        let c = apply_geometry(img.clone(), &g);
        assert_eq!(c.dimensions(), (20, 10));
        assert_eq!(c.get_pixel(0, 0)[0], 20);
        let g = Geometry { flip_h: true, ..Default::default() };
        assert_eq!(apply_geometry(img, &g).get_pixel(0, 0)[0], 39);
    }

    #[test]
    fn cache_key_changes_with_file() {
        let dir = tmpdir("key");
        let f = dir.join("x.ARW");
        std::fs::write(&f, b"x").unwrap();
        let k1 = ThumbCache::key(&f, &std::fs::metadata(&f).unwrap(), 512);
        std::fs::write(&f, b"xy").unwrap();
        let k2 = ThumbCache::key(&f, &std::fs::metadata(&f).unwrap(), 512);
        assert_ne!(k1, k2);
        assert_ne!(k2, ThumbCache::key(&f, &std::fs::metadata(&f).unwrap(), 256));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn thumbnail_of_non_raw_errors() {
        let dir = tmpdir("bad");
        let f = dir.join("hong.ARW");
        std::fs::write(&f, b"khong phai raw").unwrap();
        assert!(ThumbCache::new(dir.join("cache")).get(&f, 256).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
