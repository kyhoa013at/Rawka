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

## Đã có (v0.2)

- Demosaic RCD tự cài đặt (mặc định), thêm DCB/AAHD của LibRaw
- Kết xuất theo vùng: giảm nhiễu -> Lensfun theo vùng -> cắt/xoay, dùng chung cho xem trước, xem 100%, xuất
- Xem 100% từ ảnh gốc (lớp chi tiết phủ lên vùng đang nhìn)
- Cắt, xoay 90°, lật, thẳng ảnh, tỉ lệ khung; bật/tắt từng phần hiệu chỉnh ống kính, hiện hồ sơ Lensfun khớp
- Giảm nhiễu độ sáng/màu (wavelet)
- Lịch sử chỉnh sửa lưu trong sidecar (v2), Ctrl+Z/Ctrl+Shift+Z; preset áp cho ảnh đang mở hoặc nhiều file RAW

## Đã có (v0.3)

- Mặt nạ chỉnh cục bộ (tối đa 8 mặt nạ/ảnh, lưu trong sidecar v3): cọ vẽ/xoá (cỡ, độ mềm, lưu
  lượng), gradient thẳng, gradient tròn (elip xoay được), bầu trời tự nhận diện (không cần mô hình
  học máy); đảo ngược, giới hạn theo độ sáng, lượng; mỗi mặt nạ có phơi sáng, nhiệt độ, tint, tương
  phản, vùng sáng/tối, bão hoà. Toạ độ mặt nạ theo ảnh nguồn nên cắt/xoay sau vẫn bám đúng chỗ.
  Chạy trên GPU (xem trước), CPU (xem 100%, xuất) với test đối chiếu; lớp phủ đỏ xem vùng chọn (phím O).
- Hồ sơ màu DCP (Adobe Standard, Camera Standard/Landscape/…, hồ sơ tự tạo): ma trận + HueSatMap
  + LookTable, chọn trong thẻ Cơ bản.
- Thư viện: catalog SQLite (thêm thư mục kèm thư mục con, quét tăng dần, xem/tìm/lọc trên mọi thư
  mục theo tên, máy, ống kính), cờ chọn/loại (P/X/U), đọc sao/nhãn từ file .xmp đi kèm, XMP nhúng
  và thẻ EXIF Rating, thumbnail áp chỉnh màu (từ ảnh xem trước khi rời ảnh, hoặc dựng ở nền).
- Xuất JPEG / TIFF 16-bit, sRGB / Display P3 / Adobe RGB / ProPhoto, thu nhỏ theo cạnh dài, xuất
  hàng loạt từ Thư viện (có tiến độ, huỷ được).
- Khôi phục vùng cháy khi giải mã (opposed inpainting), bật/tắt trong thẻ Chi tiết; ảnh chỉnh từ
  trước giữ nguyên chế độ cắt.

## Đã có (v0.4)

- Vibrance và bão hoà chung (trong Oklab; vibrance nhẹ tay với tông da), chạy trên GPU và CPU.
- Sigmoid giữ sắc độ: nén tông từng kênh rồi dựng lại kênh giữa (cách của darktable), thanh
  "Giữ sắc độ" 0–100%; ảnh mới mặc định 100%, ảnh chỉnh từ trước giữ 0% (như cũ).
- Độ nét: unsharp mask trên độ sáng (lượng, bán kính, che mép), bán kính theo điểm ảnh gốc nên
  xem 100% và file xuất khớp nhau; ảnh mới mặc định 40, ảnh chỉnh từ trước giữ 0.
- Cân trắng theo Kelvin tuyệt đối: ước lượng nhiệt độ lúc chụp từ hệ số cân trắng + ma trận màu
  của máy, thanh Nhiệt độ hiển thị K (kéo theo thang mired, nhấp vào số để gõ K), danh sách nguồn
  sáng (ánh nắng, trời mây, bóng râm, sợi đốt, huỳnh quang, flash). Sidecar vẫn lưu độ lệch.
- Xuất: EXIF (máy, ống kính, thông số, ngày chụp) + XMP (sao, nhãn) trong JPEG/TIFF, tắt được;
  làm nét đầu ra (nhẹ/vừa/mạnh, dải chồng lấn nên không lộ đường nối); xuất hàng loạt hai ảnh
  cùng lúc (giải mã ảnh này chồng lên xử lý ảnh kia, nhanh hơn ~25%).
- Thư viện: ghi sao/nhãn (cờ loại = -1) ra file `.xmp` đi kèm cho phần mềm khác: sửa đúng hai
  thuộc tính trong file có sẵn (Lightroom, darktable), hoặc tạo `ANH.xmp`; tắt được.

## Đã có (v0.5)

- Học màu (`colormatch`): ước lượng các thanh trượt sẵn có (cân trắng, đường cong RGB và R/G/B,
  bão hoà, HSL 8 dải) để ảnh RAW giống một ảnh mẫu; kết quả chỉnh tiếp/lưu preset như thường,
  thanh "Lượng" 0–100%.
  - "Như máy ảnh": dùng JPEG nhúng trong file RAW. Ảnh mẫu cùng cảnh (kể cả bị xoay) được ghép
    khớp từng điểm nên rất sát: lệch trung bình so với JPEG máy ảnh ~4–5/255 (chưa học: ~14).
  - "Từ ảnh…": JPEG/PNG (theo hồ sơ ICC nhúng, ví dụ Display P3) hoặc file RAW khác (đã chỉnh:
    develop theo sidecar; chưa chỉnh: JPEG nhúng). Khác cảnh thì so thống kê với giới hạn chặt
    (tông da, cân trắng, độ dốc đường cong).

## Đã có (v0.6)

