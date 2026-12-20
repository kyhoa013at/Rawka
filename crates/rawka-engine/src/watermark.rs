//! Watermark khi xuất ảnh: chữ (phông hệ thống hoặc phông người dùng chọn) hoặc ảnh PNG/JPEG
//! (có kênh alpha), đặt ở một trong 9 vị trí, cỡ theo cạnh ảnh, độ đậm tuỳ chỉnh.
//!
//! Watermark được dựng một lần thành lớp RGBA (tuyến tính Rec.2020, alpha thẳng) ở đúng kích
//! thước ảnh xuất, rồi hoà trộn vào từng dải ảnh trước khi đổi sang không gian màu đầu ra.

use crate::pipeline::{invert, REC2020_TO_SRGB};
use crate::{EngineError, Result};
use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatermarkKind {
    #[default]
    Text,
    Image,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    #[default]
    BottomRight,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watermark {
    pub enabled: bool,
    pub kind: WatermarkKind,
    /// Chữ (nhiều dòng tách bằng xuống dòng).
    pub text: String,
    /// File phông TTF/OTF; trống = phông hệ thống có đủ dấu tiếng Việt.
    pub font: String,
    /// Màu chữ "#rrggbb" (sRGB).
    pub color: String,
    /// Bóng đổ mờ phía sau chữ cho dễ đọc trên nền sáng.
    pub shadow: bool,
    /// File ảnh PNG/JPEG cho watermark dạng ảnh.
    pub image: String,
    /// Chữ: chiều cao dòng theo % cạnh ngắn. Ảnh: chiều rộng theo % cạnh rộng của ảnh xuất.
    pub size: f32,
    /// 0..100
    pub opacity: f32,
    pub anchor: Anchor,
    /// Lề tới mép ảnh, % cạnh ngắn.
    pub margin: f32,
}

impl Default for Watermark {
    fn default() -> Self {
        Watermark {
            enabled: false,
            kind: WatermarkKind::Text,
            text: String::new(),
            font: String::new(),
            color: "#ffffff".into(),
            shadow: true,
            image: String::new(),
            size: 3.0,
            opacity: 70.0,
            anchor: Anchor::BottomRight,
            margin: 2.5,
        }
    }
}

/// Phông hệ thống có đủ dấu tiếng Việt, theo thứ tự thử.
const SYSTEM_FONTS: &[&str] = &[
    // Linux
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    // Windows
    "C:\\Windows\\Fonts\\segoeui.ttf",
    "C:\\Windows\\Fonts\\arial.ttf",
    // macOS
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "/Library/Fonts/Arial.ttf",
    "/System/Library/Fonts/Supplemental/Verdana.ttf",
];

fn load_font(path: &str) -> Result<FontVec> {
    let try_one = |p: &str| -> Option<FontVec> {
        let data = std::fs::read(p).ok()?;
        FontVec::try_from_vec(data.clone()).ok().or_else(|| FontVec::try_from_vec_and_index(data, 0).ok())
    };
    if !path.is_empty() {
        return try_one(path).ok_or_else(|| EngineError::Invalid(format!("không đọc được phông chữ {path}")));
    }
    SYSTEM_FONTS
        .iter()
        .find_map(|p| try_one(p))
        .ok_or_else(|| EngineError::Invalid("không tìm thấy phông chữ hệ thống; hãy chọn file phông".into()))
}

fn parse_color(s: &str) -> [u8; 3] {
    let h = s.trim().trim_start_matches('#');
    if h.len() == 6 {
        if let Ok(v) = u32::from_str_radix(h, 16) {
            return [(v >> 16) as u8, (v >> 8) as u8, v as u8];
        }
    }
    [255, 255, 255]
}

#[inline]
fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// sRGB 8-bit -> tuyến tính Rec.2020.
fn to_rec2020(m: &[[f32; 3]; 3], c: [u8; 3]) -> [f32; 3] {
    let l = c.map(|v| srgb_to_linear(v as f32 / 255.0));
    std::array::from_fn(|i| m[i][0] * l[0] + m[i][1] * l[1] + m[i][2] * l[2])
}

/// Lớp watermark đã dựng: hình chữ nhật (x0, y0, w, h) trong ảnh xuất.
#[derive(Debug, Clone)]
pub struct Layer {
    x0: i64,
    y0: i64,
    w: usize,
    h: usize,
    /// Màu tuyến tính Rec.2020 từng điểm.
    rgb: Vec<[f32; 3]>,
    /// Độ phủ 0..1 (đã nhân độ đậm).
    alpha: Vec<f32>,
}

impl Watermark {
    /// Dựng lớp watermark cho ảnh xuất `tw`×`th`. `None` khi tắt hoặc trống.
    pub fn render(&self, tw: u32, th: u32) -> Result<Option<Layer>> {
        if !self.enabled || self.opacity <= 0.0 {
            return Ok(None);
        }
        let short = tw.min(th) as f32;
        let to2020 = invert(&REC2020_TO_SRGB).map(|r| r.map(|v| v as f32));
        let (w, h, rgb, mut alpha) = match self.kind {
            WatermarkKind::Text => {
                if self.text.trim().is_empty() {
                    return Ok(None);
                }
                let px = (self.size.clamp(0.3, 30.0) / 100.0 * short).max(6.0);
                let (w, h, cov, shadow) = rasterize_text(&load_font(&self.font)?, &self.text, px, self.shadow)?;
                let color = to_rec2020(&to2020, parse_color(&self.color));
                // Màu bóng: đen; trộn bóng dưới chữ.
                let mut rgb = vec![[0f32; 3]; w * h];
                let mut a = vec![0f32; w * h];
                for i in 0..w * h {
                    let (c, s) = (cov[i], shadow.as_ref().map_or(0.0, |sh| sh[i] * 0.55));
                    let out_a = c + s * (1.0 - c);
                    if out_a > 0.0 {
                        rgb[i] = color.map(|v| v * c / out_a);
                    }
                    a[i] = out_a;
                }
                (w, h, rgb, a)
            }
            WatermarkKind::Image => {
                if self.image.trim().is_empty() {
                    return Ok(None);
                }
                let img = image::open(Path::new(&self.image))
                    .map_err(|e| EngineError::Invalid(format!("không đọc được ảnh watermark: {e}")))?
                    .to_rgba8();
                let tw_img = ((self.size.clamp(1.0, 100.0) / 100.0) * tw as f32).round().max(1.0) as u32;
                let th_img = ((img.height() as f32 * tw_img as f32 / img.width().max(1) as f32).round() as u32).max(1);
                let img = image::imageops::resize(&img, tw_img, th_img, image::imageops::FilterType::Lanczos3);
                let (w, h) = (img.width() as usize, img.height() as usize);
                let mut rgb = Vec::with_capacity(w * h);
                let mut a = Vec::with_capacity(w * h);
                for p in img.pixels() {
                    rgb.push(to_rec2020(&to2020, [p[0], p[1], p[2]]));
                    a.push(p[3] as f32 / 255.0);
                }
                (w, h, rgb, a)
            }
        };
        let op = self.opacity.clamp(0.0, 100.0) / 100.0;
        alpha.iter_mut().for_each(|v| *v *= op);
        let m = (self.margin.clamp(0.0, 30.0) / 100.0 * short).round() as i64;
        let (tw, th, wi, hi) = (tw as i64, th as i64, w as i64, h as i64);
        use Anchor::*;
        let x0 = match self.anchor {
            TopLeft | Left | BottomLeft => m,
            Top | Center | Bottom => (tw - wi) / 2,
            TopRight | Right | BottomRight => tw - m - wi,
        };
        let y0 = match self.anchor {
            TopLeft | Top | TopRight => m,
            Left | Center | Right => (th - hi) / 2,
            BottomLeft | Bottom | BottomRight => th - m - hi,
        };
        Ok(Some(Layer { x0, y0, w, h, rgb, alpha }))
    }
}

/// Dựng chữ thành độ phủ `w`×`h` (kèm bóng mờ nếu cần). `px` = chiều cao dòng.
fn rasterize_text(
    font: &FontVec,
    text: &str,
    px: f32,
    shadow: bool,
) -> Result<(usize, usize, Vec<f32>, Option<Vec<f32>>)> {
    let sf = font.as_scaled(PxScale::from(px));
    let line_h = sf.height() + sf.line_gap();
    let lines: Vec<&str> = text.lines().collect();
    let widths: Vec<f32> = lines
        .iter()
        .map(|l| {
            let mut x = 0.0;
            let mut prev = None;
            for ch in l.chars() {
                let id = sf.glyph_id(ch);
                if let Some(p) = prev {
                    x += sf.kern(p, id);
                }
                x += sf.h_advance(id);
                prev = Some(id);
            }
            x
        })
        .collect();
    let text_w = widths.iter().cloned().fold(0.0, f32::max);
    let pad = if shadow { (px * 0.12).ceil() } else { 1.0 };
    let w = (text_w + 2.0 * pad).ceil() as usize;
    let h = (line_h * lines.len() as f32 - sf.line_gap() + 2.0 * pad).ceil() as usize;
    if w == 0 || h == 0 || w * h > 64_000_000 {
        return Err(EngineError::Invalid("watermark quá lớn".into()));
    }
    let mut cov = vec![0f32; w * h];
    for (k, line) in lines.iter().enumerate() {
        // Căn phải các dòng để khối chữ gọn ở góc (căn giữa nếu ngắn hơn không quan trọng).
        let mut x = pad + (text_w - widths[k]);
        let baseline = pad + sf.ascent() + k as f32 * line_h;
        let mut prev = None;
        for ch in line.chars() {
            let id = sf.glyph_id(ch);
            if let Some(p) = prev {
                x += sf.kern(p, id);
            }
            let g = id.with_scale_and_position(PxScale::from(px), ab_glyph::point(x, baseline));
            if let Some(o) = font.outline_glyph(g) {
                let b = o.px_bounds();
                o.draw(|gx, gy, c| {
                    let (xx, yy) = (b.min.x as i64 + gx as i64, b.min.y as i64 + gy as i64);
                    if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h {
                        let i = yy as usize * w + xx as usize;
                        cov[i] = (cov[i] + c).min(1.0);
                    }
                });
            }
            x += sf.h_advance(id);
            prev = Some(id);
        }
    }
    let sh = shadow.then(|| {
        // Bóng: độ phủ dời xuống-phải một chút rồi làm mờ.
        let off = (px * 0.04).round().max(1.0) as usize;
        let mut s = vec![0f32; w * h];
        for y in 0..h.saturating_sub(off) {
            for x in 0..w.saturating_sub(off) {
                s[(y + off) * w + x + off] = cov[y * w + x];
            }
        }
        let s = crate::filters::gauss(&s, w, h, (px * 0.05).max(0.8));
        s.into_iter().map(|v| (v * 1.6).min(1.0)).collect()
    });
    Ok((w, h, cov, sh))
}

impl Layer {
    /// Hoà watermark vào dải ảnh tuyến tính `strip` (rộng `tw`, bắt đầu ở hàng `y_start`).
    pub fn composite(&self, strip: &mut [f32], tw: usize, y_start: i64) {
        let rows = strip.len() / (tw * 3);
        for j in 0..rows {
            let y = y_start + j as i64;
            let ly = y - self.y0;
            if ly < 0 || ly >= self.h as i64 {
                continue;
            }
            for li in 0..self.w {
                let x = self.x0 + li as i64;
                if x < 0 || x >= tw as i64 {
                    continue;
                }
                let k = ly as usize * self.w + li;
                let a = self.alpha[k];
                if a <= 0.0 {
                    continue;
                }
                let o = (j * tw + x as usize) * 3;
                for c in 0..3 {
                    strip[o + c] += (self.rgb[k][c] - strip[o + c]) * a;
                }
            }
        }
    }
}

/// Ảnh watermark thu nhỏ (cạnh dài ≤ 256) dạng PNG, để giao diện xem trước.
pub fn preview_png(path: &Path) -> Result<Vec<u8>> {
    let img = image::open(path).map_err(|e| EngineError::Invalid(format!("không đọc được ảnh: {e}")))?;
    let img = img.thumbnail(256, 256).to_rgba8();
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| EngineError::Invalid(e.to_string()))?;
    Ok(out.into_inner())
}

