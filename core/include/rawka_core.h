/*
 * rawka_core.h — C API nhỏ gọn của lõi C++ Rawka.
 *
 * Quy ước:
 *  - Ảnh làm việc là RGB float xen kẽ (R,G,B,R,G,B,...), tuyến tính,
 *    không gian màu Rec.2020 tuyến tính (D65). 1.0 = điểm bão hoà cảm biến.
 *  - Hàm trả về 0 khi thành công, số âm khi lỗi; thông điệp lỗi (UTF-8)
 *    được ghi vào `err` (tối đa `err_len` byte, kể cả ký tự kết thúc).
 *  - Đường dẫn file là UTF-8 trên mọi nền tảng.
 *
 * API này cố ý chỉ dùng kiểu C thuần để binding Rust ổn định
 * (xem crates/rawka-sys/src/lib.rs).
 */
#ifndef RAWKA_CORE_H
#define RAWKA_CORE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RK_OK 0
#define RK_ERR_IO -1
#define RK_ERR_UNSUPPORTED -2
#define RK_ERR_DECODE -3
#define RK_ERR_NOMEM -4
#define RK_ERR_ARG -5
#define RK_NO_PROFILE 1 /* Lensfun: không có hồ sơ ống kính (không phải lỗi) */

typedef struct rk_image rk_image; /* opaque, giải phóng bằng rk_image_free */

typedef struct rk_metadata {
    char make[64];
    char model[64];
    char lens[128];
    float iso;
    float shutter_s;   /* thời gian phơi sáng, giây */
    float aperture;    /* số f */
    float focal_mm;
    int32_t width;     /* kích thước ảnh sau giải mã (đã xoay) */
    int32_t height;
    float wb_as_shot[3];      /* hệ số cân bằng trắng của máy (R,G,B; G=1) */
    float cam_to_rec2020[9];  /* ma trận camera RGB (đã cân trắng) -> Rec.2020, hàng trước */
    float xyz_to_cam[9];      /* ma trận màu của máy XYZ -> camera RGB gốc (chưa cân trắng), hàng
                                 trước; toàn 0 nếu không có (ảnh đơn sắc, máy 4 màu) */
} rk_metadata;

typedef struct rk_decode_options {
    int32_t half_size;   /* 1 = giải mã nửa kích thước (nhanh, cho xem trước) */
    int32_t demosaic;    /* 0 = mặc định (RCD), xem RK_DEMOSAIC_* */
    int32_t highlights;  /* RK_HIGHLIGHTS_CLIP (0) hoặc RK_HIGHLIGHTS_RECONSTRUCT */
} rk_decode_options;

/* Vùng cháy (kênh chạm mức bão hoà cảm biến):
 *  CLIP: cắt mọi kênh ở mức bão hoà của kênh bão hoà sớm nhất (1.0), vùng cháy trắng phẳng.
 *  RECONSTRUCT: giữ dữ liệu trên mức đó và dựng lại kênh bị cắt (rk_reconstruct_highlights);
 *  giá trị có thể vượt 1.0. Vùng không cháy giống hệt CLIP. */
#define RK_HIGHLIGHTS_CLIP 0
#define RK_HIGHLIGHTS_RECONSTRUCT 1

/* Bayer: RCD là thuật toán riêng của Rawka (core/src/demosaic_rcd.cpp), các thuật toán
 * còn lại của LibRaw. X-Trans (Fujifilm) luôn dùng Markesteijn 3 lượt của LibRaw. */
#define RK_DEMOSAIC_DEFAULT 0 /* = RCD */
#define RK_DEMOSAIC_AHD 1
#define RK_DEMOSAIC_DHT 2
#define RK_DEMOSAIC_RCD 3
#define RK_DEMOSAIC_DCB 4
#define RK_DEMOSAIC_AAHD 5

/* Phiên bản lõi, ví dụ "0.1.0 (LibRaw 0.21.2, lcms 2.14, Lensfun 0.3.4)". */
const char* rk_version(void);

/* Giải mã file RAW thành ảnh tuyến tính Rec.2020. */
int rk_decode_file(const char* path_utf8, const rk_decode_options* opts,
                   rk_image** out_image, rk_metadata* out_meta,
                   char* err, size_t err_len);

