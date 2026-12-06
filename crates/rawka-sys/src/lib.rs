//! Binding FFI thô tới `core/include/rawka_core.h` và một lớp bọc an toàn mỏng.
//!
//! API C nhỏ nên được khai báo bằng tay (không cần bindgen/libclang khi build,
//! giúp build trên Windows đơn giản hơn). Khi đổi header, cập nhật file này.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fmt;

pub mod ffi {
    use super::*;

    pub const RK_OK: c_int = 0;
    pub const RK_ERR_IO: c_int = -1;
    pub const RK_ERR_UNSUPPORTED: c_int = -2;
    pub const RK_ERR_DECODE: c_int = -3;
    pub const RK_ERR_NOMEM: c_int = -4;
    pub const RK_ERR_ARG: c_int = -5;
    pub const RK_NO_PROFILE: c_int = 1;
    pub const RK_NO_THUMB: c_int = 2;

    pub const RK_THUMB_JPEG: i32 = 1;
    pub const RK_THUMB_RGB8: i32 = 2;
    pub const RK_THUMB_GRAY8: i32 = 3;

    pub const RK_LENS_DISTORTION: i32 = 1;
    pub const RK_LENS_TCA: i32 = 2;
    pub const RK_LENS_VIGNETTING: i32 = 4;

    pub const RK_DEMOSAIC_DEFAULT: i32 = 0;
    pub const RK_DEMOSAIC_AHD: i32 = 1;
    pub const RK_DEMOSAIC_DHT: i32 = 2;
    pub const RK_DEMOSAIC_RCD: i32 = 3;
    pub const RK_DEMOSAIC_DCB: i32 = 4;
    pub const RK_DEMOSAIC_AAHD: i32 = 5;

    #[repr(C)]
    pub struct rk_image {
        _private: [u8; 0],
    }

