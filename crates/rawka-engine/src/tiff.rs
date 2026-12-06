//! Ghi TIFF RGB 16-bit (baseline, little-endian), nén Deflate với predictor ngang, nhúng ICC và
//! (tuỳ chọn) EXIF + XMP.
//!
//! Ghi theo dải khi ảnh đang được kết xuất nên không phải giữ cả ảnh 16-bit trong bộ nhớ:
//! header trước, các strip lần lượt, IFD ở cuối file rồi quay lại vá vị trí IFD trong header.
//! Các strip của một lần ghi được nén song song.

use crate::exif::{self, PhotoMeta};
use flate2::{write::ZlibEncoder, Compression};
use rayon::prelude::*;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// Số hàng mỗi strip TIFF (đơn vị nén). 64 hàng × 6000 điểm × 6 byte ~ 2,3 MB.
pub const ROWS_PER_STRIP: u32 = 64;

pub struct TiffWriter {
    out: BufWriter<File>,
    width: u32,
    height: u32,
    rows_written: u32,
    pos: u64,
    offsets: Vec<u32>,
    counts: Vec<u32>,
}

/// Predictor 2 (sai phân ngang) cho một hàng RGB 16-bit, tại chỗ.
fn predict_row(row: &mut [u16]) {
    for i in (3..row.len()).rev() {
        row[i] = row[i].wrapping_sub(row[i - 3]);
    }
}

fn compress_strip(px: &[u16], width: usize) -> std::io::Result<Vec<u8>> {
    let mut rows = px.to_vec();
    for r in rows.chunks_mut(width * 3) {
        predict_row(r);
    }
    let bytes: Vec<u8> = rows.iter().flat_map(|v| v.to_le_bytes()).collect();
    // Mức 3: chậm hơn mức 1 không nhiều, file nhỏ hơn rõ; mức 6+ chậm gấp đôi mà nhỏ thêm ~1%.
    let mut z = ZlibEncoder::new(Vec::with_capacity(bytes.len() / 2), Compression::new(3));
    z.write_all(&bytes)?;
    z.finish()
}

fn too_big() -> std::io::Error {
    std::io::Error::other("TIFF vượt 4 GB (giới hạn của TIFF thường)")
}

impl TiffWriter {
    pub fn create(path: &Path, width: u32, height: u32) -> std::io::Result<Self> {
        let mut out = BufWriter::with_capacity(1 << 20, File::create(path)?);
        // Header: "II", 42, vị trí IFD (vá sau).
        out.write_all(&[b'I', b'I', 42, 0, 0, 0, 0, 0])?;
        Ok(TiffWriter { out, width, height, rows_written: 0, pos: 8, offsets: Vec::new(), counts: Vec::new() })
    }

    /// Ghi tiếp các hàng (RGB xen kẽ, `width * 3` giá trị mỗi hàng). Số hàng phải là bội của
    /// `ROWS_PER_STRIP`, trừ lần ghi cuối cùng.
    pub fn write_rows(&mut self, px: &[u16]) -> std::io::Result<()> {
        let w = self.width as usize;
        let rows = (px.len() / (w * 3)) as u32;
        assert_eq!(px.len(), rows as usize * w * 3, "số giá trị không chia hết cho một hàng");
        assert!(self.rows_written + rows <= self.height, "ghi quá số hàng của ảnh");
        assert!(
            self.rows_written.is_multiple_of(ROWS_PER_STRIP),
            "lần ghi trước không phải bội của ROWS_PER_STRIP mà chưa phải lần cuối"
        );
        let strips: Vec<std::io::Result<Vec<u8>>> =
            px.par_chunks(ROWS_PER_STRIP as usize * w * 3).map(|s| compress_strip(s, w)).collect();
        for s in strips {
            let s = s?;
            let off = u32::try_from(self.pos).map_err(|_| too_big())?;
            self.out.write_all(&s)?;
            // TIFF cần offset ở vị trí chẵn (khuyến nghị): đệm 1 byte nếu lẻ.
            let mut len = s.len() as u64;
            if len % 2 == 1 {
                self.out.write_all(&[0])?;
                len += 1;
            }
            self.offsets.push(off);
            self.counts.push(s.len() as u32);
            self.pos += len;
        }
        self.rows_written += rows;
        Ok(())
    }

