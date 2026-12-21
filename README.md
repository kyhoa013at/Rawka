<p align="center"><img src="docs/logo.png" width="96" alt="Rawka" /></p>

# Rawka

Trình chỉnh ảnh RAW cho desktop (Windows, macOS, Linux), bố cục kiểu Lightroom, chỉnh sửa
**không phá huỷ**: ảnh gốc không bao giờ bị ghi đè, mọi thay đổi chỉ là tham số được lưu
trong file sidecar `<tên ảnh>.rawka.json` đặt cạnh file RAW.

> Trạng thái: **khung dự án + MVP**. Đã có: mở RAW, demosaic RCD, cân bằng trắng (nhiệt độ/tint),
> phơi sáng, tương phản, vùng sáng/tối/trắng/đen, đường cong tông, HSL, histogram trực tiếp
> có cảnh báo cắt, hiệu chỉnh ống kính (Lensfun, bật/tắt từng phần), cắt/xoay/lật/thẳng ảnh,
> giảm nhiễu độ sáng/màu, mặt nạ chỉnh cục bộ (cọ, gradient thẳng/tròn, chọn bầu trời tự động),
> xem trước thời gian thực trên GPU, xem 100% từ ảnh gốc, lịch sử lưu trong
> sidecar, preset áp cho nhiều ảnh, sao chép/dán/đồng bộ thiết lập, tự động tông và cân trắng, snapshot, bản sao ảo, khôi phục vùng cháy, hồ sơ màu DCP, xuất JPEG / TIFF 16-bit
> (sRGB, Display P3, Adobe RGB, ProPhoto; thu nhỏ; hàng loạt), thư viện ảnh (duyệt thư mục, catalog
> SQLite tìm trên nhiều thư mục, thumbnail áp chỉnh sửa, sao, nhãn màu, cờ chọn/loại, đọc sao từ XMP
> và máy ảnh, lọc; phím G/D chuyển Thư viện/Chỉnh sửa), Texture/Clarity/Dehaze, Color Grading,
> Calibration, tối góc sau cắt, hạt film, Upright, sửa ống kính thủ công, khử viền màu, xoá vết
> (Heal/Clone), so sánh trước/sau, từ khoá, lọc EXIF, bộ sưu tập, watermark và mẫu tên file khi
> xuất, ghép HDR và panorama ra DNG, AI chạy trên máy (mặt nạ chủ thể, khử nhiễu AI, ưu tiên GPU).
> Xem [docs/ROADMAP.md](docs/ROADMAP.md).

## Kiến trúc

Kiến trúc lai gồm ba tầng:

```
┌──────────────────────────────────────────────────────────────┐
│  Giao diện (ui/)  HTML/CSS/JS thuần, chạy trong WebView Tauri│
│  thanh trượt, histogram, lịch sử, điều hướng, filmstrip      │
└───────────────▲──────────────────────────────┬───────────────┘
                │ RGBA8 (IPC nhị phân)         │ invoke(params)
┌───────────────┴──────────────────────────────▼───────────────┐
│  src-tauri/  (Rust) lệnh Tauri: open_raw, render_preview,    │
│              save_params, export_jpeg                        │
├──────────────────────────────────────────────────────────────┤
│  crates/rawka-engine  (Rust)                                 │
│   params.rs   tham số + sidecar JSON (không phá huỷ)         │
│   pipeline.rs toán học màu/tone, đường CPU tham chiếu        │
│   gpu.rs      wgpu + shaders/develop.wgsl(xem trước realtime)│
├──────────────────────────────────────────────────────────────┤
│  crates/rawka-sys  (Rust) FFI tới C API, build.rs gọi CMake  │
├──────────────────────────────────────────────────────────────┤
│  core/  (C++17) rawka_core.h — C API nhỏ                     │
│   decode.cpp  LibRaw: giải mã, demosaic, ma trận màu         │
│   color.cpp   LittleCMS: Rec.2020 → sRGB, hồ sơ ICC          │
│   lens.cpp    Lensfun: méo hình, quang sai màu, tối góc      │
└──────────────────────────────────────────────────────────────┘
```

**Vì sao lai?** Hệ sinh thái RAW tốt nhất (LibRaw, LittleCMS, Lensfun) là C/C++; Rust lo
phần an toàn bộ nhớ, đa luồng và GPU (wgpu chạy trên Vulkan, Metal, DX12); Tauri cho giao
diện web nhẹ hơn Electron nhiều.