/// Tên file xuất theo mẫu. Thẻ: {name} tên gốc, {seq} số thứ tự ({seq:3} = 001), {date}
/// YYYY-MM-DD, {time} HH-MM-SS, {year} {month} {day}, {camera}, {lens}, {iso}, {rating}.
/// Ký tự không hợp lệ trong tên file bị thay bằng `_`; kết quả trống thì dùng {name}.
pub fn expand_name(template: &str, vars: &NameVars) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('}') else {
            out.push_str(&rest[i..]);
            rest = "";
            break;
        };
        let tag = &rest[i + 1..i + j];
        let (name, arg) = tag.split_once(':').unwrap_or((tag, ""));
        let dt = vars.taken.as_deref().unwrap_or("");
        // "YYYY:MM:DD HH:MM:SS"
        let part = |a: usize, b: usize| dt.get(a..b).unwrap_or("").to_string();
        let v = match name {
            "name" => vars.name.clone(),
            "seq" => {
                let width = arg.parse::<usize>().unwrap_or(0).min(9);
                format!("{:0width$}", vars.seq)
            }
            "date" if dt.len() >= 10 => format!("{}-{}-{}", part(0, 4), part(5, 7), part(8, 10)),
            "time" if dt.len() >= 19 => format!("{}-{}-{}", part(11, 13), part(14, 16), part(17, 19)),
            "year" => part(0, 4),
            "month" => part(5, 7),
            "day" => part(8, 10),
            "camera" => vars.camera.clone(),
            "lens" => vars.lens.clone(),
            "iso" if vars.iso > 0.0 => format!("{}", vars.iso.round() as i64),
            "rating" => vars.rating.to_string(),
            "date" | "time" | "iso" => String::new(),
            _ => format!("{{{tag}}}"),
        };
        out.push_str(&v);
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    let clean: String = out
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_matches('.').trim().to_string();
    if clean.is_empty() {
        vars.name.clone()
    } else {
        clean.chars().take(200).collect()
    }
}