    /// Ghi IFD (kèm ICC, và EXIF/XMP nếu có `meta`; `srgb` cho thẻ ColorSpace) rồi đóng file.
    pub fn finish(mut self, icc: &[u8], meta: Option<(&PhotoMeta, bool)>) -> std::io::Result<()> {
        assert_eq!(self.rows_written, self.height, "chưa ghi đủ số hàng");
        // Dữ liệu ngoài IFD: BitsPerSample, các mảng strip, độ phân giải, tên phần mềm, ICC.
        let mut extra: Vec<u8> = Vec::new();
        let base = self.pos;
        let put = |extra: &mut Vec<u8>, bytes: &[u8]| -> std::io::Result<u32> {
            let off = u32::try_from(base + extra.len() as u64).map_err(|_| too_big())?;
            extra.extend_from_slice(bytes);
            if extra.len() % 2 == 1 {
                extra.push(0);
            }
            Ok(off)
        };
        let n = self.offsets.len() as u32;
        let le32 = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let bps = put(&mut extra, &[16, 0, 16, 0, 16, 0])?;
        let offs = if n > 1 { put(&mut extra, &le32(&self.offsets))? } else { self.offsets[0] };
        let cnts = if n > 1 { put(&mut extra, &le32(&self.counts))? } else { self.counts[0] };
        let res = put(&mut extra, &le32(&[300, 1]))?;
        let sw_bytes = format!("{}\0", exif::SOFTWARE);
        let sw = put(&mut extra, sw_bytes.as_bytes())?;
        let icc_off = if icc.is_empty() { 0 } else { put(&mut extra, icc)? };
        // EXIF: thẻ IFD0 (máy, ngày giờ) + Exif IFD con nằm trong vùng dữ liệu; XMP ở thẻ 700.
        let mut meta_tags: Vec<(u16, u16, u32, u32)> = Vec::new();
        if let Some((m, srgb)) = meta {
            for (tag, v) in exif::ifd0_entries(m) {
                if let exif::Val::Ascii(text) = v {
                    if tag != 0x0131 {
                        let bytes = format!("{}\0", text.replace('\0', ""));
                        let off = put(&mut extra, bytes.as_bytes())?;
                        meta_tags.push((tag, 2, bytes.len() as u32, off));
                    }
                }
            }
            let at = u32::try_from(base + extra.len() as u64).map_err(|_| too_big())?;
            extra.extend(exif::write_ifd(&exif::exif_entries(m, srgb), at, 0));
            if extra.len() % 2 == 1 {
                extra.push(0);
            }
            meta_tags.push((34665, 4, 1, at));
            let xmp = exif::xmp_packet(m);
            let off = put(&mut extra, xmp.as_bytes())?;
            meta_tags.push((700, 1, xmp.len() as u32, off));
        }
        let ifd_pos = u32::try_from(base + extra.len() as u64).map_err(|_| too_big())?;

        // (tag, kiểu, số phần tử, giá trị/offset). Kiểu: 2 ASCII, 3 SHORT, 4 LONG, 5 RATIONAL, 7 UNDEFINED.
        let mut tags: Vec<(u16, u16, u32, u32)> = vec![
            (256, 4, 1, self.width),
            (257, 4, 1, self.height),
            (258, 3, 3, bps),
            (259, 3, 1, 8), // Deflate (Adobe)
            (262, 3, 1, 2), // RGB
            (273, 4, n, offs),
            (274, 3, 1, 1), // hướng: trên-trái
            (277, 3, 1, 3),
            (278, 4, 1, ROWS_PER_STRIP.min(self.height)),
            (279, 4, n, cnts),
            (282, 5, 1, res),
            (283, 5, 1, res),
            (284, 3, 1, 1), // xen kẽ
            (296, 3, 1, 2), // inch
            (305, 2, sw_bytes.len() as u32, sw),
            (317, 3, 1, 2), // predictor ngang
        ];
        if !icc.is_empty() {
            tags.push((34675, 7, icc.len() as u32, icc_off));
        }
        tags.extend(meta_tags);
        tags.sort_by_key(|t| t.0);
        let mut ifd = Vec::with_capacity(2 + tags.len() * 12 + 4);
        ifd.extend_from_slice(&(tags.len() as u16).to_le_bytes());
        for (tag, ty, count, val) in tags {
            ifd.extend_from_slice(&tag.to_le_bytes());
            ifd.extend_from_slice(&ty.to_le_bytes());
            ifd.extend_from_slice(&count.to_le_bytes());
            // SHORT đơn lẻ nằm ở 2 byte đầu của ô giá trị (little-endian nên giống u32).
            ifd.extend_from_slice(&val.to_le_bytes());
        }
        ifd.extend_from_slice(&0u32.to_le_bytes()); // không có IFD tiếp theo
        self.out.write_all(&extra)?;
        self.out.write_all(&ifd)?;
        self.out.seek(SeekFrom::Start(4))?;
        self.out.write_all(&ifd_pos.to_le_bytes())?;
        self.out.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    fn u16le(b: &[u8], i: usize) -> u16 {
        u16::from_le_bytes([b[i], b[i + 1]])
    }
    fn u32le(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
    }

    /// Đọc lại file theo đúng đặc tả (tự giải nén, bỏ predictor) và so với dữ liệu đã ghi.
    #[test]
    fn roundtrip() {
        let (w, h) = (37u32, 150u32); // số hàng không chia hết cho ROWS_PER_STRIP
        let px: Vec<u16> = (0..w * h * 3).map(|i| (i.wrapping_mul(2654435761) >> 7) as u16).collect();
        let dir = std::env::temp_dir().join(format!("rawka-tiff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.tif");
        let mut t = TiffWriter::create(&path, w, h).unwrap();
        let split = ROWS_PER_STRIP as usize * 2 * w as usize * 3;
        t.write_rows(&px[..split]).unwrap();
        t.write_rows(&px[split..]).unwrap();
        let icc = b"fake-icc-profile".to_vec();
        let meta =
            PhotoMeta { make: "Nikon".into(), datetime: Some("2023:01:02 03:04:05".into()), ..Default::default() };
        t.finish(&icc, Some((&meta, false))).unwrap();

        let b = std::fs::read(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(&b[..4], &[b'I', b'I', 42, 0]);
        let ifd = u32le(&b, 4) as usize;
        let n = u16le(&b, ifd) as usize;
        let mut tag = std::collections::HashMap::new();
        let mut last = 0;
        for k in 0..n {
            let e = ifd + 2 + k * 12;
            let id = u16le(&b, e);
            assert!(id > last, "tag phải tăng dần");
            last = id;
            tag.insert(id, (u16le(&b, e + 2), u32le(&b, e + 4), u32le(&b, e + 8)));
        }
        assert_eq!(tag[&256].2, w);
        assert_eq!(tag[&257].2, h);
        let (_, ns, so) = tag[&273];
        let (_, _, sc) = tag[&279];
        assert_eq!(ns, h.div_ceil(ROWS_PER_STRIP));
        let (_, icn, ico) = tag[&34675];
        assert_eq!(&b[ico as usize..(ico + icn) as usize], &icc[..]);
        let (_, n, off) = tag[&271];
        assert_eq!(&b[off as usize..(off + n) as usize], b"Nikon\0");
        let (_, n, off) = tag[&306];
        assert_eq!(&b[off as usize..(off + n) as usize], b"2023:01:02 03:04:05\0");
        let (_, n, off) = tag[&700];
        assert!(std::str::from_utf8(&b[off as usize..(off + n) as usize]).unwrap().contains("xmp:Rating"));
        let exif_at = tag[&34665].2 as usize;
        let ne = u16le(&b, exif_at) as usize;
        assert!(ne > 0 && (0..ne).any(|k| u16le(&b, exif_at + 2 + k * 12) == 0xA001));
        let mut back: Vec<u16> = Vec::new();
        for s in 0..ns as usize {
            let off = u32le(&b, so as usize + s * 4) as usize;
            let len = u32le(&b, sc as usize + s * 4) as usize;
            assert_eq!(off % 2, 0);
            let mut raw = Vec::new();
            ZlibDecoder::new(&b[off..off + len]).read_to_end(&mut raw).unwrap();
            let mut vals: Vec<u16> = raw.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            for row in vals.chunks_mut(w as usize * 3) {
                for i in 3..row.len() {
                    row[i] = row[i].wrapping_add(row[i - 3]);
                }
            }
            back.extend(vals);
        }
        assert_eq!(back, px);
    }
}