    /// Cấp bộ đệm `n` float cho ảnh giải mã (xem rk_decode_file_alloc).
    #[allow(non_camel_case_types)]
    pub type rk_alloc_fn = unsafe extern "C" fn(ctx: *mut c_void, n: usize) -> *mut f32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct rk_metadata {
        pub make: [c_char; 64],
        pub model: [c_char; 64],
        pub lens: [c_char; 128],
        pub iso: f32,
        pub shutter_s: f32,
        pub aperture: f32,
        pub focal_mm: f32,
        pub width: i32,
        pub height: i32,
        pub wb_as_shot: [f32; 3],
        pub cam_to_rec2020: [f32; 9],
        pub xyz_to_cam: [f32; 9],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct rk_thumb_info {
        pub make: [c_char; 64],
        pub model: [c_char; 64],
        pub lens: [c_char; 128],
        pub iso: f32,
        pub shutter_s: f32,
        pub aperture: f32,
        pub focal_mm: f32,
        pub timestamp: i64,
        pub width: i32,
        pub height: i32,
        pub flip: i32,
        pub format: i32,
        pub thumb_width: i32,
        pub thumb_height: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct rk_decode_options {
        pub half_size: i32,
        pub demosaic: i32,
        pub highlights: i32,
    }

    pub const RK_HIGHLIGHTS_CLIP: i32 = 0;
    pub const RK_HIGHLIGHTS_RECONSTRUCT: i32 = 1;

    extern "C" {
        pub fn rk_version() -> *const c_char;
        pub fn rk_decode_file(
            path_utf8: *const c_char,
            opts: *const rk_decode_options,
            out_image: *mut *mut rk_image,
            out_meta: *mut rk_metadata,
            err: *mut c_char,
            err_len: usize,
        ) -> c_int;
        pub fn rk_decode_file_alloc(
            path_utf8: *const c_char,
            opts: *const rk_decode_options,
            alloc: rk_alloc_fn,
            alloc_ctx: *mut c_void,
            out_width: *mut i32,
            out_height: *mut i32,
            out_meta: *mut rk_metadata,
            err: *mut c_char,
            err_len: usize,
        ) -> c_int;
        pub fn rk_reconstruct_highlights(rgb: *mut f32, w: i32, h: i32, clip: *const f32) -> i64;
        pub fn rk_image_free(img: *mut rk_image);
        pub fn rk_image_width(img: *const rk_image) -> i32;
        pub fn rk_image_height(img: *const rk_image) -> i32;
        pub fn rk_image_data(img: *mut rk_image) -> *mut f32;
        pub fn rk_has_lensfun() -> c_int;
        pub fn rk_lens_find(
            meta: *const rk_metadata,
            name: *mut c_char,
            name_len: usize,
            err: *mut c_char,
            err_len: usize,
        ) -> c_int;
        pub fn rk_lens_source_window(
            meta: *const rk_metadata,
            flags: i32,
            w: i32,
            h: i32,
            rx: i32,
            ry: i32,
            rw: i32,
            rh: i32,
            out: *mut i32,
            err: *mut c_char,
            err_len: usize,
        ) -> c_int;
        pub fn rk_lens_correct_region(
            src: *const f32,
            sx: i32,
            sy: i32,
            sw: i32,
            sh: i32,
            w: i32,
            h: i32,
            meta: *const rk_metadata,
            flags: i32,
            rx: i32,
            ry: i32,
            rw: i32,
            rh: i32,
            dst: *mut f32,
            err: *mut c_char,
            err_len: usize,
        ) -> c_int;
        pub fn rk_rec2020_to_srgb8(
            src: *const f32,
            dst: *mut u8,
            pixel_count: usize,
            err: *mut c_char,
            err_len: usize,
        ) -> c_int;
        pub fn rk_srgb_icc(buf: *mut u8, cap: usize) -> usize;
        pub fn rk_rec2020_to_output(
            src: *const f32,
            dst: *mut std::ffi::c_void,
            pixel_count: usize,
            space: i32,
            bits: i32,
            err: *mut c_char,
            err_len: usize,
        ) -> c_int;
        pub fn rk_output_icc(space: i32, buf: *mut u8, cap: usize) -> usize;
        pub fn rk_rgb8_to_rec2020(
            icc: *const u8,
            icc_len: usize,
            src: *const u8,
            dst: *mut f32,
            pixel_count: usize,
            err: *mut c_char,
            err_len: usize,
        ) -> c_int;
        pub fn rk_read_thumbnail(
            path: *const c_char,
            min_edge: i32,
            out_data: *mut *mut u8,
            out_len: *mut usize,
            info: *mut rk_thumb_info,
            err: *mut c_char,
            err_len: usize,
        ) -> c_int;
        pub fn rk_buffer_free(buf: *mut u8);
        pub fn rk_read_info(path: *const c_char, info: *mut rk_thumb_info, err: *mut c_char, err_len: usize) -> c_int;
        pub fn rk_local_datetime(unix_seconds: i64, buf: *mut c_char, buf_len: usize) -> c_int;
    }
}

/// Lỗi trả về từ lõi C++.
#[derive(Debug, Clone)]
pub struct CoreError {
    pub code: i32,
    pub message: String,
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (mã {})", self.message, self.code)
    }
}
impl std::error::Error for CoreError {}

struct ErrBuf([c_char; 512]);
impl ErrBuf {
    fn new() -> Self {
        ErrBuf([0; 512])
    }
    fn ptr(&mut self) -> *mut c_char {
        self.0.as_mut_ptr()
    }
    fn into_error(self, code: c_int) -> CoreError {
        // SAFETY: lõi luôn ghi chuỗi kết thúc bằng NUL (buffer khởi tạo toàn 0).
        let msg = unsafe { CStr::from_ptr(self.0.as_ptr()) }.to_string_lossy().into_owned();
        CoreError { code, message: if msg.is_empty() { "lỗi không rõ".into() } else { msg } }
    }
}

fn cstr_field(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

/// Metadata của ảnh RAW (đã chuyển sang kiểu Rust).
#[derive(Debug, Clone, Default)]
pub struct Metadata {
    pub make: String,
    pub model: String,
    pub lens: String,
    pub iso: f32,
    pub shutter_s: f32,
    pub aperture: f32,
    pub focal_mm: f32,
    pub width: u32,
    pub height: u32,
    pub wb_as_shot: [f32; 3],
    pub cam_to_rec2020: [f32; 9],
    /// Ma trận màu của máy XYZ -> camera RGB gốc (hàng trước), toàn 0 nếu không có.
    pub xyz_to_cam: [f32; 9],
    raw: Option<RawMeta>,
}

#[derive(Clone, Copy)]
struct RawMeta(ffi::rk_metadata);
impl fmt::Debug for RawMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("rk_metadata")
    }
}

