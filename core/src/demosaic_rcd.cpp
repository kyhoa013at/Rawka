// Demosaic RCD (Ratio Corrected Demosaicing) cho cảm biến Bayer.
//
// Cài đặt độc lập của Rawka, viết lại từ mô tả thuật toán của Luis Sanz Rodríguez
// (https://github.com/LuisSR/RCD-Demosaicing). Bốn bước:
//   1. phân biệt hướng dọc/ngang cục bộ (thống kê gradient đa tỉ lệ),
//   2. lọc thông thấp [1 2 1; 2 4 2; 1 2 1] trên CFA,
//   3. nội suy kênh G theo tỉ lệ (ratio-corrected) thay vì hiệu màu Hamilton-Adams,
//   4. nội suy R/B bằng hiệu màu theo hướng chéo (tại điểm R/B) rồi dọc/ngang (tại điểm G).
//
// Ảnh được xử lý theo ô (tile) có viền đệm, mỗi luồng một ô, nên bộ nhớ phụ chỉ vài MB
// thay vì nhiều lần kích thước ảnh. Ngoài biên ảnh dùng phản chiếu bước 2 để giữ mẫu CFA.
#include "demosaic.h"

#include <algorithm>
#include <atomic>
#include <cmath>
#include <thread>
#include <vector>

