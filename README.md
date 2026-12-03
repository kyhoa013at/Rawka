<p align="center"><img src="docs/logo.png" width="96" alt="Rawka" /></p>

# Rawka

Trình chỉnh ảnh RAW cho desktop (Windows, macOS, Linux), bố cục kiểu Lightroom, chỉnh sửa
**không phá huỷ**: ảnh gốc không bao giờ bị ghi đè, mọi thay đổi chỉ là tham số được lưu
trong file sidecar `<tên ảnh>.rawka.json` đặt cạnh file RAW.

> Trạng thái: **khung dự án + MVP**. Đã có: mở RAW, cân bằng trắng (nhiệt độ/tint),
> phơi sáng, tương phản, vùng sáng/tối/trắng/đen, đường cong tông, HSL, histogram trực tiếp
> có cảnh báo cắt, hiệu chỉnh ống kính (Lensfun), xem trước thời gian thực trên GPU,
> xuất JPEG sRGB độ phân giải đầy đủ. Xem [docs/ROADMAP.md](docs/ROADMAP.md).

## Kiến trúc

Kiến trúc lai gồm ba tầng:

```
┌──────────────────────────────────────────────────────────────┐
│  Giao diện (ui/)  HTML/CSS/JS thuần, chạy trong WebView Tauri │
│  thanh trượt, histogram, lịch sử, điều hướng, filmstrip       │
└───────────────▲──────────────────────────────┬───────────────┘
                │ RGBA8 (IPC nhị phân)          │ invoke(params)
┌───────────────┴──────────────────────────────▼───────────────┐
│  src-tauri/  (Rust) lệnh Tauri: open_raw, render_preview,     │
│              save_params, export_jpeg                         │
├──────────────────────────────────────────────────────────────┤
│  crates/rawka-engine  (Rust)                                  │
│   params.rs   tham số + sidecar JSON (không phá huỷ)          │
│   pipeline.rs toán học màu/tone, đường CPU tham chiếu         │
│   gpu.rs      wgpu + shaders/develop.wgsl (xem trước realtime) │
├──────────────────────────────────────────────────────────────┤
│  crates/rawka-sys  (Rust) FFI tới C API, build.rs gọi CMake   │
├──────────────────────────────────────────────────────────────┤
│  core/  (C++17) rawka_core.h — C API nhỏ                       │
│   decode.cpp  LibRaw: giải mã, demosaic, ma trận màu          │
│   color.cpp   LittleCMS: Rec.2020 → sRGB, hồ sơ ICC           │
│   lens.cpp    Lensfun: méo hình, quang sai màu, tối góc        │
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

1. **Giải mã** (LibRaw): trừ mức đen, cân trắng "as shot", demosaic (AHD mặc định, DHT tuỳ
   chọn), xuất camera RGB tuyến tính 16-bit.
2. **Ma trận màu** (C++, float): camera RGB → sRGB tuyến tính (ma trận của LibRaw, từ
   ColorMatrix của DNG/Adobe) → Rec.2020. Đây là chỗ sẽ cắm hồ sơ **DNG/DCP** (ForwardMatrix,
   HueSatMap, LookTable).
3. **Hiệu chỉnh ống kính** (Lensfun, tuỳ chọn): tối góc, quang sai màu ngang, méo hình.
4. **Develop** (Rust/WGSL, cùng một công thức):
   - cân bằng trắng tương đối: thích nghi sắc Bradford theo quỹ tích Planck (thang mired);
   - phơi sáng: nhân `2^EV`;
   - tone mapping **sigmoid** `y = a·xᶜ/(xᶜ+k)`, neo xám cảnh 0.12 → xám 18% màn hình và
     trắng cảm biến → trắng màn hình; thanh Tương phản điều khiển độ dốc `c`, thanh Trắng âm
     lùi điểm trắng cảnh tới +2 EV để lấy lại chi tiết vùng cháy;
   - **LUT tông** 3 × 1024 mẫu, tra theo thang cảm nhận `y^(1/2.2)`: vùng sáng/tối/trắng/đen
     (đường cong tham số, ép đơn điệu) rồi đường cong RGB và R/G/B (spline Fritsch–Carlson);
   - **HSL** 8 dải trong Oklab: xoay sắc, bão hoà, độ sáng; màu gần xám không bị ảnh hưởng.
5. **Đầu ra**: xem trước = ma trận Rec.2020→sRGB + OETF sRGB trên GPU; xuất file = LittleCMS
   (Rec.2020 tuyến tính → sRGB 8-bit), JPEG có nhúng ICC sRGB.

Xem trước dùng ảnh thu nhỏ (cạnh dài ≤ 2048 px) nằm sẵn trên GPU; kéo thanh trượt chỉ cập
nhật uniform và chạy lại compute shader. Không có GPU thì tự chuyển sang đường CPU (rayon).
Test `cpu_and_gpu_agree` đảm bảo hai đường lệch nhau không quá 1/255.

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
cargo run --release -p rawka-engine --example develop -- ANH.NEF ra.jpg --ev 0.5 --temp 15 --contrast 20 --lens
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
- `RUST_LOG=debug`: xem log chi tiết (mặc định log nội bộ của wgpu bị lọc từ mức warn).

## Phím tắt

| Phím | Tác dụng |
|---|---|
| `Ctrl/⌘ + O` | Mở ảnh |
| `Ctrl/⌘ + Shift + E` | Xuất JPEG |
| giữ `\` | Xem ảnh trước khi chỉnh |
| cuộn chuột / pinch | Phóng to, thu nhỏ quanh con trỏ |
| kéo ảnh | Di chuyển khi đã phóng to |
| `0` / `1` / `Z` / nhấp đúp ảnh | Vừa khung / 100% / chuyển qua lại |
| `+` / `-` | Phóng to / thu nhỏ |
| nhấp đúp thanh trượt | Đặt lại giá trị đó |

## Giấy phép

Chưa chọn giấy phép. Lưu ý: LibRaw (LGPL-2.1/CDDL) và Lensfun (LGPL-3) cho phép dùng trong
phần mềm đóng nguồn khi link đúng cách; nếu sau này mượn mã demosaic RCD/AMaZE từ
RawTherapee/darktable (GPL-3) thì toàn bộ ứng dụng phải theo GPL-3.