impl From<ffi::rk_metadata> for Metadata {
    fn from(m: ffi::rk_metadata) -> Self {
        Metadata {
            make: cstr_field(&m.make),
            model: cstr_field(&m.model),
            lens: cstr_field(&m.lens),
            iso: m.iso,
            shutter_s: m.shutter_s,
            aperture: m.aperture,
            focal_mm: m.focal_mm,
            width: m.width.max(0) as u32,
            height: m.height.max(0) as u32,
            wb_as_shot: m.wb_as_shot,
            cam_to_rec2020: m.cam_to_rec2020,
            xyz_to_cam: m.xyz_to_cam,
            raw: Some(RawMeta(m)),
        }
    }
}

/// Thuật toán demosaic (cảm biến Bayer; X-Trans luôn dùng Markesteijn 3 lượt).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Demosaic {
    /// Mặc định của lõi (= RCD).
    #[default]
    Default,
    /// Ratio Corrected Demosaicing, cài đặt riêng của Rawka: ít viền màu, ít răng cưa.
    Rcd,
    Ahd,
    Dht,
    Dcb,
    Aahd,
}

#[derive(Debug, Clone, Copy)]
pub struct DecodeOptions {
    pub half_size: bool,
    pub demosaic: Demosaic,
    /// Dựng lại kênh bị cắt ở vùng cháy (giá trị có thể vượt 1.0). Tắt = cắt về trắng phẳng.
    pub reconstruct_highlights: bool,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        DecodeOptions { half_size: false, demosaic: Demosaic::default(), reconstruct_highlights: true }
    }
}

/// Dựng lại kênh bị cắt ở vùng cháy, tại chỗ (xem rawka_core.h). `rgb`: camera RGB tuyến tính đã
/// cân trắng, `clip[c]`: mức bão hoà của kênh c. Trả về số điểm cháy.
pub fn reconstruct_highlights(rgb: &mut [f32], width: u32, height: u32, clip: [f32; 3]) -> u64 {
    assert_eq!(rgb.len(), width as usize * height as usize * 3, "kích thước ảnh không khớp");
    unsafe { ffi::rk_reconstruct_highlights(rgb.as_mut_ptr(), width as i32, height as i32, clip.as_ptr()) as u64 }
}

/// Ảnh tuyến tính Rec.2020, RGB float xen kẽ.
pub struct LinearImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

impl LinearImage {
    pub fn pixel_count(&self) -> usize {
        self.width as usize * self.height as usize
    }
}

/// Chuỗi phiên bản lõi và các thư viện.
pub fn version() -> String {
    // SAFETY: trả về chuỗi tĩnh kết thúc NUL.
    unsafe { CStr::from_ptr(ffi::rk_version()) }.to_string_lossy().into_owned()
}

pub fn has_lensfun() -> bool {
    unsafe { ffi::rk_has_lensfun() != 0 }
}

/// Giải mã file RAW.
pub fn decode_file(path: &str, opts: DecodeOptions) -> Result<(LinearImage, Metadata), CoreError> {
    let cpath = CString::new(path)
        .map_err(|_| CoreError { code: ffi::RK_ERR_ARG, message: "đường dẫn chứa NUL".into() })?;
    let copts = ffi::rk_decode_options {
        half_size: opts.half_size as i32,
        demosaic: match opts.demosaic {
            Demosaic::Default => ffi::RK_DEMOSAIC_DEFAULT,
            Demosaic::Ahd => ffi::RK_DEMOSAIC_AHD,
            Demosaic::Dht => ffi::RK_DEMOSAIC_DHT,
            Demosaic::Rcd => ffi::RK_DEMOSAIC_RCD,
            Demosaic::Dcb => ffi::RK_DEMOSAIC_DCB,
            Demosaic::Aahd => ffi::RK_DEMOSAIC_AAHD,
        },
        highlights: if opts.reconstruct_highlights { ffi::RK_HIGHLIGHTS_RECONSTRUCT } else { ffi::RK_HIGHLIGHTS_CLIP },
    };
    // Lõi C++ ghi thẳng vào Vec do Rust cấp (không sao chép lại toàn ảnh).
    unsafe extern "C" fn alloc(ctx: *mut c_void, n: usize) -> *mut f32 {
        // SAFETY: ctx là &mut Vec<f32> truyền vào dưới đây, chỉ dùng trong lời gọi này.
        let buf = unsafe { &mut *(ctx as *mut Vec<f32>) };
        if buf.try_reserve_exact(n).is_err() {
            return std::ptr::null_mut();
        }
        buf.as_mut_ptr()
    }
    let mut buf: Vec<f32> = Vec::new();
    let (mut w, mut h) = (0i32, 0i32);
    // SAFETY: rk_metadata là POD, toàn 0 là hợp lệ.
    let mut meta: ffi::rk_metadata = unsafe { std::mem::zeroed() };
    let mut err = ErrBuf::new();
    let rc = unsafe {
        ffi::rk_decode_file_alloc(
            cpath.as_ptr(),
            &copts,
            alloc,
            &mut buf as *mut Vec<f32> as *mut c_void,
            &mut w,
            &mut h,
            &mut meta,
            err.ptr(),
            512,
        )
    };
    if rc != ffi::RK_OK {
        return Err(err.into_error(rc));
    }
    let len = w.max(0) as usize * h.max(0) as usize * 3;
    if buf.capacity() < len {
        return Err(CoreError { code: ffi::RK_ERR_DECODE, message: "lõi không cấp bộ đệm ảnh".into() });
    }
    // SAFETY: khi trả RK_OK, lõi đã ghi đủ w*h*3 float vào bộ đệm (xem rawka_core.h).
    unsafe { buf.set_len(len) };
    Ok((LinearImage { width: w as u32, height: h as u32, data: buf }, meta.into()))
}

