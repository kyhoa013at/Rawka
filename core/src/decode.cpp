// Giải mã RAW bằng LibRaw -> ảnh float tuyến tính Rec.2020.
//
// Pipeline hiện tại (MVP):
//   LibRaw unpack -> trừ mức đen, cân trắng "as shot", demosaic (RCD của Rawka
//   qua callback interpolate_bayer, hoặc AHD/DHT/DCB/AAHD của LibRaw)
//   -> xuất camera RGB tuyến tính 16-bit (output_color = 0, gamma 1)
//   -> ma trận màu (camera -> sRGB của LibRaw, rồi sRGB -> Rec.2020) trong float.
//
// Làm ma trận màu ở đây (thay vì để LibRaw) giúp không bị cắt gam màu và là chỗ
// sẽ cắm hồ sơ DNG/DCP (ForwardMatrix, HueSatMap, LookTable) sau này.
#include "internal.h"
#include "demosaic.h"

#include <libraw.h>

#include <algorithm>
#include <memory>
#include <new>
#include <thread>
#include <vector>

#ifdef _WIN32
#include <windows.h>
#endif

namespace rawka {
const char* libraw_version_string() { return LibRaw::version(); }
} // namespace rawka

using rawka::set_err;

namespace {

// LibRaw giữ `callbacks` ở phạm vi protected: lớp con để gắn demosaic riêng.
class RkLibRaw : public LibRaw {
  public:
    RkLibRaw() : LibRaw(0) {}
    void use_rcd() { callbacks.interpolate_bayer_cb = &RkLibRaw::rcd_cb; }

