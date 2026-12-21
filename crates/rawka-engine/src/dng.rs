//! Ghi DNG tuyến tính (LinearRaw, 3 kênh) cho ảnh gộp HDR / panorama.
//!
//! Dữ liệu là RGB của máy ảnh, tuyến tính, chưa cân trắng (như cảm biến thấy sau demosaic), kèm
//! ColorMatrix1 (XYZ -> máy) và AsShotNeutral của ảnh gốc: Rawka (qua LibRaw) và phần mềm khác
//! đọc lại với màu, cân trắng như file RAW gốc. Make/Model/Lens và thông số chụp được giữ để hồ
//! sơ ống kính, hồ sơ màu DCP vẫn tìm được.
//!
//! Mẫu 16-bit nguyên (LibRaw đọc mọi phiên bản): giá trị lớn nhất của ảnh gộp ứng với 65535; độ
//! sáng gốc ghi vào thẻ BaselineExposure và vào sidecar (phơi sáng bù) khi tạo file.

use crate::exif::{self, Val};
use crate::pipeline::{invert, Mat3};
use crate::Result;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// Thông tin ghi kèm DNG.
#[derive(Debug, Clone, Default)]
pub struct DngMeta {
    pub make: String,
    pub model: String,
    pub lens: String,
    pub iso: f32,
    pub shutter_s: f32,
    pub aperture: f32,
    pub focal_mm: f32,
    pub datetime: Option<String>,
    /// XYZ -> camera RGB (hàng trước), như ColorMatrix của DNG.
    pub xyz_to_cam: [f32; 9],
    /// Hệ số cân trắng lúc chụp (G = 1); AsShotNeutral = 1 / wb.
    pub wb_as_shot: [f32; 3],
    /// Độ sáng bù (EV) để ảnh hiện như ảnh gốc: giá trị tuyến tính thật = mẫu/65535 · 2^ev.
    pub baseline_ev: f32,
}

const ROWS_PER_STRIP: usize = 32;

fn srational(v: f32) -> (i32, i32) {
    let d = 1_000_000i32;
    ((v as f64 * d as f64).round().clamp(i32::MIN as f64, i32::MAX as f64) as i32, d)
}

fn urational(v: f32) -> (u32, u32) {
    let d = 1_000_000u32;
    ((v.max(0.0) as f64 * d as f64).round().min(u32::MAX as f64) as u32, d)
}