/// Vùng chữ nhật theo điểm ảnh: x, y, rộng, cao.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

fn raw_meta(meta: &Metadata) -> Option<ffi::rk_metadata> {
    meta.raw.map(|RawMeta(m)| m)
}

/// Tra hồ sơ Lensfun. `Ok(Some(tên ống kính))` nếu có hồ sơ, `Ok(None)` nếu không có.
pub fn lens_find(meta: &Metadata) -> Result<Option<String>, CoreError> {
    let Some(raw) = raw_meta(meta) else { return Ok(None) };
    let mut name = [0 as c_char; 256];
    let mut err = ErrBuf::new();
    let rc = unsafe { ffi::rk_lens_find(&raw, name.as_mut_ptr(), name.len(), err.ptr(), 512) };
    match rc {
        ffi::RK_OK => Ok(Some(cstr_field(&name))),
        ffi::RK_NO_PROFILE => Ok(None),
        _ => Err(err.into_error(rc)),
    }
}

/// Cửa sổ ảnh gốc (kích thước `w`×`h`) cần đọc để tính vùng `region` của ảnh đã sửa ống kính.
/// `Ok(None)` khi không có hồ sơ.
pub fn lens_source_window(
    meta: &Metadata,
    flags: i32,
    w: u32,
    h: u32,
    region: Rect,
) -> Result<Option<Rect>, CoreError> {
    let Some(raw) = raw_meta(meta) else { return Ok(None) };
    let mut out = [0i32; 4];
    let mut err = ErrBuf::new();
    let rc = unsafe {
        ffi::rk_lens_source_window(
            &raw,
            flags,
            w as i32,
            h as i32,
            region.x,
            region.y,
            region.w,
            region.h,
            out.as_mut_ptr(),
            err.ptr(),
            512,
        )
    };
    match rc {
        ffi::RK_OK => Ok(Some(Rect { x: out[0], y: out[1], w: out[2], h: out[3] })),
        ffi::RK_NO_PROFILE => Ok(None),
        _ => Err(err.into_error(rc)),
    }
}

/// Sửa lỗi ống kính cho vùng `region`, đọc từ cửa sổ `win` (dữ liệu `src`, RGB xen kẽ)
/// của ảnh gốc kích thước `w`×`h`. Trả về `region.w*region.h*3` float, hoặc `None` nếu
/// không có hồ sơ.
pub fn lens_correct_region(
    src: &[f32],
    win: Rect,
    w: u32,
    h: u32,
    meta: &Metadata,
    flags: i32,
    region: Rect,
) -> Result<Option<Vec<f32>>, CoreError> {
    let Some(raw) = raw_meta(meta) else { return Ok(None) };
    if win.w <= 0 || win.h <= 0 || src.len() < win.w as usize * win.h as usize * 3 || region.w <= 0 || region.h <= 0 {
        return Err(CoreError { code: ffi::RK_ERR_ARG, message: "kích thước vùng không hợp lệ".into() });
    }
    let mut dst = vec![0f32; region.w as usize * region.h as usize * 3];
    let mut err = ErrBuf::new();
    let rc = unsafe {
        ffi::rk_lens_correct_region(
            src.as_ptr(),
            win.x,
            win.y,
            win.w,
            win.h,
            w as i32,
            h as i32,
            &raw,
            flags,
            region.x,
            region.y,
            region.w,
            region.h,
            dst.as_mut_ptr(),
            err.ptr(),
            512,
        )
    };
    match rc {
        ffi::RK_OK => Ok(Some(dst)),
        ffi::RK_NO_PROFILE => Ok(None),
        _ => Err(err.into_error(rc)),
    }
}

