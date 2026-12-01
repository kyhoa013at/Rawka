// Sửa lỗi ống kính bằng Lensfun: tối góc, quang sai màu ngang (TCA), méo hình.
//
// Hỗ trợ API Lensfun 0.3.x (bản phát hành ổn định, có trong apt/Homebrew/vcpkg).
// Nhánh API 0.3.95+/0.4 có sẵn nhưng chưa được kiểm thử.
#include "internal.h"

#include <algorithm>
#include <cmath>
#include <mutex>

using rawka::set_err;

#ifndef RAWKA_HAVE_LENSFUN

extern "C" int rk_has_lensfun(void) { return 0; }
extern "C" int rk_lens_correct(float*, int32_t, int32_t, const rk_metadata*, int32_t, char* err, size_t err_len) {
    set_err(err, err_len, "bản build không có Lensfun");
    return RK_ERR_UNSUPPORTED;
}

#else

#include <lensfun.h>

namespace {

lfDatabase* database() {
    static lfDatabase* db = nullptr;
    static std::once_flag once;
    std::call_once(once, [] {
        db = new lfDatabase();
        if (db->Load() != LF_NO_ERROR) {
            // Vẫn dùng được nếu chỉ một phần DB tải lỗi; FindLenses sẽ trả rỗng nếu trống.
        }
    });
    return db;
}

std::mutex g_lens_mutex; // lfDatabase không đảm bảo an toàn luồng

inline float sample(const std::vector<float>& src, int w, int h, float x, float y, int c) {
    x = std::clamp(x, 0.0f, static_cast<float>(w - 1));
    y = std::clamp(y, 0.0f, static_cast<float>(h - 1));
    int x0 = static_cast<int>(x), y0 = static_cast<int>(y);
    int x1 = std::min(x0 + 1, w - 1), y1 = std::min(y0 + 1, h - 1);
    float fx = x - x0, fy = y - y0;
    auto at = [&](int xx, int yy) { return src[(static_cast<size_t>(yy) * w + xx) * 3 + c]; };
    float a = at(x0, y0) + (at(x1, y0) - at(x0, y0)) * fx;
    float b = at(x0, y1) + (at(x1, y1) - at(x0, y1)) * fx;
    return a + (b - a) * fy;
}

} // namespace

extern "C" int rk_has_lensfun(void) { return 1; }

extern "C" int rk_lens_correct(float* rgb, int32_t w, int32_t h, const rk_metadata* meta, int32_t flags, char* err,
                               size_t err_len) {
    if (!rgb || !meta || w <= 0 || h <= 0) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    if (!meta->lens[0]) {
        set_err(err, err_len, "file không có thông tin ống kính");
        return RK_NO_PROFILE;
    }

    std::lock_guard<std::mutex> lock(g_lens_mutex);
    lfDatabase* db = database();

    const lfCamera** cams = db->FindCamerasExt(meta->make, meta->model, 0);
    const lfCamera* cam = cams ? cams[0] : nullptr;
    float crop = cam ? cam->CropFactor : 1.0f;
    const lfLens** lenses = db->FindLenses(cam, nullptr, meta->lens, 0);
    if (!lenses) {
        lf_free(cams);
        set_err(err, err_len, std::string("không có hồ sơ Lensfun cho: ") + meta->lens);
        return RK_NO_PROFILE;
    }
    const lfLens* lens = lenses[0];
    const float focal = meta->focal_mm > 0 ? meta->focal_mm : lens->MinFocal;
    const float aperture = meta->aperture > 0 ? meta->aperture : 8.0f;
    const float distance = 1000.0f; // không biết khoảng cách lấy nét -> vô cực

#if LF_VERSION >= ((0 << 24) | (3 << 16) | (95 << 8))
    lfModifier mod(lens, focal, crop, w, h, LF_PF_F32, false);
    int applied = 0;
    if (flags & RK_LENS_DISTORTION) applied |= mod.EnableDistortionCorrection();
    if (flags & RK_LENS_TCA) applied |= mod.EnableTCACorrection();
    if (flags & RK_LENS_VIGNETTING) applied |= mod.EnableVignettingCorrection(aperture, distance);
    if (flags & RK_LENS_DISTORTION) applied |= mod.EnableScaling(mod.GetAutoScale(false));
#else
    int lf_flags = 0;
    if (flags & RK_LENS_DISTORTION) lf_flags |= LF_MODIFY_DISTORTION | LF_MODIFY_SCALE;
    if (flags & RK_LENS_TCA) lf_flags |= LF_MODIFY_TCA;
    if (flags & RK_LENS_VIGNETTING) lf_flags |= LF_MODIFY_VIGNETTING;
    lfModifier mod(lens, crop, w, h);
    // scale = 0 -> tự phóng để không lộ viền đen sau khi sửa méo.
    int applied = mod.Initialize(lens, LF_PF_F32, focal, aperture, distance, 0.0f, lens->Type, lf_flags, false);
#endif

    // 1) Tối góc: sửa tại chỗ trên dữ liệu tuyến tính.
    if (applied & LF_MODIFY_VIGNETTING) {
        mod.ApplyColorModification(rgb, 0.0f, 0.0f, w, h, LF_CR_3(RED, GREEN, BLUE),
                                   w * 3 * static_cast<int>(sizeof(float)));
    }

    // 2) Hình học + TCA: lấy mẫu lại từng kênh.
    if (applied & (LF_MODIFY_DISTORTION | LF_MODIFY_TCA | LF_MODIFY_SCALE)) {
        std::vector<float> src(rgb, rgb + static_cast<size_t>(w) * h * 3);
        std::vector<float> coords(static_cast<size_t>(w) * 2 * 3);
        for (int y = 0; y < h; ++y) {
            if (!mod.ApplySubpixelGeometryDistortion(0.0f, static_cast<float>(y), w, 1, coords.data())) break;
            float* row = rgb + static_cast<size_t>(y) * w * 3;
            for (int x = 0; x < w; ++x) {
                const float* cxy = &coords[static_cast<size_t>(x) * 6];
                for (int c = 0; c < 3; ++c) row[x * 3 + c] = sample(src, w, h, cxy[c * 2], cxy[c * 2 + 1], c);
            }
        }
    }

    lf_free(lenses);
    lf_free(cams);
    return RK_OK;
}

#endif
