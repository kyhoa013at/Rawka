// Tiện ích nội bộ của lõi C++ (không phải API công khai).
#pragma once
#include "rawka_core.h"
#include <cstring>
#include <string>
#include <vector>

struct rk_image {
    int32_t width = 0;
    int32_t height = 0;
    std::vector<float> rgb; // width*height*3, Rec.2020 tuyến tính
};

namespace rawka {

inline void set_err(char* err, size_t err_len, const std::string& msg) {
    if (!err || err_len == 0) return;
    size_t n = msg.size() < err_len - 1 ? msg.size() : err_len - 1;
    std::memcpy(err, msg.data(), n);
    err[n] = '\0';
}

inline void copy_str(char* dst, size_t cap, const char* src) {
    if (!src) { dst[0] = '\0'; return; }
    size_t n = std::strlen(src);
    if (n >= cap) n = cap - 1;
    std::memcpy(dst, src, n);
    dst[n] = '\0';
}

// Ma trận 3x3 hàng trước.
struct Mat3 {
    double m[9];
    Mat3 operator*(const Mat3& o) const {
        Mat3 r{};
        for (int i = 0; i < 3; ++i)
            for (int j = 0; j < 3; ++j) {
                double s = 0;
                for (int k = 0; k < 3; ++k) s += m[i * 3 + k] * o.m[k * 3 + j];
                r.m[i * 3 + j] = s;
            }
        return r;
    }
};

// sRGB tuyến tính (D65) -> Rec.2020 tuyến tính (D65), ITU-R BT.2087.
constexpr Mat3 kSrgbToRec2020 = {{
    0.6274039, 0.3292830, 0.0433131,
    0.0690973, 0.9195404, 0.0113623,
    0.0163914, 0.0880133, 0.8955953,
}};

const char* libraw_version_string();

} // namespace rawka
