// Đọc ảnh xem trước nhúng trong file RAW (cho thư viện ảnh): không giải mã dữ liệu cảm biến,
// nên nhanh hơn rk_decode_file hàng trăm lần.
//
// Phần lớn máy ảnh nhúng vài ảnh JPEG (ví dụ Sony ARW: 160×120 và 1616×1080). Chọn ảnh nhỏ
// nhất có cạnh dài >= min_edge để giải mã JPEG phía Rust nhanh; không có thì lấy ảnh lớn nhất.
#include "internal.h"

#include <libraw.h>

#include <cstdlib>
#include <memory>
#include <new>

#ifdef _WIN32
#include <windows.h>
#endif

using rawka::set_err;

namespace {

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

int pick_thumb(const LibRaw& lr, int min_edge) {
    const auto& tl = lr.imgdata.thumbs_list;
    int best = -1, best_edge = 0, largest = -1, largest_edge = 0;
    for (int i = 0; i < tl.thumbcount && i < LIBRAW_THUMBNAIL_MAXCOUNT; ++i) {
        const auto& t = tl.thumblist[i];
        int edge = t.twidth > t.theight ? t.twidth : t.theight;
        bool jpeg = t.tformat == LIBRAW_INTERNAL_THUMBNAIL_JPEG;
        if (edge > largest_edge) { largest = i; largest_edge = edge; }
        if (jpeg && edge >= min_edge && (best < 0 || edge < best_edge)) { best = i; best_edge = edge; }
    }
    return best >= 0 ? best : largest;
}

} // namespace

namespace {

void fill_info(LibRaw& lr, rk_thumb_info* info) {
    const auto& id = lr.imgdata.idata;
    const auto& o = lr.imgdata.other;
    const auto& s = lr.imgdata.sizes;
    rawka::copy_str(info->make, sizeof(info->make), id.make);
    rawka::copy_str(info->model, sizeof(info->model), id.model);
    const char* lens = lr.imgdata.lens.Lens;
    if ((!lens || !lens[0]) && lr.imgdata.lens.makernotes.Lens[0]) lens = lr.imgdata.lens.makernotes.Lens;
    rawka::copy_str(info->lens, sizeof(info->lens), lens);
    info->iso = o.iso_speed;
    info->shutter_s = o.shutter;
    info->aperture = o.aperture;
    info->focal_mm = o.focal_len;
    info->timestamp = static_cast<int64_t>(o.timestamp);
    info->flip = s.flip;
    bool swap = s.flip & 4;
    info->width = swap ? s.height : s.width;
    info->height = swap ? s.width : s.height;
}

} // namespace

extern "C" int rk_read_info(const char* path, rk_thumb_info* info, char* err, size_t err_len) {
    if (!path || !info) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    std::memset(info, 0, sizeof(*info));
    std::unique_ptr<LibRaw> lr(new (std::nothrow) LibRaw(0));
    if (!lr) {
        set_err(err, err_len, "hết bộ nhớ");
        return RK_ERR_NOMEM;
    }
    int rc = open_utf8(*lr, path);
    if (rc != LIBRAW_SUCCESS) {
        set_err(err, err_len, std::string("không mở được file: ") + libraw_strerror(rc));
        return rc == LIBRAW_FILE_UNSUPPORTED ? RK_ERR_UNSUPPORTED : RK_ERR_IO;
    }
    fill_info(*lr, info);
    return RK_OK;
}

extern "C" int rk_read_thumbnail(const char* path, int32_t min_edge, uint8_t** out_data, size_t* out_len,
                                 rk_thumb_info* info, char* err, size_t err_len) {
    if (!path || !out_data || !out_len || !info) {
        set_err(err, err_len, "tham số không hợp lệ");
        return RK_ERR_ARG;
    }
    *out_data = nullptr;
    *out_len = 0;
    std::memset(info, 0, sizeof(*info));

    std::unique_ptr<LibRaw> lr(new (std::nothrow) LibRaw(0));
    if (!lr) {
        set_err(err, err_len, "hết bộ nhớ");
        return RK_ERR_NOMEM;
    }
    int rc = open_utf8(*lr, path);
    if (rc != LIBRAW_SUCCESS) {
        set_err(err, err_len, std::string("không mở được file: ") + libraw_strerror(rc));
        return rc == LIBRAW_FILE_UNSUPPORTED ? RK_ERR_UNSUPPORTED : RK_ERR_IO;
    }

    // Metadata có ngay sau open_file, kể cả khi file không có ảnh nhúng.
    fill_info(*lr, info);

    int idx = pick_thumb(*lr, min_edge > 0 ? min_edge : 0);
    rc = idx >= 0 ? lr->unpack_thumb_ex(idx) : lr->unpack_thumb();
    if (rc != LIBRAW_SUCCESS) {
        set_err(err, err_len, std::string("không có ảnh xem trước nhúng: ") + libraw_strerror(rc));
        return RK_NO_THUMB;
    }
    libraw_processed_image_t* mem = lr->dcraw_make_mem_thumb(&rc);
    if (!mem) {
        set_err(err, err_len, std::string("không đọc được ảnh xem trước: ") + libraw_strerror(rc));
        return RK_NO_THUMB;
    }
    std::unique_ptr<libraw_processed_image_t, void (*)(libraw_processed_image_t*)> guard(
        mem, [](libraw_processed_image_t* m) { LibRaw::dcraw_clear_mem(m); });

    if (mem->type == LIBRAW_IMAGE_JPEG) {
        info->format = RK_THUMB_JPEG;
    } else if (mem->type == LIBRAW_IMAGE_BITMAP && mem->bits == 8 && (mem->colors == 3 || mem->colors == 1)) {
        info->format = mem->colors == 3 ? RK_THUMB_RGB8 : RK_THUMB_GRAY8;
        info->thumb_width = mem->width;
        info->thumb_height = mem->height;
    } else {
        set_err(err, err_len, "định dạng ảnh xem trước không được hỗ trợ");
        return RK_NO_THUMB;
    }
    auto* buf = static_cast<uint8_t*>(std::malloc(mem->data_size));
    if (!buf) {
        set_err(err, err_len, "hết bộ nhớ");
        return RK_ERR_NOMEM;
    }
    std::memcpy(buf, mem->data, mem->data_size);
    *out_data = buf;
    *out_len = mem->data_size;
    return RK_OK;
}

extern "C" void rk_buffer_free(uint8_t* buf) { std::free(buf); }
