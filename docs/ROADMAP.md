# Lộ trình Rawka

## Đã có (v0.1 — khung dự án + MVP)

- Lõi C++: LibRaw (giải mã, AHD/DHT), ma trận màu float → Rec.2020, LittleCMS (xuất sRGB + ICC), Lensfun 0.3.x
- Engine Rust: tham số không phá huỷ + sidecar JSON, sigmoid tone, cân trắng Bradford, đường CPU tham chiếu
- Xem trước GPU (wgpu compute, WGSL) có test đối chiếu với CPU
- Giao diện Tauri kiểu Lightroom: histogram, điều hướng, lịch sử (nhấp để quay lại), trước/sau, kéo thả
- Xuất JPEG độ phân giải đầy đủ
- Vùng sáng/tối/trắng/đen (Trắng âm cứu dữ liệu thật trên mức trắng qua sigmoid), đường cong tông
  RGB + từng kênh (spline đơn điệu), HSL 8 dải trong Oklab; tất cả chạy trên GPU qua LUT + uniform
- Histogram trực tiếp: kéo trên histogram để chỉnh vùng tông, cảnh báo cắt (phím J tô lên ảnh)

## Tiếp theo (gợi ý theo thứ tự)

1. **Demosaic RCD** trong `core/src/demosaic_rcd.cpp`: tự demosaic từ dữ liệu Bayer của LibRaw
   (`imgdata.rawdata`) thay vì `dcraw_process`; sau đó **AMaZE**. Lưu ý giấy phép (mã gốc GPL-3).
   Kèm X-Trans (Markesteijn) cho Fujifilm.
2. **Hồ sơ DNG/DCP**: đọc ColorMatrix1/2 + ForwardMatrix, nội suy theo nhiệt độ màu; HueSatMap /
   LookTable (3D LUT) trên GPU. Cân trắng tuyệt đối theo Kelvin thay vì tương đối.
3. **Khôi phục vùng cháy** (highlight reconstruction) trước khi cắt.
4. **Thêm công cụ**: vibrance/saturation, vùng sáng/tối cục bộ (local tone mapping), độ nét,
   giảm nhiễu, cắt/xoay/thẳng ảnh.
5. **Sigmoid giữ sắc độ** (hue-preserving) thay cho áp dụng từng kênh.
6. **Hiển thị trực tiếp trên surface wgpu** (không đọc ngược RGBA về CPU), zoom 1:1 với
   ô (tile) độ phân giải đầy đủ.
7. **Thư viện ảnh**: quét thư mục, thumbnail nhúng trong RAW, catalog SQLite, sao/nhãn màu.
8. **Xuất**: TIFF 16-bit, Display P3/Adobe RGB, đổi kích thước, xuất hàng loạt.
9. **Bộ nhớ**: lưu ảnh làm việc dạng f16 hoặc theo ô để xử lý ảnh 60–100 MP.
10. **CI Windows** (vcpkg) và đóng gói ký số.