/*
 * Như rk_decode_file nhưng ghi ảnh vào bộ đệm do người gọi cấp, tránh một lần sao chép toàn
 * ảnh (ảnh 45 MP dạng float ~540 MB). `alloc(ctx, n)` phải trả con trỏ tới ít nhất n float (hoặc
 * NULL nếu hết bộ nhớ); được gọi đúng một lần, sau khi dữ liệu RAW đã giải mã và LibRaw đã
 * giải phóng bộ nhớ của nó. Khi trả RK_OK, bộ đệm chứa *out_width × *out_height × 3 float.
 */
typedef float* (*rk_alloc_fn)(void* ctx, size_t n_floats);
int rk_decode_file_alloc(const char* path_utf8, const rk_decode_options* opts, rk_alloc_fn alloc, void* alloc_ctx,
                         int32_t* out_width, int32_t* out_height, rk_metadata* out_meta, char* err, size_t err_len);

/*
 * Dựng lại kênh bị cắt ở vùng cháy, tại chỗ. rgb: camera RGB tuyến tính đã cân trắng (chưa nhân
 * ma trận màu), w*h*3 float; clip[c]: mức bão hoà của kênh c. Trả về số điểm cháy đã xử lý.
 */
int64_t rk_reconstruct_highlights(float* rgb, int32_t w, int32_t h, const float clip[3]);

void rk_image_free(rk_image* img);
int32_t rk_image_width(const rk_image* img);
int32_t rk_image_height(const rk_image* img);
/* Con trỏ tới width*height*3 float; thuộc sở hữu của img. */
float* rk_image_data(rk_image* img);

/*
 * Sửa lỗi ống kính (méo hình, quang sai màu, tối góc) bằng Lensfun, xem rk_lens_correct_region.
 * flags: tổ hợp RK_LENS_*.
 */
#define RK_LENS_DISTORTION 1
#define RK_LENS_TCA 2
#define RK_LENS_VIGNETTING 4
/*
 * Tra hồ sơ ống kính. Ghi tên ống kính khớp trong Lensfun vào `name`.
 * Trả về RK_OK, RK_NO_PROFILE hoặc RK_ERR_UNSUPPORTED.
 */
int rk_lens_find(const rk_metadata* meta, char* name, size_t name_len, char* err, size_t err_len);

/*
 * Sửa lỗi ống kính theo vùng (dùng cho xem 100% và xuất theo dải).
 *
 * Ảnh gốc có kích thước w×h. Vùng đã sửa cần tính là [rx, rx+rw) × [ry, ry+rh).
 * rk_lens_source_window cho biết cửa sổ ảnh gốc cần đọc: out = {x, y, rộng, cao}, đã kẹp
 * trong ảnh. rk_lens_correct_region đọc cửa sổ đó (src trỏ tới điểm (sx, sy), kích thước
 * sw×sh, RGB xen kẽ, có thể đã qua giảm nhiễu) và ghi rw*rh*3 float vào dst.
 */
int rk_lens_source_window(const rk_metadata* meta, int32_t flags, int32_t w, int32_t h, int32_t rx, int32_t ry,
                          int32_t rw, int32_t rh, int32_t* out, char* err, size_t err_len);
int rk_lens_correct_region(const float* src, int32_t sx, int32_t sy, int32_t sw, int32_t sh, int32_t w, int32_t h,
                           const rk_metadata* meta, int32_t flags, int32_t rx, int32_t ry, int32_t rw, int32_t rh,
                           float* dst, char* err, size_t err_len);

/* 1 nếu bản build có Lensfun. */
int rk_has_lensfun(void);

/* Không gian màu đầu ra khi xuất file. */
#define RK_SPACE_SRGB 0
#define RK_SPACE_DISPLAY_P3 1
#define RK_SPACE_ADOBE_RGB 2
#define RK_SPACE_PROPHOTO 3

/*
 * Chuyển Rec.2020 tuyến tính (float, đã tone-map; kẹp về 0..1) sang không gian `space`
 * (RK_SPACE_*) bằng LittleCMS, colorimetric tương đối. bits = 8 (dst: pixel_count*3 byte) hoặc
 * 16 (dst: pixel_count*3 uint16_t, thứ tự byte của máy). An toàn khi gọi song song.
 */