/// Rec.2020 tuyến tính (0..1) -> sRGB 8-bit qua LittleCMS.
pub fn rec2020_to_srgb8(src: &[f32]) -> Result<Vec<u8>, CoreError> {
    let mut dst = vec![0u8; src.len() / 3 * 3];
    rec2020_to_srgb8_into(src, &mut dst)?;
    Ok(dst)
}

/// Như `rec2020_to_srgb8`, ghi vào `dst` (cùng số điểm ảnh với `src`). An toàn khi gọi song song
/// từ nhiều luồng (transform LittleCMS tạo với `cmsFLAGS_NOCACHE`).
pub fn rec2020_to_srgb8_into(src: &[f32], dst: &mut [u8]) -> Result<(), CoreError> {
    let n = src.len() / 3;
    if dst.len() != n * 3 {
        return Err(CoreError { code: ffi::RK_ERR_ARG, message: "kích thước bộ đệm không khớp".into() });
    }
    let mut err = ErrBuf::new();
    let rc = unsafe { ffi::rk_rec2020_to_srgb8(src.as_ptr(), dst.as_mut_ptr(), n, err.ptr(), 512) };
    if rc != ffi::RK_OK {
        return Err(err.into_error(rc));
    }
    Ok(())
}

/// Hồ sơ ICC sRGB để nhúng vào file xuất.
pub fn srgb_icc() -> Vec<u8> {
    output_icc(OutputSpace::Srgb)
}

/// Không gian màu của file xuất.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputSpace {
    #[default]
    Srgb,
    DisplayP3,
    AdobeRgb,
    ProPhoto,
}

impl OutputSpace {
    fn code(self) -> i32 {
        match self {
            OutputSpace::Srgb => 0,
            OutputSpace::DisplayP3 => 1,
            OutputSpace::AdobeRgb => 2,
            OutputSpace::ProPhoto => 3,
        }
    }
}

/// Hồ sơ ICC của `space` để nhúng vào file xuất.
pub fn output_icc(space: OutputSpace) -> Vec<u8> {
    let size = unsafe { ffi::rk_output_icc(space.code(), std::ptr::null_mut(), 0) };
    let mut buf = vec![0u8; size];
    if size > 0 {
        unsafe { ffi::rk_output_icc(space.code(), buf.as_mut_ptr(), size) };
    }
    buf
}

fn to_output(
    src: &[f32],
    dst: *mut std::ffi::c_void,
    dst_len: usize,
    space: OutputSpace,
    bits: i32,
) -> Result<(), CoreError> {
    let n = src.len() / 3;
    if dst_len != n * 3 {
        return Err(CoreError { code: ffi::RK_ERR_ARG, message: "kích thước bộ đệm không khớp".into() });
    }
    let mut err = ErrBuf::new();
    let rc = unsafe { ffi::rk_rec2020_to_output(src.as_ptr(), dst, n, space.code(), bits, err.ptr(), 512) };
    if rc != ffi::RK_OK {
        return Err(err.into_error(rc));
    }
    Ok(())
}

/// Rec.2020 tuyến tính (0..1) -> `space` 8-bit (cùng số điểm ảnh). An toàn khi gọi song song.
pub fn rec2020_to_output8_into(src: &[f32], dst: &mut [u8], space: OutputSpace) -> Result<(), CoreError> {
    to_output(src, dst.as_mut_ptr().cast(), dst.len(), space, 8)
}

/// Rec.2020 tuyến tính (0..1) -> `space` 16-bit (cùng số điểm ảnh). An toàn khi gọi song song.
pub fn rec2020_to_output16_into(src: &[f32], dst: &mut [u16], space: OutputSpace) -> Result<(), CoreError> {
    to_output(src, dst.as_mut_ptr().cast(), dst.len(), space, 16)
}

