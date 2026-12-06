// Quản lý màu bằng LittleCMS 2.
//
// Ảnh làm việc là Rec.2020 tuyến tính; khi xuất file ta chuyển sang không gian màu đầu ra
// (sRGB, Display P3, Adobe RGB, ProPhoto) 8 hoặc 16 bit, và nhúng hồ sơ ICC tương ứng.
#include "internal.h"

#include <lcms2.h>

#include <algorithm>
#include <array>
#include <mutex>
#include <vector>

using rawka::set_err;

namespace {

constexpr int kSpaces = 4;

cmsHPROFILE make_rgb(const cmsCIExyY& white, const cmsCIExyYTRIPLE& prim, cmsToneCurve* trc, const char* desc) {
    cmsToneCurve* curves[3] = {trc, trc, trc};
    cmsHPROFILE p = cmsCreateRGBProfile(&white, &prim, curves);
    if (p && desc) {
        cmsMLU* mlu = cmsMLUalloc(nullptr, 1);
        cmsMLUsetASCII(mlu, "en", "US", desc);
        cmsWriteTag(p, cmsSigProfileDescriptionTag, mlu);
        cmsMLUfree(mlu);
        cmsMLU* cprt = cmsMLUalloc(nullptr, 1);
        cmsMLUsetASCII(cprt, "en", "US", "No copyright, use freely");
        cmsWriteTag(p, cmsSigCopyrightTag, cprt);
        cmsMLUfree(cprt);
    }
    return p;
}

cmsHPROFILE make_rec2020_linear() {
    cmsCIExyY d65 = {0.3127, 0.3290, 1.0};
    cmsCIExyYTRIPLE prim = {{0.708, 0.292, 1.0}, {0.170, 0.797, 1.0}, {0.131, 0.046, 1.0}};
    cmsToneCurve* lin = cmsBuildGamma(nullptr, 1.0);
    cmsHPROFILE p = make_rgb(d65, prim, lin, nullptr);
    cmsFreeToneCurve(lin);
    return p;
}

// Hàm truyền sRGB (IEC 61966-2-1), dùng cho sRGB và Display P3.
cmsToneCurve* srgb_trc() {
    const cmsFloat64Number params[5] = {2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045};
    return cmsBuildParametricToneCurve(nullptr, 4, params);
}

// Hồ sơ đầu ra theo RK_SPACE_*.
cmsHPROFILE make_output(int space) {
    switch (space) {
    case RK_SPACE_SRGB: return cmsCreate_sRGBProfile();
    case RK_SPACE_DISPLAY_P3: {
        cmsCIExyY d65 = {0.3127, 0.3290, 1.0};
        cmsCIExyYTRIPLE prim = {{0.680, 0.320, 1.0}, {0.265, 0.690, 1.0}, {0.150, 0.060, 1.0}};
        cmsToneCurve* trc = srgb_trc();
        cmsHPROFILE p = make_rgb(d65, prim, trc, "Display P3 (Rawka)");
        cmsFreeToneCurve(trc);
        return p;
    }
    case RK_SPACE_ADOBE_RGB: {
        cmsCIExyY d65 = {0.3127, 0.3290, 1.0};
        cmsCIExyYTRIPLE prim = {{0.640, 0.330, 1.0}, {0.210, 0.710, 1.0}, {0.150, 0.060, 1.0}};
        cmsToneCurve* trc = cmsBuildGamma(nullptr, 563.0 / 256.0);
        cmsHPROFILE p = make_rgb(d65, prim, trc, "Adobe RGB (1998) compatible (Rawka)");
        cmsFreeToneCurve(trc);
        return p;
    }
    case RK_SPACE_PROPHOTO: {
        cmsCIExyY d50 = {0.3457, 0.3585, 1.0};
        cmsCIExyYTRIPLE prim = {{0.7347, 0.2653, 1.0}, {0.1596, 0.8404, 1.0}, {0.0366, 0.0001, 1.0}};
        cmsToneCurve* trc = cmsBuildGamma(nullptr, 1.8);
        cmsHPROFILE p = make_rgb(d50, prim, trc, "ProPhoto RGB compatible (Rawka)");
        cmsFreeToneCurve(trc);
        return p;
    }
    default: return nullptr;
    }
}

// Transform tạo khi cần, một cái cho mỗi (không gian, độ sâu bit). NOCACHE: cmsDoTransform an
// toàn khi gọi song song từ nhiều luồng.
struct Transforms {
    std::mutex m;
    std::array<std::array<cmsHTRANSFORM, 2>, kSpaces> xf{};
    std::array<std::array<bool, 2>, kSpaces> tried{};
};

cmsHTRANSFORM get_transform(int space, int bits) {
    static Transforms t;
    const int b = bits == 16 ? 1 : 0;
    std::lock_guard<std::mutex> g(t.m);
    if (!t.tried[space][b]) {
        t.tried[space][b] = true;
        cmsHPROFILE in = make_rec2020_linear();
        cmsHPROFILE out = make_output(space);
        if (in && out)
            t.xf[space][b] = cmsCreateTransform(in, TYPE_RGB_FLT, out, b ? TYPE_RGB_16 : TYPE_RGB_8,
                                                INTENT_RELATIVE_COLORIMETRIC,
                                                cmsFLAGS_NOCACHE | cmsFLAGS_BLACKPOINTCOMPENSATION);
        if (in) cmsCloseProfile(in);
        if (out) cmsCloseProfile(out);
    }
    return t.xf[space][b];
}

} // namespace