/// Ghi `data` (RGB máy ảnh tuyến tính chưa cân trắng, `w`×`h`, giá trị ≥ 0, `scale` = giá trị ứng
/// với 65535) ra DNG 16-bit.
pub fn write_linear_dng(path: &Path, w: u32, h: u32, data: &[f32], scale: f32, meta: &DngMeta) -> Result<()> {
    assert_eq!(data.len(), w as usize * h as usize * 3);
    let file = std::fs::File::create(path)?;
    let mut out = BufWriter::new(file);
    out.write_all(&[b'I', b'I', 42, 0, 0, 0, 0, 0])?;
    let mut pos: u64 = 8;
    let k = 65535.0 / scale.max(1e-12);
    let row_vals = w as usize * 3;
    let (mut offsets, mut counts) = (Vec::new(), Vec::new());
    let mut buf: Vec<u8> = Vec::with_capacity(row_vals * 2 * ROWS_PER_STRIP);
    for strip in data.chunks(row_vals * ROWS_PER_STRIP) {
        buf.clear();
        for v in strip {
            let q = (v * k).round().clamp(0.0, 65535.0) as u16;
            buf.extend_from_slice(&q.to_le_bytes());
        }
        offsets.push(u32::try_from(pos).map_err(|_| crate::EngineError::Invalid("DNG quá lớn (> 4 GB)".into()))?);
        counts.push(buf.len() as u32);
        out.write_all(&buf)?;
        pos += buf.len() as u64;
    }
    if pos % 2 == 1 {
        out.write_all(&[0])?;
        pos += 1;
    }

    let pm = exif::PhotoMeta {
        make: meta.make.clone(),
        model: meta.model.clone(),
        lens: meta.lens.clone(),
        iso: meta.iso,
        shutter_s: meta.shutter_s,
        aperture: meta.aperture,
        focal_mm: meta.focal_mm,
        datetime: meta.datetime.clone(),
        library: Default::default(),
    };
    let neutral: Vec<(u32, u32)> = meta.wb_as_shot.iter().map(|m| urational(1.0 / m.max(1e-6))).collect();
    let unique = format!("{} {}", meta.make, meta.model).trim().to_string();
    let mut ifd0: Vec<(u16, Val)> = vec![
        (254, Val::Long(0)),
        (256, Val::Long(w)),
        (257, Val::Long(h)),
        (258, Val::Shorts(vec![16, 16, 16])),
        (259, Val::Short(1)),
        (262, Val::Short(34892)), // LinearRaw
        (273, Val::Longs(offsets)),
        (274, Val::Short(1)),
        (277, Val::Short(3)),
        (278, Val::Long(ROWS_PER_STRIP as u32)),
        (279, Val::Longs(counts)),
        (284, Val::Short(1)),
        (305, Val::Ascii(exif::SOFTWARE.into())),
        (339, Val::Shorts(vec![1, 1, 1])),
        (50706, Val::Bytes(vec![1, 4, 0, 0])),
        (50707, Val::Bytes(vec![1, 1, 0, 0])),
        (50708, Val::Ascii(if unique.is_empty() { "Rawka".into() } else { unique })),
        (50717, Val::Longs(vec![65535, 65535, 65535])),
        (50728, Val::Rationals(neutral)),
        (50730, Val::SRationals(vec![srational(meta.baseline_ev)])),
        (50778, Val::Short(21)), // D65
        (0x8769, Val::Long(0)),
    ];
    if meta.xyz_to_cam.iter().any(|v| *v != 0.0) {
        ifd0.push((50721, Val::SRationals(meta.xyz_to_cam.iter().map(|v| srational(*v)).collect())));
    }
    if !meta.make.is_empty() {
        ifd0.push((0x010F, Val::Ascii(meta.make.clone())));
    }
    if !meta.model.is_empty() {
        ifd0.push((0x0110, Val::Ascii(meta.model.clone())));
    }
    if let Some(d) = &meta.datetime {
        ifd0.push((0x0132, Val::Ascii(d.clone())));
    }
    let ifd0_at = u32::try_from(pos).map_err(|_| crate::EngineError::Invalid("DNG quá lớn".into()))?;
    let exif_at = ifd0_at + exif::ifd_size(&ifd0);
    if let Some(e) = ifd0.iter_mut().find(|(t, _)| *t == 0x8769) {
        e.1 = Val::Long(exif_at);
    }
    out.write_all(&exif::write_ifd(&ifd0, ifd0_at, 0))?;
    out.write_all(&exif::write_ifd(&exif::exif_entries(&pm, false), exif_at, 0))?;
    out.seek(SeekFrom::Start(4))?;
    out.write_all(&ifd0_at.to_le_bytes())?;
    out.flush()?;
    Ok(())
}

/// Mức ứng với 65535 cho dữ liệu máy ảnh `cam` (chưa cân trắng): LibRaw nhân hệ số cân trắng
/// (chuẩn hoá cho hệ số nhỏ nhất = 1) rồi mới cắt ở mức trắng, nên phải tính trên giá trị đã
/// nhân, nếu không kênh R/B cháy sớm. `quantile` < 1 bỏ qua vài điểm nóng sáng nhất.
pub fn white_scale(cam: &[f32], wb_as_shot: &[f32; 3], quantile: f64) -> f32 {
    use rayon::prelude::*;
    let mn = wb_as_shot.iter().cloned().fold(f32::MAX, f32::min).max(1e-6);
    let k = wb_as_shot.map(|m| m.max(1e-6) / mn);
    let mut v: Vec<f32> = cam.par_chunks(3).map(|p| (p[0] * k[0]).max(p[1] * k[1]).max(p[2] * k[2])).collect();
    if v.is_empty() {
        return 1.0;
    }
    let i = ((v.len() as f64 * quantile) as usize).min(v.len() - 1);
    v.select_nth_unstable_by(i, f32::total_cmp).1.max(1e-6)
}