namespace rawka {

namespace {

constexpr int kTile = 192;   // vùng ghi ra của mỗi ô
constexpr int kBorder = 12;  // viền đệm (bán kính phụ thuộc lớn nhất của thuật toán ~10)
constexpr float kEps = 1e-5f;
constexpr float kEpsSq = 1e-10f;

inline int reflect(int v, int n) {
    // Phản chiếu quanh 0 và n-1, giữ nguyên tính chẵn lẻ (mẫu Bayer chu kỳ 2).
    if (n == 1) return 0;
    while (v < 0 || v >= n) {
        if (v < 0) v = -v;
        if (v >= n) v = 2 * (n - 1) - v;
    }
    return v;
}

struct TileBuffers {
    std::vector<float> cfa, rgb[3], vh, vh_disc, pq, lpf;
    void resize(size_t n) {
        cfa.assign(n, 0.0f);
        for (auto& c : rgb) c.assign(n, 0.0f);
        vh.assign(n, 0.0f);
        vh_disc.assign(n, 0.0f);
        pq.assign(n, 0.0f);
        lpf.assign(n, 0.0f);
    }
};

inline float sq(float v) { return v * v; }

void process_tile(const BayerView& v, int ty0, int tx0, TileBuffers& b) {
    const int S = kTile + 2 * kBorder;
    const int w = S;
    const int y0 = ty0 - kBorder, x0 = tx0 - kBorder;
    auto fc = [&](int ly, int lx) { return v.fc(y0 + ly, x0 + lx); };

    // Nạp dữ liệu CFA (chuẩn hoá về 0..1).
    for (int ly = 0; ly < S; ++ly) {
        int gy = reflect(y0 + ly, v.height);
        for (int lx = 0; lx < S; ++lx) {
            int gx = reflect(x0 + lx, v.width);
            int c = fc(ly, lx);
            float val = v.image[static_cast<size_t>(gy) * v.width + gx][c] * (1.0f / 65535.0f);
            size_t i = static_cast<size_t>(ly) * w + lx;
            b.cfa[i] = val;
            b.rgb[0][i] = b.rgb[1][i] = b.rgb[2][i] = 0.0f;
            b.rgb[c][i] = val;
        }
    }
    const float* cfa = b.cfa.data();

    // 1) Thống kê hướng dọc/ngang: tổng bình phương gradient ở nhiều tỉ lệ.
    //    vh = V / (V + H): gần 1 khi biên ngang mạnh theo chiều dọc -> nên nội suy theo chiều ngang.
    for (int y = 4; y < S - 4; ++y) {
        for (int x = 4; x < S - 4; ++x) {
            size_t i = static_cast<size_t>(y) * w + x;
            auto stat = [&](int d) {
                // d = bước theo hướng (w cho dọc, 1 cho ngang)
                const float* p = cfa + i;
                float s = 0.0f;
                s += sq(p[-d] - p[d]);                 // khác màu, khoảng cách 2 qua tâm
                s += sq(p[0] - p[-2 * d]) + sq(p[0] - p[2 * d]);   // cùng màu
                s += sq(p[-d] - p[-3 * d]) + sq(p[d] - p[3 * d]);  // cùng màu, lệch 1
                s += 0.5f * (sq(p[-2 * d] - p[-4 * d]) + sq(p[2 * d] - p[4 * d]));
                return s;
            };
            float V = stat(w), H = stat(1);
            b.vh[i] = V / (V + H + kEpsSq);
        }
    }
    // Tinh chỉnh: dùng trung bình 4 lân cận chéo nếu nó phân biệt hướng rõ hơn.
    for (int y = 5; y < S - 5; ++y) {
        for (int x = 5; x < S - 5; ++x) {
            size_t i = static_cast<size_t>(y) * w + x;
            float central = b.vh[i];
            float neigh = 0.25f * (b.vh[i - w - 1] + b.vh[i - w + 1] + b.vh[i + w - 1] + b.vh[i + w + 1]);
            b.vh_disc[i] = std::fabs(0.5f - central) < std::fabs(0.5f - neigh) ? neigh : central;
        }
    }

    // 2) Lọc thông thấp trên CFA.
    for (int y = 1; y < S - 1; ++y) {
        for (int x = 1; x < S - 1; ++x) {
            size_t i = static_cast<size_t>(y) * w + x;
            b.lpf[i] = cfa[i] + 0.5f * (cfa[i - w] + cfa[i + w] + cfa[i - 1] + cfa[i + 1]) +
                       0.25f * (cfa[i - w - 1] + cfa[i - w + 1] + cfa[i + w - 1] + cfa[i + w + 1]);
        }
    }

    // 3) Kênh G tại điểm R/B, ước lượng theo tỉ lệ trên ảnh thông thấp.
    float* G = b.rgb[1].data();
    for (int y = 5; y < S - 5; ++y) {
        for (int x = 5; x < S - 5; ++x) {
            if (fc(y, x) == 1) continue;
            size_t i = static_cast<size_t>(y) * w + x;
            const float* c = cfa + i;
            const float* l = b.lpf.data() + i;
            auto grad = [&](int d) {
                return kEps + std::fabs(c[d] - c[-d]) + std::fabs(c[0] - c[2 * d]) + std::fabs(c[d] - c[3 * d]) +
                       std::fabs(c[2 * d] - c[4 * d]);
            };
            auto est = [&](int d) { return c[d] * 2.0f * l[0] / (kEps + l[0] + l[2 * d]); };
            float nG = grad(-w), sG = grad(w), wG = grad(-1), eG = grad(1);
            float nE = est(-w), sE = est(w), wE = est(-1), eE = est(1);
            float vEst = (sG * nE + nG * sE) / (nG + sG);
            float hEst = (eG * wE + wG * eE) / (wG + eG);
            float d = b.vh_disc[i];
            G[i] = std::clamp(d * hEst + (1.0f - d) * vEst, 0.0f, 1.0f);
        }
    }

    // 4.1) Hướng chéo P (TB-ĐN) / Q (ĐB-TN) tại điểm R/B.
    for (int y = 4; y < S - 4; ++y) {
        for (int x = 4; x < S - 4; ++x) {
            if (fc(y, x) == 1) continue;
            size_t i = static_cast<size_t>(y) * w + x;
            auto stat = [&](int d) {
                const float* p = cfa + i;
                float s = sq(p[-d] - p[d]);
                s += sq(p[0] - p[-2 * d]) + sq(p[0] - p[2 * d]);
                s += sq(p[-d] - p[-3 * d]) + sq(p[d] - p[3 * d]);
                return s;
            };
            float P = stat(w + 1), Q = stat(w - 1);
            b.pq[i] = P / (P + Q + kEpsSq);
        }
    }
    // 4.2) R tại B và B tại R: hiệu màu theo hai hướng chéo.
    for (int y = 7; y < S - 7; ++y) {
        for (int x = 7; x < S - 7; ++x) {
            int f = fc(y, x);
            if (f == 1) continue;
            int c = 2 - f; // kênh còn thiếu
            size_t i = static_cast<size_t>(y) * w + x;
            float central = b.pq[i];
            float neigh = 0.25f * (b.pq[i - 2 * w] + b.pq[i + 2 * w] + b.pq[i - 2] + b.pq[i + 2]);
            float disc = std::fabs(0.5f - central) < std::fabs(0.5f - neigh) ? neigh : central;
            const float* C = b.rgb[c].data() + i;
            const float* g = G + i;
            auto grad = [&](int d) {
                return kEps + std::fabs(C[d] - C[-d]) + std::fabs(C[d] - C[3 * d]) + std::fabs(g[0] - g[2 * d]);
            };
            auto est = [&](int d) { return C[d] - g[d]; };
            int p = w + 1, q = w - 1;
            float nwG = grad(-p), seG = grad(p), neG = grad(-q), swG = grad(q);
            float pEst = (nwG * est(p) + seG * est(-p)) / (nwG + seG);
            float qEst = (neG * est(q) + swG * est(-q)) / (neG + swG);
            // disc = P/(P+Q) gần 1 khi biến thiên theo hướng P lớn -> tin hướng Q.
            b.rgb[c][i] = std::clamp(g[0] + disc * qEst + (1.0f - disc) * pEst, 0.0f, 1.0f);
        }
    }

    // 4.3) R và B tại điểm G: hiệu màu dọc/ngang (R/B đã có đủ tại mọi điểm R/B).
    for (int y = 10; y < S - 10; ++y) {
        for (int x = 10; x < S - 10; ++x) {
            if (fc(y, x) != 1) continue;
            size_t i = static_cast<size_t>(y) * w + x;
            float d = b.vh_disc[i];
            const float* g = G + i;
            for (int c = 0; c <= 2; c += 2) {
                const float* C = b.rgb[c].data() + i;
                auto grad = [&](int s) {
                    return kEps + std::fabs(g[0] - g[2 * s]) + std::fabs(C[s] - C[-s]) + std::fabs(C[s] - C[3 * s]);
                };
                auto est = [&](int s) { return C[s] - g[s]; };
                float nG = grad(-w), sG = grad(w), wG = grad(-1), eG = grad(1);
                float vEst = (sG * est(-w) + nG * est(w)) / (nG + sG);
                float hEst = (eG * est(-1) + wG * est(1)) / (wG + eG);
                b.rgb[c][i] = std::clamp(g[0] + d * hEst + (1.0f - d) * vEst, 0.0f, 1.0f);
            }
        }
    }

    // Ghi vùng trong của ô về ảnh. Chỉ ghi các kênh còn thiếu: kênh CFA gốc giữ nguyên,
    // nên các ô lân cận đọc song song không bị ảnh hưởng.
    int yEnd = std::min(kTile, v.height - ty0), xEnd = std::min(kTile, v.width - tx0);
    for (int ty = 0; ty < yEnd; ++ty) {
        for (int tx = 0; tx < xEnd; ++tx) {
            int ly = ty + kBorder, lx = tx + kBorder;
            size_t i = static_cast<size_t>(ly) * w + lx;
            int f = fc(ly, lx);
            auto* px = v.image[static_cast<size_t>(ty0 + ty) * v.width + tx0 + tx];
            for (int c = 0; c < 3; ++c) {
                if (c == f) continue;
                float val = b.rgb[c][i] * 65535.0f + 0.5f;
                px[c] = static_cast<uint16_t>(std::clamp(val, 0.0f, 65535.0f));
            }
        }
    }
}

} // namespace

void demosaic_rcd(const BayerView& v) {
    if (v.width < 16 || v.height < 16) return;
    const int tilesY = (v.height + kTile - 1) / kTile;
    const int tilesX = (v.width + kTile - 1) / kTile;
    const int total = tilesX * tilesY;
    std::atomic<int> next{0};
    unsigned n = std::max(1u, std::min(std::thread::hardware_concurrency(), 32u));
    auto worker = [&] {
        TileBuffers b;
        const size_t S = kTile + 2 * kBorder;
        b.resize(S * S);
        for (int t; (t = next.fetch_add(1)) < total;) process_tile(v, (t / tilesX) * kTile, (t % tilesX) * kTile, b);
    };
    std::vector<std::thread> threads;
    for (unsigned k = 1; k < n; ++k) threads.emplace_back(worker);
    worker();
    for (auto& t : threads) t.join();
}

} // namespace rawka