int rk_rec2020_to_output(const float* src, void* dst, size_t pixel_count, int32_t space, int32_t bits,
                         char* err, size_t err_len);

/* Như rk_rec2020_to_output với sRGB 8-bit. */
int rk_rec2020_to_srgb8(const float* src, uint8_t* dst, size_t pixel_count,
                        char* err, size_t err_len);

/* Ghi hồ sơ ICC của không gian `space` vào buf. Trả về số byte cần (gọi với buf=NULL để hỏi
 * kích thước), 0 nếu `space` không hợp lệ. Ngày trong header cố định để file xuất ổn định. */
size_t rk_output_icc(int32_t space, uint8_t* buf, size_t cap);
/*
 * Ảnh RGB 8-bit (ảnh mẫu JPEG/PNG) -> Rec.2020 tuyến tính (float, D65) bằng LittleCMS.
 * `icc` là hồ sơ nhúng trong file (NULL/0 hoặc không phải hồ sơ RGB thì coi là sRGB).
 * dst: pixel_count*3 float. Trả RK_OK; hồ sơ hỏng thì cũng dùng sRGB.
 */
int rk_rgb8_to_rec2020(const uint8_t* icc, size_t icc_len, const uint8_t* src, float* dst, size_t pixel_count,
                       char* err, size_t err_len);

/* = rk_output_icc(RK_SPACE_SRGB, ...) */
size_t rk_srgb_icc(uint8_t* buf, size_t cap);

/*
 * Ảnh xem trước nhúng trong file RAW (cho thư viện ảnh). Không giải mã dữ liệu cảm biến.
 *
 * Chọn ảnh nhúng nhỏ nhất có cạnh dài >= min_edge (không có thì lấy ảnh lớn nhất). Kết quả là
 * JPEG nguyên bản (RK_THUMB_JPEG) hoặc điểm ảnh 8-bit (RK_THUMB_RGB8/GRAY8, kích thước trong
 * thumb_width/height). Ảnh nhúng chưa xoay theo hướng máy: xoay theo `flip`.
 * Bộ đệm *out_data giải phóng bằng rk_buffer_free.
 * Trả về RK_NO_THUMB nếu file không có ảnh nhúng (info vẫn có metadata).
 */
#define RK_NO_THUMB 2
#define RK_THUMB_JPEG 1
#define RK_THUMB_RGB8 2
#define RK_THUMB_GRAY8 3

typedef struct rk_thumb_info {
    char make[64];
    char model[64];
    char lens[128];
    float iso;
    float shutter_s;
    float aperture;
    float focal_mm;
    int64_t timestamp;    /* thời điểm chụp, giây Unix (0 nếu không rõ) */
    int32_t width;        /* kích thước ảnh RAW đã xoay theo hướng máy */
    int32_t height;
    int32_t flip;         /* hướng của LibRaw: 0 giữ nguyên, 3 xoay 180°, 5 xoay trái 90°, 6 xoay phải 90° */
    int32_t format;       /* RK_THUMB_* */
    int32_t thumb_width;  /* chỉ với RK_THUMB_RGB8/GRAY8 */
    int32_t thumb_height;
} rk_thumb_info;

int rk_read_thumbnail(const char* path_utf8, int32_t min_edge, uint8_t** out_data, size_t* out_len,
                      rk_thumb_info* info, char* err, size_t err_len);
void rk_buffer_free(uint8_t* buf);

/* Chỉ đọc metadata (như rk_read_thumbnail nhưng không lấy ảnh nhúng; các trường thumb_* = 0). */
int rk_read_info(const char* path_utf8, rk_thumb_info* info, char* err, size_t err_len);

/* Thời điểm Unix -> "YYYY:MM:DD HH:MM:SS" theo giờ địa phương (dạng ngày giờ EXIF). LibRaw đọc
 * ngày chụp bằng mktime (giờ địa phương) nên hàm này cho lại đúng chuỗi trong file RAW.
 * Trả về 0 nếu thành công; `buf` cần ít nhất 20 byte. */
int rk_local_datetime(int64_t unix_seconds, char* buf, size_t buf_len);

#ifdef __cplusplus
}
#endif

#endif /* RAWKA_CORE_H */