  private:
    static void rcd_cb(void* ctx) {
        auto* self = static_cast<RkLibRaw*>(ctx);
        auto& d = self->imgdata;
        rawka::BayerView v{d.image, static_cast<int>(d.sizes.width), static_cast<int>(d.sizes.height),
                           d.idata.filters};
        // RCD cần Bayer 3 màu chu kỳ 2x2; mẫu lạ (CMYG, Leaf 8 hàng...) thì dùng AHD.
        bool bayer2x2 = d.idata.colors == 3;
        for (int r = 0; r < 8 && bayer2x2; ++r)
            for (int c = 0; c < 2; ++c)
                if (v.fc(r, c) != v.fc(r % 2, c) || v.fc(r, c) > 2) bayer2x2 = false;
        if (bayer2x2)
            rawka::demosaic_rcd(v);
        else
            self->ahd_interpolate();
    }
};

int open_utf8(LibRaw& lr, const char* path) {
#ifdef _WIN32
    int n = MultiByteToWideChar(CP_UTF8, 0, path, -1, nullptr, 0);
    if (n <= 0) return LIBRAW_IO_ERROR;
    std::wstring w(static_cast<size_t>(n), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, path, -1, w.data(), n);
    return lr.open_file(w.c_str());
#else
    return lr.open_file(path);
#endif
}

int map_err(int code) {
    switch (code) {
    case LIBRAW_FILE_UNSUPPORTED: return RK_ERR_UNSUPPORTED;
    case LIBRAW_IO_ERROR: return RK_ERR_IO;
    case LIBRAW_UNSUFFICIENT_MEMORY: return RK_ERR_NOMEM;
    default: return RK_ERR_DECODE;
    }
}

template <class F>
void parallel_pixels(size_t n, F run) {
    constexpr size_t kMinPerThread = 1 << 20;
    size_t threads = std::min<size_t>(std::max(1u, std::thread::hardware_concurrency()), 32);
    threads = std::max<size_t>(1, std::min(threads, n / kMinPerThread));
    std::vector<std::thread> pool;
    const size_t chunk = (n + threads - 1) / threads;
    for (size_t t = 1; t < threads; ++t) pool.emplace_back(run, std::min(n, t * chunk), std::min(n, (t + 1) * chunk));
    run(0, std::min(n, chunk));
    for (auto& th : pool) th.join();
}

// 16-bit -> float, nhân `scale` (chưa nhân ma trận màu).
void convert_to_camera(const uint16_t* src, size_t n, float scale, float* dst) {
    const float k = scale / 65535.0f;
    parallel_pixels(n, [=](size_t a, size_t b) {
        for (size_t i = a * 3; i < b * 3; ++i) dst[i] = src[i] * k;
    });
}

// Nhân ma trận màu tại chỗ.
void apply_matrix(float* rgb, size_t n, const float M[9]) {
    parallel_pixels(n, [=](size_t a, size_t b) {
        for (size_t i = a; i < b; ++i) {
            float* p = rgb + i * 3;
            const float r = p[0], g = p[1], bl = p[2];
            p[0] = M[0] * r + M[1] * g + M[2] * bl;
            p[1] = M[3] * r + M[4] * g + M[5] * bl;
            p[2] = M[6] * r + M[7] * g + M[8] * bl;
        }
    });
}

// Nhân ma trận 3×3 cho từng điểm ảnh 16-bit -> float, chia theo hàng cho nhiều luồng.
void convert_to_float(const uint16_t* src, int colors, size_t n, const float M[9], float* dst) {
    const float k = 1.0f / 65535.0f;
    auto run = [=](size_t a, size_t b) {
        if (colors == 3) {
            for (size_t i = a; i < b; ++i) {
                float r = src[i * 3] * k, g = src[i * 3 + 1] * k, bl = src[i * 3 + 2] * k;
                dst[i * 3 + 0] = M[0] * r + M[1] * g + M[2] * bl;
                dst[i * 3 + 1] = M[3] * r + M[4] * g + M[5] * bl;
                dst[i * 3 + 2] = M[6] * r + M[7] * g + M[8] * bl;
            }
        } else {
            for (size_t i = a; i < b; ++i) dst[i * 3] = dst[i * 3 + 1] = dst[i * 3 + 2] = src[i] * k;
        }
    };
    parallel_pixels(n, run);
}

// Giải mã chung cho rk_decode_file và rk_decode_file_alloc.
//
// Đỉnh bộ nhớ: LibRaw giữ ảnh 4 kênh 16-bit (8 byte/điểm) + ảnh xuất 3 kênh 16-bit (6 byte/điểm);
// ảnh float là 12 byte/điểm. LibRaw được giải phóng (sau khi lấy hết metadata) trước khi cấp ảnh
// float, nên đỉnh là max(8 + 6, 6 + 12) = 18 byte/điểm thay vì 26.
int decode_impl(const char* path, const rk_decode_options* opts, rk_alloc_fn alloc, void* alloc_ctx,
                int32_t* out_w, int32_t* out_h, rk_metadata* out_meta, char* err, size_t err_len) {
    std::unique_ptr<RkLibRaw> lr(new (std::nothrow) RkLibRaw());
    if (!lr) {
        set_err(err, err_len, "hết bộ nhớ");
        return RK_ERR_NOMEM;
    }

    auto& p = lr->imgdata.params;
    p.output_color = 0;     // camera RGB, tự làm ma trận màu bằng float
    p.gamm[0] = 1.0;        // tuyến tính
    p.gamm[1] = 1.0;
    p.no_auto_bright = 1;
    p.output_bps = 16;
    p.use_camera_wb = 1;
    p.use_camera_matrix = 1;
    // Khôi phục vùng cháy: LibRaw không cắt (chế độ 1 = "unclip") và chuẩn hoá cân trắng theo
    // hệ số lớn nhất, nên mọi kênh vừa trong 16-bit; ta tự nhân lại cho đúng phơi sáng.
    const bool reconstruct = opts && opts->highlights == RK_HIGHLIGHTS_RECONSTRUCT;
    p.highlight = reconstruct ? 1 : 0;
    p.half_size = opts && opts->half_size ? 1 : 0;
    int dm = opts ? opts->demosaic : RK_DEMOSAIC_DEFAULT;
    switch (dm) {
    case RK_DEMOSAIC_AHD: p.user_qual = 3; break;
    case RK_DEMOSAIC_DHT: p.user_qual = 11; break;
    case RK_DEMOSAIC_DCB: p.user_qual = 4; break;
    case RK_DEMOSAIC_AAHD: p.user_qual = 12; break;
    default: // RCD (mặc định). X-Trans không qua callback Bayer -> Markesteijn 3 lượt.
        p.user_qual = 3;
        lr->use_rcd();
        break;
    }

    int rc = open_utf8(*lr, path);
    if (rc != LIBRAW_SUCCESS) {
        set_err(err, err_len, std::string("không mở được file: ") + libraw_strerror(rc));
        return map_err(rc);
    }
    if ((rc = lr->unpack()) != LIBRAW_SUCCESS) {
        set_err(err, err_len, std::string("unpack lỗi: ") + libraw_strerror(rc));
        return map_err(rc);
    }
    if ((rc = lr->dcraw_process()) != LIBRAW_SUCCESS) {
        set_err(err, err_len, std::string("xử lý lỗi: ") + libraw_strerror(rc));
        return map_err(rc);
    }
    libraw_processed_image_t* mem = lr->dcraw_make_mem_image(&rc);
    if (!mem) {
        set_err(err, err_len, std::string("tạo ảnh lỗi: ") + libraw_strerror(rc));
        return map_err(rc);
    }
    std::unique_ptr<libraw_processed_image_t, void (*)(libraw_processed_image_t*)> mem_guard(
        mem, [](libraw_processed_image_t* m) { LibRaw::dcraw_clear_mem(m); });

    if (mem->type != LIBRAW_IMAGE_BITMAP || mem->bits != 16 || (mem->colors != 3 && mem->colors != 1)) {
        set_err(err, err_len, "định dạng ảnh giải mã không được hỗ trợ");
        return RK_ERR_UNSUPPORTED;
    }

    // Ma trận camera RGB (đã cân trắng) -> Rec.2020. Ảnh một kênh không qua ma trận.
    float M[9];
    const auto& c = lr->imgdata.color;
    const bool have_matrix = mem->colors == 3 && lr->imgdata.idata.colors >= 3;
    rawka::Mat3 rgb_cam{};
    for (int i = 0; i < 3; ++i)
        for (int j = 0; j < 3; ++j) rgb_cam.m[i * 3 + j] = have_matrix ? c.rgb_cam[i][j] : (i == j ? 1.0 : 0.0);
    rawka::Mat3 cam_to_2020 = have_matrix ? rawka::kSrgbToRec2020 * rgb_cam : rgb_cam;
    for (int i = 0; i < 9; ++i) M[i] = static_cast<float>(cam_to_2020.m[i]);

    if (out_meta) {
        std::memset(out_meta, 0, sizeof(*out_meta));
        const auto& id = lr->imgdata.idata;
        const auto& o = lr->imgdata.other;
        rawka::copy_str(out_meta->make, sizeof(out_meta->make), id.make);
        rawka::copy_str(out_meta->model, sizeof(out_meta->model), id.model);
        const char* lens = lr->imgdata.lens.Lens;
        if ((!lens || !lens[0]) && lr->imgdata.lens.makernotes.Lens[0]) lens = lr->imgdata.lens.makernotes.Lens;
        rawka::copy_str(out_meta->lens, sizeof(out_meta->lens), lens);
        out_meta->iso = o.iso_speed;
        out_meta->shutter_s = o.shutter;
        out_meta->aperture = o.aperture;
        out_meta->focal_mm = o.focal_len;
        out_meta->width = mem->width;
        out_meta->height = mem->height;
        float g = c.cam_mul[1] > 0 ? c.cam_mul[1] : 1.0f;
        for (int i = 0; i < 3; ++i) out_meta->wb_as_shot[i] = c.cam_mul[i] > 0 ? c.cam_mul[i] / g : 1.0f;
        for (int i = 0; i < 9; ++i) out_meta->cam_to_rec2020[i] = M[i];
        if (have_matrix && lr->imgdata.idata.colors == 3)
            for (int i = 0; i < 3; ++i)
                for (int j = 0; j < 3; ++j) out_meta->xyz_to_cam[i * 3 + j] = c.cam_xyz[i][j];
    }

    // Khôi phục vùng cháy: sau xử lý, pre_mul đã chia cho hệ số lớn nhất (max = 1); kênh c bão hoà
    // ở 65535·pre_mul[c]. Nhân 1/min(pre_mul) để kênh bão hoà sớm nhất lại ở 1.0 như chế độ cắt.
    float hl_scale = 1.0f, clip[3] = {1.0f, 1.0f, 1.0f};
    const bool do_reconstruct = reconstruct && mem->colors == 3;
    if (do_reconstruct) {
        float dmin = 1e30f;
        for (int i = 0; i < 4; ++i)
            if (c.pre_mul[i] > 0) dmin = std::min(dmin, c.pre_mul[i]);
        if (dmin > 0 && dmin < 1e30f) {
            hl_scale = 1.0f / dmin;
            for (int i = 0; i < 3; ++i) clip[i] = c.pre_mul[i] > 0 ? c.pre_mul[i] * hl_scale : 1.0f;
        }
    }

    // Đã lấy đủ metadata: giải phóng bộ nhớ của LibRaw trước khi cấp ảnh float.
    lr.reset();

    const size_t n = static_cast<size_t>(mem->width) * mem->height;
    float* dst = alloc(alloc_ctx, n * 3);
    if (!dst) {
        set_err(err, err_len, "hết bộ nhớ khi cấp phát ảnh");
        return RK_ERR_NOMEM;
    }
    const auto* px16 = reinterpret_cast<const uint16_t*>(mem->data);
    if (do_reconstruct) {
        convert_to_camera(px16, n, hl_scale, dst);
        rk_reconstruct_highlights(dst, mem->width, mem->height, clip);
        apply_matrix(dst, n, M);
    } else {
        convert_to_float(px16, mem->colors, n, M, dst);
    }
    *out_w = mem->width;
    *out_h = mem->height;
    return RK_OK;
}

float* alloc_rk_image(void* ctx, size_t n) {
    try {
        auto* img = static_cast<rk_image*>(ctx);
        img->rgb.resize(n);
        return img->rgb.data();
    } catch (const std::bad_alloc&) {
        return nullptr;
    }
}

} // namespace

extern "C" int rk_decode_file(const char* path, const rk_decode_options* opts, rk_image** out_image,
                              rk_metadata* out_meta, char* err, size_t err_len) {
    if (!path || !out_image) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    *out_image = nullptr;
    std::unique_ptr<rk_image> img(new (std::nothrow) rk_image());
    if (!img) {
        set_err(err, err_len, "hết bộ nhớ");
        return RK_ERR_NOMEM;
    }
    int rc = decode_impl(path, opts, alloc_rk_image, img.get(), &img->width, &img->height, out_meta, err, err_len);
    if (rc != RK_OK) return rc;
    *out_image = img.release();
    return RK_OK;
}

extern "C" int rk_decode_file_alloc(const char* path, const rk_decode_options* opts, rk_alloc_fn alloc,
                                    void* alloc_ctx, int32_t* out_width, int32_t* out_height, rk_metadata* out_meta,
                                    char* err, size_t err_len) {
    if (!path || !alloc || !out_width || !out_height) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    *out_width = *out_height = 0;
    return decode_impl(path, opts, alloc, alloc_ctx, out_width, out_height, out_meta, err, err_len);
}