extern "C" int rk_rec2020_to_output(const float* src, void* dst, size_t pixel_count, int32_t space, int32_t bits,
                                    char* err, size_t err_len) {
    if (!src || !dst || space < 0 || space >= kSpaces || (bits != 8 && bits != 16)) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    cmsHTRANSFORM xf = get_transform(space, bits);
    if (!xf) {
        set_err(err, err_len, "không tạo được transform LittleCMS");
        return RK_ERR_DECODE;
    }
    // LittleCMS nhận float 0..1; kẹp giá trị trước theo từng khối để tiết kiệm bộ nhớ.
    constexpr size_t kChunk = 64 * 1024;
    const size_t px_bytes = bits == 16 ? 6 : 3;
    std::vector<float> buf(std::min(pixel_count, kChunk) * 3);
    auto* out = static_cast<uint8_t*>(dst);
    for (size_t off = 0; off < pixel_count; off += kChunk) {
        size_t n = std::min(kChunk, pixel_count - off);
        for (size_t i = 0; i < n * 3; ++i) buf[i] = std::clamp(src[off * 3 + i], 0.0f, 1.0f);
        cmsDoTransform(xf, buf.data(), out + off * px_bytes, static_cast<cmsUInt32Number>(n));
    }
    return RK_OK;
}

extern "C" int rk_rec2020_to_srgb8(const float* src, uint8_t* dst, size_t pixel_count, char* err, size_t err_len) {
    return rk_rec2020_to_output(src, dst, pixel_count, RK_SPACE_SRGB, 8, err, err_len);
}

extern "C" size_t rk_output_icc(int32_t space, uint8_t* buf, size_t cap) {
    if (space < 0 || space >= kSpaces) return 0;
    cmsHPROFILE p = make_output(space);
    if (!p) return 0;
    cmsUInt32Number size = 0;
    cmsSaveProfileToMem(p, nullptr, &size);
    if (buf && cap >= size) {
        cmsSaveProfileToMem(p, buf, &size);
        // LittleCMS ghi giờ hiện tại vào header (byte 24..35: năm, tháng, ngày, giờ, phút, giây,
        // mỗi trường u16 big-endian). Đặt ngày cố định 2024-01-01 để cùng ảnh, cùng thiết lập thì
        // file xuất giống hệt nhau từng byte. Profile ID (MD5) để trống nên không phải tính lại.
        if (size >= 36) {
            const uint16_t date[6] = {2024, 1, 1, 0, 0, 0};
            for (int i = 0; i < 6; ++i) {
                buf[24 + i * 2] = static_cast<uint8_t>(date[i] >> 8);
                buf[25 + i * 2] = static_cast<uint8_t>(date[i] & 0xff);
            }
        }
    }
    cmsCloseProfile(p);
    return size;
}

extern "C" size_t rk_srgb_icc(uint8_t* buf, size_t cap) { return rk_output_icc(RK_SPACE_SRGB, buf, cap); }

extern "C" int rk_rgb8_to_rec2020(const uint8_t* icc, size_t icc_len, const uint8_t* src, float* dst,
                                  size_t pixel_count, char* err, size_t err_len) {
    if (!src || !dst) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    cmsHPROFILE in = nullptr;
    if (icc && icc_len > 128) {
        in = cmsOpenProfileFromMem(icc, static_cast<cmsUInt32Number>(icc_len));
        // Ảnh mẫu chỉ có thể là RGB ở đây (Rust đã đổi ảnh xám sang RGB): bỏ hồ sơ khác loại.
        if (in && (cmsGetColorSpace(in) != cmsSigRgbData || !cmsIsIntentSupported(in, INTENT_RELATIVE_COLORIMETRIC,
                                                                                LCMS_USED_AS_INPUT))) {
            cmsCloseProfile(in);
            in = nullptr;
        }
    }
    if (!in) in = cmsCreate_sRGBProfile();
    cmsHPROFILE out = make_rec2020_linear();
    cmsHTRANSFORM xf = (in && out) ? cmsCreateTransform(in, TYPE_RGB_8, out, TYPE_RGB_FLT, INTENT_RELATIVE_COLORIMETRIC,
                                                         cmsFLAGS_NOCACHE)
                                   : nullptr;
    if (in) cmsCloseProfile(in);
    if (out) cmsCloseProfile(out);
    if (!xf) {
        set_err(err, err_len, "không tạo được transform LittleCMS");
        return RK_ERR_DECODE;
    }
    constexpr size_t kChunk = 64 * 1024;
    for (size_t off = 0; off < pixel_count; off += kChunk) {
        size_t n = std::min(kChunk, pixel_count - off);
        cmsDoTransform(xf, src + off * 3, dst + off * 3, static_cast<cmsUInt32Number>(n));
    }
    cmsDeleteTransform(xf);
    return RK_OK;
}