**Ranh giới C++/Rust** là một C API nhỏ (`core/include/rawka_core.h`) chỉ dùng kiểu C thuần,
được khai báo bằng tay trong `crates/rawka-sys/src/lib.rs`. Không cần bindgen/libclang khi
build, nên build trên Windows đơn giản hơn. Khi API lớn dần có thể chuyển sang `cxx`.

### Pipeline màu

Mọi xử lý diễn ra trên dữ liệu **tuyến tính, float, không gian Rec.2020** (gam rộng, không
cắt màu bão hoà):

1. **Giải mã** (LibRaw): trừ mức đen, cân trắng "as shot", demosaic, xuất camera RGB tuyến tính
   16-bit. Demosaic mặc định là **RCD** (Ratio Corrected Demosaicing) do Rawka tự cài đặt
   (`core/src/demosaic_rcd.cpp`, đa luồng theo ô, gắn vào LibRaw qua callback `interpolate_bayer`);
   có thể chọn AHD, DCB, DHT, AAHD của LibRaw. X-Trans dùng Markesteijn 3 lượt.
   **Khôi phục vùng cháy** (`core/src/highlights.cpp`, mặc định bật với ảnh mới): giữ dữ liệu trên
   mức bão hoà của kênh cháy sớm nhất và dựng lại kênh bị cắt từ hai kênh còn lại cộng sắc độ đo ở
   viền vùng cháy ("opposed inpainting"); kéo thanh Trắng âm để đưa vùng đó về lại.
2. **Ma trận màu** (C++, float): camera RGB → sRGB tuyến tính (ma trận của LibRaw, từ
   ColorMatrix của DNG/Adobe) → Rec.2020. Tuỳ chọn **hồ sơ DCP** (`dcp.rs`): đọc ColorMatrix /
   ForwardMatrix 1–2, tìm điểm trắng từ cân trắng máy rồi nội suy theo nhiệt độ màu, áp
   HueSatMap và LookTable trong ProPhoto tuyến tính (HSV) như DNG SDK. Hồ sơ được tìm trong thư
   mục của ứng dụng, chỗ Adobe cài hồ sơ, `/usr/share/rawtherapee/dcpprofiles` và thư mục người
   dùng thêm (tên file hoặc thư mục cần chứa tên máy). Chưa áp đường cong tông của hồ sơ.
3. **Giảm nhiễu** (tuỳ chọn, `denoise.rs`): wavelet à trous 5 mức trên miền ổn định phương sai,
   tách độ sáng/màu, ngưỡng theo nhiễu ước lượng (MAD) của ảnh.
4. **Hiệu chỉnh ống kính** (Lensfun, tuỳ chọn): tối góc, quang sai màu ngang, méo hình; tính
   theo vùng (`rk_lens_correct_region`) nên dùng được cho cả xem 100% và xuất theo dải.
5. **Hình học** (`geometry.rs`): xoay 90°, lật, thẳng ảnh (xoay tinh), cắt.
6. **Develop** (Rust/WGSL, cùng một công thức):
   - cân bằng trắng tương đối: thích nghi sắc Bradford theo quỹ tích Planck (thang mired);
   - phơi sáng: nhân `2^EV`;
   - tone mapping **sigmoid** `y = a·xᶜ/(xᶜ+k)`, neo xám cảnh 0.12 → xám 18% màn hình và
     trắng cảm biến → trắng màn hình; thanh Tương phản điều khiển độ dốc `c`, thanh Trắng âm
     lùi điểm trắng cảnh tới +2 EV để lấy lại chi tiết vùng cháy;
   - **LUT tông** 3 × 1024 mẫu, tra theo thang cảm nhận `y^(1/2.2)`: vùng sáng/tối/trắng/đen
     (đường cong tham số, ép đơn điệu) rồi đường cong RGB và R/G/B (spline Fritsch–Carlson);
   - **HSL** 8 dải trong Oklab: xoay sắc, bão hoà, độ sáng; màu gần xám không bị ảnh hưởng.
7. **Đầu ra**: xem trước = ma trận Rec.2020→sRGB + OETF sRGB trên GPU; xuất file = LittleCMS
   (Rec.2020 tuyến tính → sRGB / Display P3 / Adobe RGB / ProPhoto, 8 hoặc 16 bit, có nhúng ICC),
   JPEG 4:4:4 hoặc TIFF 16-bit (Deflate + predictor, ghi theo dải), tuỳ chọn thu nhỏ theo cạnh dài
   (lọc hộp ảnh tuyến tính rồi kết xuất ở tỉ lệ đích). Xuất hàng loạt các ảnh chọn trong Thư viện,
   mỗi ảnh theo sidecar của nó (`export::export_file`).