/// Giá trị cho các thẻ của mẫu tên file.
#[derive(Debug, Clone, Default)]
pub struct NameVars {
    pub name: String,
    pub seq: usize,
    /// "YYYY:MM:DD HH:MM:SS" giờ địa phương.
    pub taken: Option<String>,
    pub camera: String,
    pub lens: String,
    pub iso: f32,
    pub rating: u8,
}

impl NameVars {
    /// Đọc thông tin cho ảnh `raw` (tên gốc đã đổi `#n` của bản sao ảo thành `_vcn`).
    pub fn for_raw(raw: &Path, seq: usize) -> NameVars {
        let mut name = raw.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "anh".into());
        if let Some((_, n)) = crate::vcopy::parse(raw) {
            if let Some(i) = name.rfind('#') {
                name = format!("{}_vc{n}", &name[..i]);
            }
        }
        let info = crate::vcopy::raw_file(raw).to_str().and_then(|s| rawka_sys::read_info(s).ok());
        let lib = crate::xmp::effective(raw, crate::params::load_library_meta(raw));
        NameVars {
            name,
            seq,
            taken: info
                .as_ref()
                .and_then(|i| (i.timestamp > 0).then(|| rawka_sys::local_datetime(i.timestamp)).flatten()),
            camera: info.as_ref().map(|i| crate::library::camera_name(&i.make, &i.model)).unwrap_or_default(),
            lens: info.as_ref().map(|i| i.lens.clone()).unwrap_or_default(),
            iso: info.as_ref().map_or(0.0, |i| i.iso),
            rating: lib.rating,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_template() {
        let v = NameVars {
            name: "IMG_0001".into(),
            seq: 7,
            taken: Some("2026:12:21 08:05:09".into()),
            camera: "Canon EOS R6".into(),
            lens: "RF 24-105mm F4".into(),
            iso: 399.6,
            rating: 4,
        };
        assert_eq!(expand_name("{name}", &v), "IMG_0001");
        assert_eq!(expand_name("{date}_{seq:3}_{camera}", &v), "2026-12-21_007_Canon EOS R6");
        assert_eq!(expand_name("{year}/{month} {time} iso{iso} {rating}*", &v), "2026_12 08-05-09 iso400 4_");
        assert_eq!(expand_name("{lạ} {seq}", &v), "{lạ} 7");
        assert_eq!(expand_name("  ..  ", &v), "IMG_0001");
        let none = NameVars { name: "A".into(), ..Default::default() };
        assert_eq!(expand_name("{date}{name}", &none), "A");
    }

    #[test]
    fn text_watermark_places_in_corner() {
        let wm = Watermark {
            enabled: true,
            text: "© Rawka – Hà Nội".into(),
            size: 5.0,
            opacity: 100.0,
            ..Default::default()
        };
        let layer = match wm.render(800, 600) {
            Ok(Some(l)) => l,
            Err(e) if e.to_string().contains("phông") => return, // máy không có phông hệ thống
            other => panic!("{other:?}"),
        };
        // Góc dưới phải, cách mép 2,5% cạnh ngắn.
        assert!(layer.x0 + layer.w as i64 <= 800 - 14 && layer.y0 + layer.h as i64 <= 600 - 14);
        assert!(layer.x0 > 400 && layer.y0 > 500);
        let mut strip = vec![0.0f32; 800 * 600 * 3];
        layer.composite(&mut strip, 800, 0);
        // Có điểm trắng (chữ) và không đụng nửa trên.
        assert!(strip.iter().any(|v| *v > 0.9));
        assert!(strip[..800 * 300 * 3].iter().all(|v| *v == 0.0));
        // Dải bắt đầu giữa chừng: chỉ phần giao.
        let mut part = vec![0.0f32; 800 * 50 * 3];
        layer.composite(&mut part, 800, 550);
        assert_eq!(&part[..], &strip[800 * 550 * 3..800 * 600 * 3]);
    }

    #[test]
    fn image_watermark_scales_and_blends() {
        let dir = std::env::temp_dir().join(format!("rawka-wm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("logo.png");
        let mut img = image::RgbaImage::new(40, 20);
        for (x, _, p) in img.enumerate_pixels_mut() {
            *p = if x < 20 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 0, 255, 0]) };
        }
        img.save(&png).unwrap();
        let wm = Watermark {
            enabled: true,
            kind: WatermarkKind::Image,
            image: png.to_string_lossy().into_owned(),
            size: 20.0,
            opacity: 50.0,
            anchor: Anchor::TopLeft,
            margin: 0.0,
            ..Default::default()
        };
        let layer = wm.render(400, 300).unwrap().unwrap();
        assert_eq!((layer.w, layer.h, layer.x0, layer.y0), (80, 40, 0, 0));
        let mut strip = vec![1.0f32; 400 * 300 * 3];
        layer.composite(&mut strip, 400, 0);
        // Nửa trái của logo: đỏ 50% trên nền trắng; nửa phải trong suốt.
        let at = |x: usize, y: usize| &strip[(y * 400 + x) * 3..(y * 400 + x) * 3 + 3];
        // Đỏ sRGB trong Rec.2020 tuyến tính ≈ (0,63, 0,07, 0,02): trộn 50% với trắng ≈ (0,81, 0,53, 0,51).
        let p = at(10, 20);
        assert!((p[0] - 0.81).abs() < 0.03 && (p[1] - 0.53).abs() < 0.03 && (p[2] - 0.51).abs() < 0.03, "{p:?}");
        assert_eq!(at(70, 20), &[1.0, 1.0, 1.0]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