/// Ảnh RGB 8-bit xen kẽ (ảnh mẫu JPEG/PNG) -> Rec.2020 tuyến tính, theo hồ sơ ICC nhúng
/// (`None`, hồ sơ hỏng hoặc không phải RGB: coi là sRGB).
pub fn rgb8_to_rec2020(icc: Option<&[u8]>, src: &[u8]) -> Result<Vec<f32>, CoreError> {
    let n = src.len() / 3;
    let mut dst = vec![0f32; n * 3];
    let (ip, il) = icc.map_or((std::ptr::null(), 0), |b| (b.as_ptr(), b.len()));
    let mut err = ErrBuf::new();
    let rc = unsafe { ffi::rk_rgb8_to_rec2020(ip, il, src.as_ptr(), dst.as_mut_ptr(), n, err.ptr(), 512) };
    if rc != ffi::RK_OK {
        return Err(err.into_error(rc));
    }
    Ok(dst)
}

/// Thông tin đọc nhanh từ file RAW cho thư viện ảnh (không giải mã dữ liệu cảm biến).
#[derive(Debug, Clone, Default)]
pub struct ThumbInfo {
    pub make: String,
    pub model: String,
    pub lens: String,
    pub iso: f32,
    pub shutter_s: f32,
    pub aperture: f32,
    pub focal_mm: f32,
    /// Thời điểm chụp, giây Unix (0 nếu không rõ).
    pub timestamp: i64,
    /// Kích thước ảnh RAW (đã xoay theo hướng máy).
    pub width: u32,
    pub height: u32,
    /// Hướng ảnh theo quy ước LibRaw: 0, 3 (180°), 5 (trái 90°), 6 (phải 90°).
    pub flip: i32,
}

/// Ảnh xem trước nhúng trong file RAW.
#[derive(Debug, Clone)]
pub enum EmbeddedPreview {
    /// JPEG nguyên bản.
    Jpeg(Vec<u8>),
    /// Điểm ảnh 8-bit, `channels` là 1 hoặc 3.
    Pixels { width: u32, height: u32, channels: u8, data: Vec<u8> },
}

/// Đọc ảnh xem trước nhúng + metadata. `Ok((info, None))` nếu file không có ảnh nhúng.
fn thumb_info(raw: &ffi::rk_thumb_info) -> ThumbInfo {
    ThumbInfo {
        make: cstr_field(&raw.make),
        model: cstr_field(&raw.model),
        lens: cstr_field(&raw.lens),
        iso: raw.iso,
        shutter_s: raw.shutter_s,
        aperture: raw.aperture,
        focal_mm: raw.focal_mm,
        timestamp: raw.timestamp,
        width: raw.width.max(0) as u32,
        height: raw.height.max(0) as u32,
        flip: raw.flip,
    }
}

/// Chỉ đọc metadata của file RAW (nhanh: không giải mã, không lấy ảnh nhúng).
pub fn read_info(path: &str) -> Result<ThumbInfo, CoreError> {
    let cpath = CString::new(path)
        .map_err(|_| CoreError { code: ffi::RK_ERR_ARG, message: "đường dẫn chứa NUL".into() })?;
    // SAFETY: rk_thumb_info là POD, toàn 0 là hợp lệ.
    let mut raw: ffi::rk_thumb_info = unsafe { std::mem::zeroed() };
    let mut err = ErrBuf::new();
    let rc = unsafe { ffi::rk_read_info(cpath.as_ptr(), &mut raw, err.ptr(), 512) };
    if rc != ffi::RK_OK {
        return Err(err.into_error(rc));
    }
    Ok(thumb_info(&raw))
}

/// Thời điểm Unix -> chuỗi ngày giờ EXIF "YYYY:MM:DD HH:MM:SS" theo giờ địa phương.
pub fn local_datetime(unix_seconds: i64) -> Option<String> {
    let mut buf = [0 as c_char; 32];
    let rc = unsafe { ffi::rk_local_datetime(unix_seconds, buf.as_mut_ptr(), buf.len()) };
    (rc == ffi::RK_OK).then(|| cstr_field(&buf))
}