Bước 3–5 đi qua một hàm chung `render::render_linear(mức nguồn, vùng đầu ra)`: ảnh xem trước
(cạnh dài ≤ 2048 px, nguồn là ảnh thu nhỏ), vùng xem 100% (nguồn là ảnh gốc) và file xuất
(ảnh gốc, theo dải 512 hàng) chỉ khác mức nguồn và vùng. Kết quả được cache theo tham số hình
học/ống kính/nhiễu, nên kéo thanh trượt develop chỉ cập nhật uniform và chạy lại compute shader
trên GPU. Không có GPU thì tự chuyển sang đường CPU (rayon). Test `cpu_and_gpu_agree` đảm bảo hai
đường lệch nhau không quá 1/255.

**Xem 100%**: khi phóng to quá độ phân giải của ảnh xem trước, giao diện xin lệnh
`render_region` cho đúng vùng đang nhìn thấy (đã làm tròn theo lưới 16 px) và phủ lên trên; 100%
nghĩa là một điểm ảnh gốc trên một điểm màn hình thật (đã tính `devicePixelRatio`).

### Ghép ảnh và DNG

`merge.rs` gộp các ảnh chọn trong Thư viện, kết quả là một **DNG tuyến tính** (`dng.rs`: LinearRaw
16-bit, ColorMatrix1, AsShotNeutral, BaselineExposure, EXIF) đặt cạnh ảnh đầu tiên kèm sidecar
chỉnh sẵn, nên chỉnh tiếp như một file RAW (Lensfun và hồ sơ DCP vẫn tìm được theo máy/ống kính).

- **HDR**: căn chỉnh bằng bitmap ngưỡng trung vị (MTB), tỉ lệ phơi sáng ước lượng từ dữ liệu, phát
  hiện cháy trong không gian máy ảnh, trộn theo trọng số và khử bóng ma theo khung tham chiếu.
- **Panorama**: góc Harris + mô tả mảng, RANSAC homography, ước lượng tiêu cự, tinh chỉnh chung
  (Levenberg–Marquardt) phép quay và tiêu cự, nắn thẳng, bù sáng, chiếu trụ/cầu/phối cảnh, trộn mềm,
  tự cắt viền trống.

### AI chạy trên máy

`ai.rs` dùng ONNX Runtime nạp động (crate `ort`). Ảnh không rời khỏi máy. Lần đầu dùng, Rawka hỏi
rồi tải vào `<thư mục dữ liệu>/ai` (kiểm SHA-256):

- **Gói chạy**, chọn theo máy: Linux + card NVIDIA → ONNX Runtime GPU 1.23.2 với CUDA 12/cuDNN 9
  (thư viện phân phối lại của NVIDIA, ~1,9 GB, nạp trước nên không cần `LD_LIBRARY_PATH`);
  Windows → DirectML; macOS → CoreML; còn lại → CPU (dùng luôn ONNX Runtime của hệ thống nếu có).
  GPU lỗi thì tự chạy CPU; Cài đặt AI cho biết thiết bị đang dùng và xoá gói được.
- **Mô hình**: IS-Net "general use" (Apache-2.0) cho **mặt nạ Chủ thể**; SCUNet "real PSNR"
  (Apache-2.0) cho **Khử nhiễu AI**, tạo `<tên>-Denoise.dng` mang theo chỉnh sửa của ảnh gốc.
  Đo trên RTX 3050 Laptop: ~3,3 s/megapixel (ảnh 24 MP ~85 s); CPU 8 nhân: ~38 s/megapixel.

### Sidecar, lịch sử, preset

- Sidecar `<ảnh>.rawka.json` (phiên bản 2) lưu `params`, `history` (tối đa 200 bước, mỗi bước có
  nhãn và toàn bộ tham số) và `history_index`. Mở lại ảnh là có lại lịch sử; Ctrl+Z / Ctrl+Shift+Z
  đi lùi/tiến. Sidecar phiên bản 1 vẫn đọc được.
- Preset lưu trong thư mục cấu hình của ứng dụng (`<thư mục cấu hình>/io.github.kyhoa013at.rawka/presets/*.json`), chỉ chứa
  các nhóm tham số được chọn khi lưu (cân trắng, tông & màu, chi tiết, ống kính, cắt & xoay).
  Áp preset là ghép các khoá đó vào tham số hiện có. "⧉" áp cho nhiều file RAW cùng lúc: chỉ ghi
  sidecar (thêm một bước lịch sử), không cần giải mã ảnh.
