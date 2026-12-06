#include "internal.h"
#include <lcms2.h>
#include <ctime>
#include <string>
#ifdef RAWKA_HAVE_LENSFUN
#include <lensfun.h>
#endif

extern "C" const char* rk_version(void) {
    static const std::string v = [] {
        std::string s = "0.1.0 (LibRaw ";
        s += rawka::libraw_version_string();
        int lcms = cmsGetEncodedCMMversion();
        s += ", lcms " + std::to_string(lcms / 1000) + "." + std::to_string((lcms % 1000) / 10);
#ifdef RAWKA_HAVE_LENSFUN
        s += ", Lensfun " + std::to_string(LF_VERSION_MAJOR) + "." + std::to_string(LF_VERSION_MINOR) +
             "." + std::to_string(LF_VERSION_MICRO);
#else
        s += ", không có Lensfun";
#endif
        s += ")";
        return s;
    }();
    return v.c_str();
}

extern "C" int rk_local_datetime(int64_t unix_seconds, char* buf, size_t buf_len) {
    if (!buf || buf_len < 20 || unix_seconds <= 0) return RK_ERR_ARG;
    std::time_t t = static_cast<std::time_t>(unix_seconds);
    std::tm tm{};
#ifdef _WIN32
    if (localtime_s(&tm, &t) != 0) return RK_ERR_ARG;
#else
    if (!localtime_r(&t, &tm)) return RK_ERR_ARG;
#endif
    return std::strftime(buf, buf_len, "%Y:%m:%d %H:%M:%S", &tm) == 19 ? RK_OK : RK_ERR_ARG;
}

extern "C" void rk_image_free(rk_image* img) { delete img; }
extern "C" int32_t rk_image_width(const rk_image* img) { return img ? img->width : 0; }
extern "C" int32_t rk_image_height(const rk_image* img) { return img ? img->height : 0; }
extern "C" float* rk_image_data(rk_image* img) { return img ? img->rgb.data() : nullptr; }