- Sao chép / dán thiết lập theo nhóm (Ctrl+Shift+C/V), "Như ảnh trước" (Ctrl+Alt+V), đồng bộ thiết
  lập và dán cho nhiều ảnh trong Thư viện (ghi sidecar, có bước lịch sử, thumbnail dựng lại).
- Tự động (`auto`): nút "Tự động" của nhóm Tông (Ctrl+U) giải lần lượt phơi sáng, tương phản,
  vùng sáng/tối, trắng/đen bằng develop thử ảnh thu nhỏ 256 px và đo phân vị độ sáng; "Tự động"
  trong danh sách cân bằng trắng (Ctrl+Shift+U) trung hoà vùng gần xám (hai lượt ngưỡng sắc độ,
  nghiêng về vùng sáng), chỉ sửa 75% độ lệch và tối đa ±70 mired / ±30 tint để giữ màu ánh sáng
  (nắng chiều, đèn vàng). Ước lượng trên toàn khung, chưa theo vùng cắt.
- Snapshot (trạng thái có tên trong sidecar, áp thành bước lịch sử) và bản sao ảo (`vcopy`):
  danh tính `ANH#n.EXT` mang đuôi RAW nên thư viện, catalog, preset, dán thiết lập, xuất, sao/nhãn
  dùng chung đường đi với ảnh thường; chỉ chỗ đọc dữ liệu ảnh đổi về file gốc. Thumbnail gốc dùng
  chung bộ đệm.

## Đã có (v0.7)

- **Chỉnh cơ bản nâng cao**: Texture, Clarity, Dehaze (ước lượng ánh sáng khí quyển); Color
  Grading (vùng tối/trung/sáng + toàn cục, hoà trộn, cân bằng); Calibration (sắc/bão hoà của ba
  màu cơ bản, tint vùng tối).
- **Hiệu ứng**: tối góc sau khi cắt (theo khung đã cắt), hạt film (cỡ, độ thô).
- **Ống kính**: Upright (Tự động/Cân bằng/Dọc/Đầy đủ: phát hiện đoạn thẳng bằng Hough, chỉ sửa
  khi đủ tin cậy), phối cảnh thủ công, sửa méo/tối góc thủ công, khử viền tím/xanh theo dải sắc.
- **Xoá vết**: Heal (dán + nghiệm Poisson rời rạc ở viền) và Clone, tự tìm nguồn lấy mẫu.
- **So sánh trước/sau**: chia đôi có thanh kéo, cạnh nhau; phóng to/kéo đồng bộ.
- **Thư viện**: từ khoá (đọc/ghi `dc:subject` trong XMP), lọc EXIF (máy, ống kính, ISO, khẩu,
  tiêu cự, ngày), bộ sưu tập; catalog lên schema 2.
- **Xuất**: watermark chữ/ảnh (9 vị trí, cỡ theo cạnh ngắn, độ mờ, bóng), mẫu tên file
  (`{name}`, `{date}`, `{seq:3}`, `{camera}`, `{iso}`…).
- **Ghép HDR và panorama** ra DNG tuyến tính 16-bit (xem README).
- **AI chạy trên máy** (ONNX Runtime): mặt nạ Chủ thể (IS-Net), Khử nhiễu AI (SCUNet) ra DNG;
  gói chạy tải khi cần, ưu tiên GPU (CUDA/DirectML/CoreML), tự quay về CPU.

## Tiếp theo (gợi ý theo thứ tự)

1. **Demosaic**: AMaZE (cần cài đặt riêng vì bản có sẵn là GPL-3); demosaic X-Trans riêng.
   Giảm nhiễu nâng cao (non-local means trên GPU), thẳng ảnh tự động bằng phát hiện đường.
2. **Hồ sơ màu**: đường cong tông + BaselineExposureOffset của DCP (tuỳ chọn thay sigmoid); hồ sơ
   nhúng trong file DNG; nhiệt độ lúc chụp theo ma trận kép của DCP (chính xác hơn ma trận LibRaw);
   preset lưu cân trắng tuyệt đối (K) thay vì độ lệch.
3. **Vùng cháy**: khôi phục cả chỗ ba kênh đều cháy (lan sắc độ/độ sáng từ viền vào, inpainting
   theo đoạn), thay vì chỉ dùng sắc độ trung bình.
4. **Thêm công cụ**: vùng sáng/tối cục bộ (local tone mapping); mặt nạ: dải màu, nhiều người
   (tách từng người/da/tóc), độ nét/khử mờ cục bộ.
   AI: thử gói DirectML/CoreML trên máy thật (mới kiểm trên Linux + NVIDIA); khử nhiễu trên dữ
   liệu Bayer trước demosaic; mô hình nhẹ hơn cho máy chỉ có CPU.
   Panorama: chiếu lại nhiều hàng lớn hơn bộ nhớ (ghép theo ô), trộn đa dải (multi-band).
   Học màu: chọn ảnh mẫu ngay trong Thư viện; học "phong cách riêng" từ các ảnh đã chỉnh.
5. **Hiển thị trực tiếp trên surface wgpu** (không đọc ngược RGBA về CPU); chạy cả vùng 100% trên GPU.
6. **Thư viện ảnh**: bộ sưu tập thông minh (theo điều kiện), cây từ khoá; theo dõi thư mục (tự quét khi file đổi); dọn bộ đệm
   thumbnail cũ.
7. **Bộ nhớ**: lưu ảnh làm việc dạng f16 hoặc theo ô để xử lý ảnh 60–100 MP (khi đó xuất hàng loạt
   có thể chạy nhiều ảnh hơn cùng lúc).
8. **CI Windows** (vcpkg) và đóng gói ký số.