- Sao chép / dán thiết lập (Ctrl+Shift+C / Ctrl+Shift+V, thẻ "Thiết lập"): chọn nhóm như preset,
  thêm "Mặt nạ"; mặc định không chép cắt & xoay và mặt nạ. Thiết lập đã chép còn sau khi khởi động
  lại. "Như ảnh trước" (Ctrl+Alt+V) áp toàn bộ thiết lập (trừ mặt nạ) của ảnh vừa chỉnh. Trong Thư
  viện: dán cho các ảnh đã chọn, hoặc "Đồng bộ thiết lập" từ ảnh đang chọn chính sang các ảnh còn
  lại; ảnh chưa mở chỉ ghi sidecar, thumbnail tự dựng lại.
- Snapshot (thẻ "Snapshot"): lưu trạng thái hiện tại có tên vào sidecar (`snapshots`), nhấp để
  quay về (thành một bước lịch sử), ↻ ghi đè, × xoá.
- Bản sao ảo (Ctrl+'): bộ chỉnh sửa độc lập cho cùng file RAW, hiện trong Thư viện là `ANH#2.CR3`
  (huy hiệu ⧉, ngay sau ảnh gốc) với sidecar riêng `ANH#2.CR3.rawka.json`; sao/nhãn riêng (không
  ghi `.xmp`), xuất ra `ANH_vc2.jpg`. Xoá bản sao chỉ xoá sidecar của nó.

## Cấu trúc thư mục

```
core/                 Lõi C++ (CMake)
crates/rawka-sys/     FFI + build.rs (CMake, pkg-config / vcpkg)
crates/rawka-engine/  Pipeline, GPU, sidecar; examples/develop.rs (CLI thử nghiệm)
src-tauri/            Ứng dụng Tauri 2
ui/                   Giao diện web (không cần bundler)
docs/                 Lộ trình, logo
```

## Build

Cần chung: **Rust** (stable, ≥ 1.80), **CMake** ≥ 3.16, trình biên dịch **C++17**,
**Node.js** ≥ 18 (chỉ để chạy Tauri CLI).

### Linux (Ubuntu/Debian)

```bash
sudo apt install build-essential cmake pkg-config \
  libraw-dev liblcms2-dev liblensfun-dev \
  libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev \
  mesa-vulkan-drivers
```

`liblensfun-dev` là bắt buộc với bản build mặc định, vì feature `lensfun` được bật sẵn
(thiếu nó thì `pkg-config` báo không tìm thấy `lensfun`; muốn bỏ thì xem `--no-default-features`
ở dưới). `mesa-vulkan-drivers` cho phép xem trước bằng Vulkan trên GPU Intel/AMD.

Fedora: `sudo dnf install cmake gcc-c++ LibRaw-devel lcms2-devel lensfun-devel webkit2gtk4.1-devel gtk3-devel librsvg2-devel`.
Arch: `sudo pacman -S cmake libraw lcms2 lensfun webkit2gtk-4.1 gtk3 librsvg`.

### macOS

```bash
xcode-select --install
brew install cmake pkg-config libraw little-cms2 lensfun
```

### Windows

1. Cài **Visual Studio 2022 Build Tools** (workload "Desktop development with C++"), **CMake**,
   **Rust** (toolchain `stable-x86_64-pc-windows-msvc`), **Node.js**. WebView2 đã có sẵn trên
   Windows 10/11.
2. Cài phụ thuộc C++ qua [vcpkg](https://github.com/microsoft/vcpkg):

   ```powershell
   git clone https://github.com/microsoft/vcpkg C:\vcpkg
   C:\vcpkg\bootstrap-vcpkg.bat
   C:\vcpkg\vcpkg install libraw lcms lensfun --triplet x64-windows-static-md
   setx VCPKG_ROOT C:\vcpkg
   ```

   Mở terminal mới để biến `VCPKG_ROOT` có hiệu lực.

> Windows chưa được build thử trong CI. Nếu bước link Lensfun (kéo theo GLib) báo lỗi, build
> tạm không có Lensfun: thêm `--no-default-features` (xem bên dưới).

### Chạy

```bash
npm install          # cài Tauri CLI
npm run dev          # chạy ứng dụng (bản debug, tự build Rust + C++)
npm run build        # đóng gói bản phát hành (.msi/.exe, .dmg/.app, .deb/.AppImage)
```

Không cần giao diện, thử pipeline bằng dòng lệnh:

```bash
cargo run --release -p rawka-engine --example develop -- ANH.NEF ra.jpg --ev 0.5 --temp 15 --contrast 20 --lens \
  --nr-luma 30 --angle 2 --crop 0.1,0.1,0.8,0.8 --demosaic rcd --crop100 vung_100.png
```

Ghép ảnh, khử nhiễu AI và cài gói AI từ dòng lệnh (mô hình lấy từ `RAWKA_MODELS_DIR`):

```bash
cargo run --release -p rawka-engine --example merge -- hdr ra-HDR.dng A.ARW B.ARW C.ARW
cargo run --release -p rawka-engine --example merge -- pano ra-Pano.dng 1.ARW 2.ARW 3.ARW   # pano-sph, pano-persp
RAWKA_MODELS_DIR=~/rawka-ai cargo run --release -p rawka-engine --example merge -- denoise ANH.ARW 60
RAWKA_MODELS_DIR=~/rawka-ai cargo run --release -p rawka-engine --example aiinstall -- cuda
cargo run --release -p rawka-engine --example synth -- hdr|pano ANH.ARW thu_muc   # tạo bộ ảnh thử
```

Kiểm thử:

```bash
cargo test -p rawka-sys -p rawka-engine
```

Không có Lensfun: `cargo build -p rawka-app --no-default-features`
(hoặc `npm run dev -- -- --no-default-features`).

Biến môi trường:

- `RAWKA_CPU=1`: buộc xem trước bằng CPU.
- `WGPU_BACKEND=vulkan|metal|dx12|gl`: chọn backend GPU. Mặc định Rawka ưu tiên Vulkan/Metal/DX12
  và chỉ thử OpenGL khi không có backend nào trong số đó.
- `RAWKA_MODELS_DIR`: thư mục mô hình/gói AI cho công cụ dòng lệnh và kiểm thử (ứng dụng dùng
  `<thư mục dữ liệu>/ai`). Có mô hình thì kiểm thử khử nhiễu chạy thật, không thì bỏ qua.
- `ORT_DYLIB_PATH`: dùng một thư viện ONNX Runtime cụ thể (khi chưa cài gói chạy).
- `RUST_LOG=debug`: xem log chi tiết (mặc định log nội bộ của wgpu bị lọc từ mức warn).

## Phím tắt

| Phím | Tác dụng |
|---|---|
| `Ctrl/⌘ + O` | Mở ảnh |
| `Ctrl/⌘ + Shift + E` | Xuất JPEG |
| giữ `\` | Xem ảnh trước khi chỉnh |
| cuộn chuột / pinch | Phóng to, thu nhỏ quanh con trỏ |
| kéo ảnh | Di chuyển khi đã phóng to |
| `0` / `1` / `Z` / nhấp đúp ảnh | Vừa khung / 100% (điểm ảnh gốc) / chuyển qua lại |
| `+` / `-` | Phóng to / thu nhỏ |
| `R` | Bật/tắt công cụ cắt & xoay (`Enter`/`Esc` để xong) |
| `Ctrl/⌘ + [` / `]` | Xoay trái / phải 90° |
| `Ctrl/⌘ + Z` / `Ctrl/⌘ + Shift + Z` | Lùi / tiến trong lịch sử |
| `Q` | Bật/tắt công cụ xoá vết (`[` `]` đổi cỡ, `Delete` xoá vết đang chọn) |
| `Y` | So sánh trước/sau (tắt → chia đôi → cạnh nhau) |
| `K` (Thư viện) | Gõ từ khoá cho ảnh đã chọn |
| `B` (Thư viện) | Thêm ảnh đã chọn vào bộ sưu tập dùng gần nhất |
| nhấp đúp thanh trượt | Đặt lại giá trị đó |

## Giấy phép

Chưa chọn giấy phép. Lưu ý: LibRaw (LGPL-2.1/CDDL) và Lensfun (LGPL-3) cho phép dùng trong
phần mềm đóng nguồn khi link đúng cách. RCD trong `core/src/demosaic_rcd.cpp` là cài đặt riêng,
viết lại từ mô tả thuật toán, không chép mã GPL. AMaZE chưa có: các bản cài đặt hiện có
(RawTherapee/darktable) đều GPL-3, mượn mã đó thì toàn bộ ứng dụng phải theo GPL-3.

Mô hình AI và thư viện chạy không đi kèm bản cài, chỉ tải khi người dùng đồng ý: IS-Net (DIS,
Apache-2.0, bản ONNX của rembg), SCUNet (Apache-2.0, bản ONNX của Heliosoph/scunet-onnx), ONNX
Runtime (MIT), CUDA/cuDNN (giấy phép phân phối lại của NVIDIA), DirectML (giấy phép Microsoft).
