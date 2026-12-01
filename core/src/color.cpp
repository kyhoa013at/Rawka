// Quản lý màu bằng LittleCMS 2.
//
// Ảnh làm việc là Rec.2020 tuyến tính; khi xuất file ta chuyển sang sRGB 8-bit.
// Sau này: xuất Display P3 / Adobe RGB / ProPhoto, soft-proofing, hồ sơ màn hình.
#include "internal.h"

#include <lcms2.h>

#include <algorithm>
#include <mutex>

using rawka::set_err;

namespace {

cmsHPROFILE make_rec2020_linear() {
    cmsCIExyY d65 = {0.3127, 0.3290, 1.0};
    cmsCIExyYTRIPLE prim = {
        {0.708, 0.292, 1.0},
        {0.170, 0.797, 1.0},
        {0.131, 0.046, 1.0},
    };
    cmsToneCurve* lin = cmsBuildGamma(nullptr, 1.0);
    cmsToneCurve* curves[3] = {lin, lin, lin};
    cmsHPROFILE p = cmsCreateRGBProfile(&d65, &prim, curves);
    cmsFreeToneCurve(lin);
    return p;
}

struct Transforms {
    cmsHTRANSFORM to_srgb8 = nullptr;
};

Transforms& transforms() {
    static Transforms t;
    static std::once_flag once;
    std::call_once(once, [] {
        cmsHPROFILE in = make_rec2020_linear();
        cmsHPROFILE out = cmsCreate_sRGBProfile();
        if (in && out) {
            // NOCACHE: cmsDoTransform an toàn khi gọi song song từ nhiều luồng.
            t.to_srgb8 = cmsCreateTransform(in, TYPE_RGB_FLT, out, TYPE_RGB_8, INTENT_RELATIVE_COLORIMETRIC,
                                            cmsFLAGS_NOCACHE | cmsFLAGS_BLACKPOINTCOMPENSATION);
        }
        if (in) cmsCloseProfile(in);
        if (out) cmsCloseProfile(out);
    });
    return t;
}

} // namespace

extern "C" int rk_rec2020_to_srgb8(const float* src, uint8_t* dst, size_t pixel_count, char* err, size_t err_len) {
    if (!src || !dst) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    cmsHTRANSFORM xf = transforms().to_srgb8;
    if (!xf) {
        set_err(err, err_len, "không tạo được transform LittleCMS");
        return RK_ERR_DECODE;
    }
    // LittleCMS nhận float 0..1; kẹp giá trị trước theo từng khối để tiết kiệm bộ nhớ.
    constexpr size_t kChunk = 64 * 1024;
    std::vector<float> buf(std::min(pixel_count, kChunk) * 3);
    for (size_t off = 0; off < pixel_count; off += kChunk) {
        size_t n = std::min(kChunk, pixel_count - off);
        for (size_t i = 0; i < n * 3; ++i) buf[i] = std::clamp(src[off * 3 + i], 0.0f, 1.0f);
        cmsDoTransform(xf, buf.data(), dst + off * 3, static_cast<cmsUInt32Number>(n));
    }
    return RK_OK;
}

extern "C" size_t rk_srgb_icc(uint8_t* buf, size_t cap) {
    cmsHPROFILE p = cmsCreate_sRGBProfile();
    if (!p) return 0;
    cmsUInt32Number size = 0;
    cmsSaveProfileToMem(p, nullptr, &size);
    if (buf && cap >= size) cmsSaveProfileToMem(p, buf, &size);
    cmsCloseProfile(p);
    return size;
}