pub fn read_thumbnail(path: &str, min_edge: u32) -> Result<(ThumbInfo, Option<EmbeddedPreview>), CoreError> {
    let cpath = CString::new(path)
        .map_err(|_| CoreError { code: ffi::RK_ERR_ARG, message: "đường dẫn chứa NUL".into() })?;
    let mut data: *mut u8 = std::ptr::null_mut();
    let mut len = 0usize;
    // SAFETY: rk_thumb_info là POD, toàn 0 là hợp lệ.
    let mut raw: ffi::rk_thumb_info = unsafe { std::mem::zeroed() };
    let mut err = ErrBuf::new();
    let rc = unsafe {
        ffi::rk_read_thumbnail(
            cpath.as_ptr(),
            min_edge.min(i32::MAX as u32) as i32,
            &mut data,
            &mut len,
            &mut raw,
            err.ptr(),
            512,
        )
    };
    let bytes = if data.is_null() {
        None
    } else {
        // SAFETY: lõi cấp phát `len` byte, sao chép rồi trả lại cho lõi giải phóng.
        let v = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
        unsafe { ffi::rk_buffer_free(data) };
        Some(v)
    };
    if rc != ffi::RK_OK && rc != ffi::RK_NO_THUMB {
        return Err(err.into_error(rc));
    }
    let info = thumb_info(&raw);
    let preview = match (rc, bytes) {
        (ffi::RK_OK, Some(b)) => match raw.format {
            ffi::RK_THUMB_JPEG => Some(EmbeddedPreview::Jpeg(b)),
            ffi::RK_THUMB_RGB8 | ffi::RK_THUMB_GRAY8 => {
                let (w, h) = (raw.thumb_width.max(0) as u32, raw.thumb_height.max(0) as u32);
                let channels = if raw.format == ffi::RK_THUMB_RGB8 { 3 } else { 1 };
                (b.len() >= w as usize * h as usize * channels as usize).then_some(EmbeddedPreview::Pixels {
                    width: w,
                    height: h,
                    channels,
                    data: b,
                })
            }
            _ => None,
        },
        _ => None,
    };
    Ok((info, preview))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_mentions_libraw() {
        assert!(version().contains("LibRaw"));
    }

    #[test]
    fn icc_profile_is_valid() {
        let icc = srgb_icc();
        assert!(icc.len() > 128);
        assert_eq!(&icc[36..40], b"acsp");
    }

    #[test]
    fn lcms_white_and_black() {
        let out = rec2020_to_srgb8(&[1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.18, 0.18, 0.18]).unwrap();
        assert_eq!(&out[0..3], &[255, 255, 255]);
        assert_eq!(&out[3..6], &[0, 0, 0]);
        // 18% xám tuyến tính ~ 118 trong sRGB.
        assert!((out[6] as i32 - 118).abs() <= 2, "{:?}", &out[6..9]);
    }

    #[test]
    fn rgb8_srgb_to_rec2020_roundtrip() {
        // Không hồ sơ = sRGB: trắng -> 1, xám 118 ~ 18%, đỏ sRGB nằm trong Rec.2020 (dương hết).
        let v = rgb8_to_rec2020(None, &[255, 255, 255, 118, 118, 118, 255, 0, 0]).unwrap();
        for c in &v[0..3] {
            assert!((c - 1.0).abs() < 0.01, "{v:?}");
        }
        assert!((v[4] - 0.18).abs() < 0.01, "{v:?}");
        assert!(v[6] > v[7] && v[7] > 0.0 && v[8] > 0.0, "{v:?}");
        // Hồ sơ sRGB nhúng cho cùng kết quả; hồ sơ rác bị bỏ qua.
        let icc = srgb_icc();
        let w = rgb8_to_rec2020(Some(&icc), &[118, 118, 118]).unwrap();
        assert!((w[1] - v[4]).abs() < 0.003);
        let junk = rgb8_to_rec2020(Some(&[7u8; 300]), &[118, 118, 118]).unwrap();
        assert!((junk[1] - v[4]).abs() < 1e-6);
    }

    #[test]
    fn decode_missing_file_errors() {
        assert!(decode_file("/khong/ton/tai.cr2", DecodeOptions::default()).is_err());
    }

    /// Vùng sáng hình tròn: sáng nhất ở tâm, kênh lục (hệ số cân trắng nhỏ nhất) cháy ở 1.0 trước,
    /// đỏ và lam còn nguyên (mức bão hoà 2.0).
    fn bright_disk(w: u32, h: u32) -> (Vec<f32>, Vec<f32>) {
        let (mut truth, mut img) = (Vec::new(), Vec::new());
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (x as f32 - w as f32 / 2.0, y as f32 - h as f32 / 2.0);
                let l = 1.6 * (-(dx * dx + dy * dy) / 300.0).exp() + 0.05;
                let px = [0.9 * l, 1.0 * l, 0.8 * l];
                truth.extend_from_slice(&px);
                img.extend_from_slice(&[px[0].min(2.0), px[1].min(1.0), px[2].min(2.0)]);
            }
        }
        (truth, img)
    }

    #[test]
    fn reconstruct_highlights_recovers_clipped_green() {
        let (w, h) = (64, 64);
        let (truth, mut img) = bright_disk(w, h);
        let before = img.clone();
        let n = reconstruct_highlights(&mut img, w, h, [2.0, 1.0, 2.0]);
        assert!(n > 0);
        let centre = ((h / 2 * w + w / 2) * 3) as usize;
        // Tâm: lục thật 1.65, bị cắt còn 1.0; sau khôi phục phải vượt xa 1.0 và gần giá trị thật.
        let g = img[centre + 1];
        assert!(g > 1.4 && g < 1.9, "lục ở tâm = {g} (thật {})", truth[centre + 1]);
        // Tỉ lệ màu ở tâm gần đúng (không còn ngả hồng/tím do thiếu lục).
        let (r, b) = (img[centre], img[centre + 2]);
        assert!((g / r - 1.0 / 0.9).abs() < 0.15, "lục/đỏ = {}", g / r);
        assert!((g / b - 1.0 / 0.8).abs() < 0.2, "lục/lam = {}", g / b);
        // Điểm không cháy giữ nguyên; điểm cháy không bao giờ giảm.
        for (i, (a, o)) in img.iter().zip(&before).enumerate() {
            assert!(a >= o, "điểm {i} giảm");
            let px = i / 3 * 3;
            if before[px + 1] < 0.98 && before[px] < 1.96 && before[px + 2] < 1.96 {
                assert_eq!(a, o, "điểm không cháy {i} bị đổi");
            }
        }
    }

    #[test]
    fn output_spaces() {
        let spaces = [OutputSpace::Srgb, OutputSpace::DisplayP3, OutputSpace::AdobeRgb, OutputSpace::ProPhoto];
        // Trắng -> trắng, đen -> đen ở mọi không gian, cả 8 và 16 bit.
        let src = [1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut greens = Vec::new();
        for sp in spaces {
            let icc = output_icc(sp);
            assert!(icc.len() > 128 && &icc[36..40] == b"acsp", "{sp:?}");
            assert_eq!(output_icc(sp), icc, "ICC phải ổn định giữa các lần gọi");
            let mut d8 = [0u8; 9];
            rec2020_to_output8_into(&src, &mut d8, sp).unwrap();
            let mut d16 = [0u16; 9];
            rec2020_to_output16_into(&src, &mut d16, sp).unwrap();
            assert!(d8[..3].iter().all(|v| *v >= 254) && d8[3..6].iter().all(|v| *v <= 1), "{sp:?} {d8:?}");
            assert!(d16[..3].iter().all(|v| *v >= 65000) && d16[3..6].iter().all(|v| *v <= 300), "{sp:?} {d16:?}");
            greens.push(d16[6..9].to_vec());
        }
        // Lục Rec.2020 nằm ngoài sRGB: không gian càng rộng thì lục càng ít bị "bão hoà" (R, B
        // của nó càng nhỏ so với sRGB bị cắt), ProPhoto chứa gần trọn.
        assert_eq!(rec2020_to_srgb8(&src).unwrap(), {
            let mut d = vec![0u8; 9];
            rec2020_to_output8_into(&src, &mut d, OutputSpace::Srgb).unwrap();
            d
        });
        assert!(greens[1][1] > 60000 && greens[3][1] < greens[0][1], "{greens:?}");
    }

    #[test]
    fn reconstruct_highlights_noop_without_clipping() {
        let mut img: Vec<f32> = (0..16 * 16 * 3).map(|i| (i % 97) as f32 / 200.0).collect();
        let before = img.clone();
        assert_eq!(reconstruct_highlights(&mut img, 16, 16, [1.0, 1.0, 1.0]), 0);
        assert_eq!(img, before);
    }
}
