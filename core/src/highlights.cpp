// Khôi phục vùng cháy (highlight reconstruction).
//
// Ảnh vào là camera RGB tuyến tính đã cân trắng, chưa nhân ma trận màu; kênh c bão hoà ở mức
// clip[c] (sau cân trắng mỗi kênh bão hoà ở một mức khác nhau, kênh có hệ số cân trắng nhỏ nhất
// bão hoà ở 1.0). Khi một kênh chạm mức bão hoà, giá trị thật của nó đã mất; nếu cứ để nguyên
// thì vùng cháy bị ngả màu (thường là hồng/tím) hoặc phải cắt cả ba kênh về trắng phẳng.
//
// Thuật toán "opposed inpainting" (theo ý tưởng của darktable, Hanno Schwalm):
//   1. Đánh dấu điểm cháy: có kênh >= ngưỡng (gần mức bão hoà của kênh đó).
//   2. Lấy các điểm KHÔNG cháy nằm sát vùng cháy (trong bán kính vài điểm): ở đó cả ba kênh còn
//      đúng, nên đo được sắc độ của vùng sáng: chroma[c] = trung bình (kênh c − trung bình hai
//      kênh còn lại).
//   3. Ở điểm cháy, mỗi kênh bị cắt được ước lượng = trung bình hai kênh còn lại + chroma[c],
//      và không bao giờ nhỏ hơn giá trị đang có (nên vùng chuyển tiếp liền mạch).
// Kết quả có thể vượt 1.0: thanh "Trắng" âm trong pipeline kéo các giá trị đó về vùng hiển thị.
#include "internal.h"

#include <algorithm>
#include <cmath>
#include <thread>
#include <vector>

namespace {

// Ngưỡng coi là cháy, theo tỉ lệ mức bão hoà. Demosaic làm mờ mép vùng cháy nên các điểm sát
// mép chỉ gần (chứ không bằng) mức bão hoà.
constexpr float kThreshold = 0.98f;
// Bán kính lấy mẫu sắc độ quanh vùng cháy (điểm ảnh).
constexpr int kRadius = 3;

template <class F>
void parallel_rows(int n, F&& f) {
    unsigned hw = std::max(1u, std::min(std::thread::hardware_concurrency(), 32u));
    int threads = std::max(1, std::min(static_cast<int>(hw), n / 32));
    if (threads == 1) {
        f(0, n, 0);
        return;
    }
    const int chunk = (n + threads - 1) / threads;
    std::vector<std::thread> pool;
    for (int t = 1; t < threads; ++t) {
        int a = std::min(n, t * chunk), b = std::min(n, (t + 1) * chunk);
        if (a < b) pool.emplace_back([&f, a, b, t] { f(a, b, t); });
    }
    f(0, std::min(n, chunk), 0);
    for (auto& th : pool) th.join();
}

int max_threads() { return static_cast<int>(std::max(1u, std::min(std::thread::hardware_concurrency(), 32u))); }

} // namespace

extern "C" int64_t rk_reconstruct_highlights(float* rgb, int32_t w, int32_t h, const float clip[3]) {
    if (!rgb || !clip || w <= 0 || h <= 0) return 0;
    const size_t W = static_cast<size_t>(w);
    const size_t n = W * static_cast<size_t>(h);
    const float thr[3] = {clip[0] * kThreshold, clip[1] * kThreshold, clip[2] * kThreshold};

    // 1. Mặt nạ điểm cháy.
    std::vector<uint8_t> mask(n);
    std::vector<int64_t> counts(max_threads(), 0);
    parallel_rows(h, [&](int a, int b, int t) {
        int64_t c = 0;
        for (size_t i = static_cast<size_t>(a) * W; i < static_cast<size_t>(b) * W; ++i) {
            const float* p = rgb + i * 3;
            uint8_t m = p[0] >= thr[0] || p[1] >= thr[1] || p[2] >= thr[2];
            mask[i] = m;
            c += m;
        }
        counts[t] += c;
    });
    int64_t clipped = 0;
    for (auto c : counts) clipped += c;
    if (clipped == 0) return 0;

    // 2. Vùng lân cận (giãn mặt nạ bằng lọc max tách hai chiều), rồi đo sắc độ ở các điểm
    //    lân cận không cháy.
    std::vector<uint8_t> tmp(n), near(n);
    parallel_rows(h, [&](int a, int b, int) {
        for (int y = a; y < b; ++y) {
            const uint8_t* m = &mask[y * W];
            uint8_t* o = &tmp[y * W];
            for (int x = 0; x < w; ++x) {
                uint8_t v = 0;
                for (int k = std::max(0, x - kRadius); k <= std::min(w - 1, x + kRadius) && !v; ++k) v = m[k];
                o[x] = v;
            }
        }
    });
    parallel_rows(h, [&](int a, int b, int) {
        for (int y = a; y < b; ++y) {
            const int y0 = std::max(0, y - kRadius), y1 = std::min(h - 1, y + kRadius);
            for (int x = 0; x < w; ++x) {
                uint8_t v = 0;
                for (int k = y0; k <= y1 && !v; ++k) v = tmp[k * W + x];
                near[y * W + x] = v;
            }
        }
    });
    struct Acc {
        double sum[3] = {0, 0, 0};
        int64_t cnt = 0;
    };
    std::vector<Acc> acc(max_threads());
    parallel_rows(h, [&](int a, int b, int t) {
        Acc s;
        for (size_t i = static_cast<size_t>(a) * W; i < static_cast<size_t>(b) * W; ++i) {
            if (!near[i] || mask[i]) continue;
            const float* p = rgb + i * 3;
            // Bỏ điểm tối (mép tối cạnh vùng cháy, sắc độ không đại diện cho vùng sáng).
            if (p[0] < thr[0] * 0.2f || p[1] < thr[1] * 0.2f || p[2] < thr[2] * 0.2f) continue;
            s.sum[0] += p[0] - 0.5 * (p[1] + p[2]);
            s.sum[1] += p[1] - 0.5 * (p[0] + p[2]);
            s.sum[2] += p[2] - 0.5 * (p[0] + p[1]);
            ++s.cnt;
        }
        for (int c = 0; c < 3; ++c) acc[t].sum[c] += s.sum[c];
        acc[t].cnt += s.cnt;
    });
    Acc total;
    for (const auto& a : acc) {
        for (int c = 0; c < 3; ++c) total.sum[c] += a.sum[c];
        total.cnt += a.cnt;
    }
    float chroma[3] = {0, 0, 0};
    if (total.cnt > 0)
        for (int c = 0; c < 3; ++c) chroma[c] = static_cast<float>(total.sum[c] / total.cnt);

    // 3. Dựng lại kênh bị cắt.
    parallel_rows(h, [&](int a, int b, int) {
        for (size_t i = static_cast<size_t>(a) * W; i < static_cast<size_t>(b) * W; ++i) {
            if (!mask[i]) continue;
            float* p = rgb + i * 3;
            const float o[3] = {p[0], p[1], p[2]};
            for (int c = 0; c < 3; ++c) {
                if (o[c] < thr[c]) continue;
                const float opposed = 0.5f * (o[(c + 1) % 3] + o[(c + 2) % 3]);
                p[c] = std::max(o[c], opposed + chroma[c]);
            }
        }
    });
    return clipped;
}