/// Chuyển ảnh Rec.2020 tuyến tính (đầu ra giải mã: đã cân trắng lúc chụp, qua `cam_to_rec2020`)
/// về RGB máy ảnh chưa cân trắng, tại chỗ.
pub fn rec2020_to_camera(data: &mut [f32], cam_to_rec2020: &[f32; 9], wb_as_shot: &[f32; 3]) {
    use rayon::prelude::*;
    let m: Mat3 = std::array::from_fn(|i| std::array::from_fn(|j| cam_to_rec2020[i * 3 + j] as f64));
    let inv = invert(&m);
    let k: [[f32; 3]; 3] =
        std::array::from_fn(|i| std::array::from_fn(|j| (inv[i][j] / wb_as_shot[i].max(1e-6) as f64) as f32));
    data.par_chunks_mut(3).for_each(|p| {
        let v = [p[0], p[1], p[2]];
        for i in 0..3 {
            p[i] = (k[i][0] * v[0] + k[i][1] * v[1] + k[i][2] * v[2]).max(0.0);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ghi DNG từ ảnh Rec.2020 tổng hợp rồi giải mã lại bằng LibRaw: phải ra cùng ảnh (sai khác
    /// một hệ số độ sáng chung).
    #[test]
    fn linear_dng_round_trip_through_libraw() {
        let (w, h) = (96u32, 64u32);
        // Ma trận máy giả (gần sRGB -> 2020) và cân trắng lúc chụp.
        let cam_to_2020 = [0.70f32, 0.25, 0.05, 0.08, 0.86, 0.06, 0.02, 0.10, 0.88];
        let wb = [2.0f32, 1.0, 1.5];
        // Ảnh gốc sinh từ giá trị máy ảnh dương (như cảm biến thật), qua cân trắng và ma trận.
        let orig: Vec<f32> = (0..w * h)
            .flat_map(|i| {
                let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
                let cam = [(0.02 + 0.3 * x) * wb[0], (0.02 + 0.4 * y) * wb[1], (0.02 + 0.25 * (1.0 - x)) * wb[2]];
                let m = &cam_to_2020;
                [0, 1, 2].map(|r| m[r * 3] * cam[0] + m[r * 3 + 1] * cam[1] + m[r * 3 + 2] * cam[2])
            })
            .collect();
        let mut img = orig.clone();
        // xyz_to_cam tương ứng: inv(2020->XYZ · cam_to_2020).
        let rec2020_to_xyz: Mat3 = [
            [0.636958, 0.144617, 0.168881],
            [0.262700, 0.677998, 0.059302],
            [0.0, 0.028073, 1.060985],
        ];
        let c: Mat3 = std::array::from_fn(|i| std::array::from_fn(|j| cam_to_2020[i * 3 + j] as f64));
        let x2c = invert(&crate::pipeline::mul(&rec2020_to_xyz, &c));
        let meta = DngMeta {
            make: "Rawka".into(),
            model: "Test".into(),
            xyz_to_cam: std::array::from_fn(|k| x2c[k / 3][k % 3] as f32),
            wb_as_shot: wb,
            datetime: Some("2024:05:17 14:03:21".into()),
            ..Default::default()
        };
        rec2020_to_camera(&mut img, &cam_to_2020, &wb);
        let top = white_scale(&img, &wb, 1.0);
        let dir = std::env::temp_dir().join(format!("rawka-dng-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.dng");
        write_linear_dng(&p, w, h, &img, top, &meta).unwrap();
        let (back, m) = rawka_sys::decode_file(p.to_str().unwrap(), Default::default()).unwrap();
        // Ngày chụp đọc lại được: thư viện lọc / sắp theo ngày cho file ghép.
        let info = rawka_sys::read_info(p.to_str().unwrap()).unwrap();
        assert_eq!(rawka_sys::local_datetime(info.timestamp).as_deref(), Some("2024:05:17 14:03:21"));
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!((back.width, back.height), (w, h));
        assert_eq!(m.make, "Rawka");
        for c in 0..3 {
            assert!((m.wb_as_shot[c] / m.wb_as_shot[1] - wb[c]).abs() < 0.01, "{:?}", m.wb_as_shot);
        }
        // Hệ số chung từ kênh G ở giữa ảnh.
        let mid = ((h / 2 * w + w / 2) * 3) as usize;
        let k = back.data[mid + 1] / orig[mid + 1];
        let err = orig.iter().zip(&back.data).map(|(a, b)| (b / k - a).abs()).fold(0f32, f32::max);
        assert!(err < 0.002, "sai khác lớn nhất {err}");
    }
}
