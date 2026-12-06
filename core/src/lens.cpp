// Sửa lỗi ống kính bằng Lensfun: tối góc, quang sai màu ngang (TCA), méo hình.
//
// Hỗ trợ API Lensfun 0.3.x (bản phát hành ổn định, có trong apt/Homebrew/vcpkg).
// Nhánh API 0.3.95+/0.4 có sẵn nhưng chưa được kiểm thử.
#include "internal.h"

#include <algorithm>
#include <cmath>
#include <map>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

using rawka::set_err;

#ifndef RAWKA_HAVE_LENSFUN

extern "C" int rk_has_lensfun(void) { return 0; }
extern "C" int rk_lens_correct(float*, int32_t, int32_t, const rk_metadata*, int32_t, char* err, size_t err_len) {
    set_err(err, err_len, "bản build không có Lensfun");
    return RK_ERR_UNSUPPORTED;
}
extern "C" int rk_lens_find(const rk_metadata*, char* name, size_t name_len, char* err, size_t err_len) {
    if (name && name_len) name[0] = '\0';
    set_err(err, err_len, "bản build không có Lensfun");
    return RK_ERR_UNSUPPORTED;
}
extern "C" int rk_lens_source_window(const rk_metadata*, int32_t, int32_t, int32_t, int32_t, int32_t, int32_t, int32_t,
                                     int32_t*, char* err, size_t err_len) {
    set_err(err, err_len, "bản build không có Lensfun");
    return RK_ERR_UNSUPPORTED;
}
extern "C" int rk_lens_correct_region(const float*, int32_t, int32_t, int32_t, int32_t, int32_t, int32_t,
                                      const rk_metadata*, int32_t, int32_t, int32_t, int32_t, int32_t, float*, char* err,
                                      size_t err_len) {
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

// Kết quả tra cơ sở dữ liệu theo (hãng, máy, ống kính), giữ suốt đời chương trình. Xuất file
// gọi tra cứu hai lần cho mỗi dải 512 hàng; cache để không phải dò lại cả cơ sở dữ liệu.
struct LensMatch {
    const lfCamera** cams = nullptr;
    const lfLens** lenses = nullptr;
};
std::map<std::string, LensMatch> g_match_cache; // bảo vệ bởi g_lens_mutex

// Chạy f(đầu, cuối) trên các khoảng hàng [0, n) bằng nhiều luồng (mỗi luồng ít nhất `min_rows`).
// lfModifier chỉ đọc sau khi khởi tạo nên gọi song song được (darktable cũng làm vậy).
template <class F>
void parallel_rows(int n, int min_rows, F&& f) {
    unsigned hw = std::max(1u, std::min(std::thread::hardware_concurrency(), 32u));
    int threads = std::max(1, std::min(static_cast<int>(hw), n / std::max(1, min_rows)));
    if (threads == 1) {
        f(0, n);
        return;
    }
    const int chunk = (n + threads - 1) / threads;
    std::vector<std::thread> pool;
    for (int t = 1; t < threads; ++t) {
        int a = std::min(n, t * chunk), b = std::min(n, (t + 1) * chunk);
        if (a < b) pool.emplace_back([&f, a, b] { f(a, b); });
    }
    f(0, std::min(n, chunk));
    for (auto& th : pool) th.join();
}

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


namespace {

// Tra hồ sơ + dựng lfModifier cho ảnh kích thước w×h (toạ độ chuẩn hoá theo kích thước,
// nên dùng được cho cả ảnh xem trước thu nhỏ lẫn ảnh gốc).
struct LensSetup {
    const lfCamera** cams = nullptr;
    const lfLens** lenses = nullptr;
    const lfLens* lens = nullptr;
    lfModifier* mod = nullptr;
    int applied = 0;

    // cams/lenses thuộc g_match_cache, không giải phóng ở đây.
    ~LensSetup() { delete mod; }

    // RK_OK, RK_NO_PROFILE.
    int find(const rk_metadata* meta, char* err, size_t err_len) {
        if (!meta->lens[0]) {
            set_err(err, err_len, "file không có thông tin ống kính");
            return RK_NO_PROFILE;
        }
        {
            std::lock_guard<std::mutex> lock(g_lens_mutex);
            std::string key = std::string(meta->make) + '\x1f' + meta->model + '\x1f' + meta->lens;
            auto it = g_match_cache.find(key);
            if (it == g_match_cache.end()) {
                lfDatabase* db = database();
                LensMatch m;
                m.cams = db->FindCamerasExt(meta->make, meta->model, 0);
                const lfCamera* cam = m.cams ? m.cams[0] : nullptr;
                m.lenses = db->FindLenses(cam, nullptr, meta->lens, 0);
                it = g_match_cache.emplace(std::move(key), m).first;
            }
            cams = it->second.cams;
            lenses = it->second.lenses;
        }
        if (!lenses || !lenses[0]) {
            set_err(err, err_len, std::string("không có hồ sơ Lensfun cho: ") + meta->lens);
            return RK_NO_PROFILE;
        }
        lens = lenses[0];
        return RK_OK;
    }

    void build(const rk_metadata* meta, int32_t flags, int w, int h) {
        const lfCamera* cam = cams ? cams[0] : nullptr;
        float crop = cam ? cam->CropFactor : 1.0f;
        const float focal = meta->focal_mm > 0 ? meta->focal_mm : lens->MinFocal;
        const float aperture = meta->aperture > 0 ? meta->aperture : 8.0f;
        const float distance = 1000.0f;
#if LF_VERSION >= ((0 << 24) | (3 << 16) | (95 << 8))
        mod = new lfModifier(lens, focal, crop, w, h, LF_PF_F32, false);
        if (flags & RK_LENS_DISTORTION) applied |= mod->EnableDistortionCorrection();
        if (flags & RK_LENS_TCA) applied |= mod->EnableTCACorrection();
        if (flags & RK_LENS_VIGNETTING) applied |= mod->EnableVignettingCorrection(aperture, distance);
        if (flags & RK_LENS_DISTORTION) applied |= mod->EnableScaling(mod->GetAutoScale(false));
#else
        int lf_flags = 0;
        if (flags & RK_LENS_DISTORTION) lf_flags |= LF_MODIFY_DISTORTION | LF_MODIFY_SCALE;
        if (flags & RK_LENS_TCA) lf_flags |= LF_MODIFY_TCA;
        if (flags & RK_LENS_VIGNETTING) lf_flags |= LF_MODIFY_VIGNETTING;
        mod = new lfModifier(lens, crop, w, h);
        applied = mod->Initialize(lens, LF_PF_F32, focal, aperture, distance, 0.0f, lens->Type, lf_flags, false);
#endif
    }

    bool geometry() const { return applied & (LF_MODIFY_DISTORTION | LF_MODIFY_TCA | LF_MODIFY_SCALE); }
    bool vignetting() const { return applied & LF_MODIFY_VIGNETTING; }
};

// Toạ độ nguồn (3 kênh × (x,y)) của một hàng vùng đã sửa.
void row_coords(const LensSetup& ls, int rx, int y, int rw, float* coords) {
    if (ls.geometry() && ls.mod->ApplySubpixelGeometryDistortion(static_cast<float>(rx), static_cast<float>(y), rw, 1,
                                                                 coords))
        return;
    for (int x = 0; x < rw; ++x)
        for (int c = 0; c < 3; ++c) {
            coords[x * 6 + c * 2] = static_cast<float>(rx + x);
            coords[x * 6 + c * 2 + 1] = static_cast<float>(y);
        }
}

} // namespace

extern "C" int rk_lens_find(const rk_metadata* meta, char* name, size_t name_len, char* err, size_t err_len) {
    if (name && name_len) name[0] = '\0';
    if (!meta) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    LensSetup ls;
    int rc = ls.find(meta, err, err_len);
    if (rc != RK_OK) return rc;
    if (name && name_len) {
        std::string n = ls.lens->Model ? lf_mlstr_get(ls.lens->Model) : "";
        rawka::copy_str(name, name_len, n.c_str());
    }
    return RK_OK;
}

extern "C" int rk_lens_source_window(const rk_metadata* meta, int32_t flags, int32_t w, int32_t h, int32_t rx,
                                     int32_t ry, int32_t rw, int32_t rh, int32_t* out, char* err, size_t err_len) {
    if (!meta || !out || w <= 0 || h <= 0 || rw <= 0 || rh <= 0) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    LensSetup ls;
    int rc = ls.find(meta, err, err_len);
    if (rc != RK_OK) return rc;
    ls.build(meta, flags, w, h);
    float x0 = static_cast<float>(rx), y0 = static_cast<float>(ry);
    float x1 = static_cast<float>(rx + rw - 1), y1 = static_cast<float>(ry + rh - 1);
    if (ls.geometry()) {
        // Méo hình xuyên tâm đơn điệu: cực trị nằm trên biên vùng. Lấy mẫu cả bốn cạnh.
        std::vector<float> c(static_cast<size_t>(std::max(rw, rh)) * 6);
        x0 = y0 = 1e30f;
        x1 = y1 = -1e30f;
        auto acc = [&](int n) {
            for (int i = 0; i < n * 3; ++i) {
                x0 = std::min(x0, c[i * 2]);
                x1 = std::max(x1, c[i * 2]);
                y0 = std::min(y0, c[i * 2 + 1]);
                y1 = std::max(y1, c[i * 2 + 1]);
            }
        };
        row_coords(ls, rx, ry, rw, c.data());
        acc(rw);
        row_coords(ls, rx, ry + rh - 1, rw, c.data());
        acc(rw);
        for (int edge = 0; edge < 2; ++edge) {
            int x = edge ? rx + rw - 1 : rx;
            if (!ls.mod->ApplySubpixelGeometryDistortion(static_cast<float>(x), static_cast<float>(ry), 1, rh,
                                                         c.data()))
                continue;
            acc(rh);
        }
    }
    const int m = 3;
    out[0] = std::clamp(static_cast<int>(std::floor(x0)) - m, 0, w - 1);
    out[1] = std::clamp(static_cast<int>(std::floor(y0)) - m, 0, h - 1);
    out[2] = std::clamp(static_cast<int>(std::ceil(x1)) + m, 0, w - 1) - out[0] + 1;
    out[3] = std::clamp(static_cast<int>(std::ceil(y1)) + m, 0, h - 1) - out[1] + 1;
    return RK_OK;
}

extern "C" int rk_lens_correct_region(const float* src, int32_t sx, int32_t sy, int32_t sw, int32_t sh, int32_t w,
                                      int32_t h, const rk_metadata* meta, int32_t flags, int32_t rx, int32_t ry,
                                      int32_t rw, int32_t rh, float* dst, char* err, size_t err_len) {
    if (!src || !dst || !meta || w <= 0 || h <= 0 || sw <= 0 || sh <= 0 || rw <= 0 || rh <= 0) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    LensSetup ls;
    int rc = ls.find(meta, err, err_len);
    if (rc != RK_OK) return rc;
    ls.build(meta, flags, w, h);

    // Tối góc áp lên bản sao cửa sổ nguồn (toạ độ tuyệt đối sx, sy), trước khi lấy mẫu hình học.
    // Cả hai bước chia theo hàng cho nhiều luồng.
    std::vector<float> win(src, src + static_cast<size_t>(sw) * sh * 3);
    if (ls.vignetting()) {
        parallel_rows(sh, 16, [&](int a, int b) {
            ls.mod->ApplyColorModification(win.data() + static_cast<size_t>(a) * sw * 3, static_cast<float>(sx),
                                           static_cast<float>(sy + a), sw, b - a, LF_CR_3(RED, GREEN, BLUE),
                                           sw * 3 * static_cast<int>(sizeof(float)));
        });
    }
    parallel_rows(rh, 16, [&](int a, int b) {
        std::vector<float> coords(static_cast<size_t>(rw) * 6);
        for (int y = a; y < b; ++y) {
            row_coords(ls, rx, ry + y, rw, coords.data());
            float* row = dst + static_cast<size_t>(y) * rw * 3;
            for (int x = 0; x < rw; ++x) {
                const float* cxy = &coords[static_cast<size_t>(x) * 6];
                for (int c = 0; c < 3; ++c)
                    row[x * 3 + c] = sample(win, sw, sh, cxy[c * 2] - sx, cxy[c * 2 + 1] - sy, c);
            }
        }
    });
    return RK_OK;
}

#endif
