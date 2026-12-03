// Demosaic riêng của Rawka (chạy trong callback interpolate_bayer của LibRaw).
#pragma once
#include <cstdint>

namespace rawka {

// Ảnh LibRaw sau pre_interpolate: mỗi điểm 4 kênh uint16, chỉ kênh CFA có dữ liệu.
struct BayerView {
    uint16_t (*image)[4];
    int width;
    int height;
    unsigned filters; // mẫu CFA kiểu dcraw (đã gộp G2 vào G)

    // Màu của điểm (row, col): 0 = R, 1 = G, 2 = B. Chấp nhận toạ độ âm (viền đệm).
    int fc(int row, int col) const {
        row += 64;
        col += 64;
        return static_cast<int>(filters >> ((((row << 1) & 14) | (col & 1)) << 1) & 3);
    }
};

// Ratio Corrected Demosaicing. Điền kênh còn thiếu tại chỗ, đa luồng.
void demosaic_rcd(const BayerView& v);

} // namespace rawka
