//! Tính năng AI chạy trên máy (ONNX Runtime): nhận diện chủ thể cho mặt nạ, khử nhiễu.
//!
//! - Thư viện ONNX Runtime nạp động lúc dùng lần đầu (`ORT_DYLIB_PATH`, thư mục mô hình, hoặc
//!   thư viện hệ thống), ứng dụng không phải đóng gói kèm.
//! - Mô hình (giấy phép mở) tải về thư mục mô hình khi người dùng bật tính năng lần đầu, kiểm
//!   tra SHA-256 trước khi dùng:
//!   - Chủ thể: IS-Net "general use" (DIS, Apache-2.0), bản ONNX của dự án rembg.
//!   - Khử nhiễu: SCUNet "real PSNR" (Apache-2.0), bản ONNX của Heliosoph/scunet-onnx.

use crate::masks::{self, MaskRaster};
use crate::merge::{self, MergeResult, Progress};
use crate::{EngineError, Result};
use rawka_sys::LinearImage;
use rayon::prelude::*;
use serde::Serialize;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub struct ModelFile {
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

pub struct ModelSpec {
    pub id: &'static str,
    pub title: &'static str,
    pub license: &'static str,
    pub files: &'static [ModelFile],
}

pub const SUBJECT: ModelSpec = ModelSpec {
    id: "subject",
    title: "Nhận diện chủ thể (IS-Net)",
    license: "Apache-2.0",
    files: &[ModelFile {
        name: "isnet-general-use.onnx",
        url: "https://github.com/danielgatis/rembg/releases/download/v0.0.0/isnet-general-use.onnx",
        sha256: "60920e99c45464f2ba57bee2ad08c919a52bbf852739e96947fbb4358c0d964a",
        size: 178_648_008,
    }],
};

pub const DENOISE: ModelSpec = ModelSpec {
    id: "denoise",
    title: "Khử nhiễu (SCUNet)",
    license: "Apache-2.0",
    files: &[
        ModelFile {
            name: "scunet_color_real_psnr.onnx",
            url: "https://huggingface.co/Heliosoph/scunet-onnx/resolve/6d11417ee2fbcc73783c502a238ac115097754fe/scunet_color_real_psnr.onnx",
            sha256: "231be201ab413dbc999d7951caa9844846b93a12a40a41e037d6b5888ed4e88c",
            size: 3_798_678,
        },
        // Trọng số ngoài: phải nằm cạnh file .onnx, đúng tên này.
        ModelFile {
            name: "scunet_color_real_psnr.onnx.data",
            url: "https://huggingface.co/Heliosoph/scunet-onnx/resolve/6d11417ee2fbcc73783c502a238ac115097754fe/scunet_color_real_psnr.onnx.data",
            sha256: "98825ea1210b641c71e5f052f582c70c49fd44b35387ebe2c034268c17df3feb",
            size: 73_138_176,
        },
    ],
};

pub const MODELS: [&ModelSpec; 2] = [&SUBJECT, &DENOISE];

pub fn model_by_id(id: &str) -> Option<&'static ModelSpec> {
    MODELS.iter().copied().find(|m| m.id == id)
}

// ------------------------------------------------------------------ thư mục, trạng thái

static MODELS_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Đặt thư mục chứa mô hình (ứng dụng gọi một lần khi khởi động).
pub fn set_models_dir(dir: PathBuf) {
    let _ = MODELS_DIR.set(dir);
}

/// Thư mục mô hình: đã đặt, hoặc biến môi trường `RAWKA_MODELS_DIR` (dòng lệnh, kiểm thử).
pub fn models_dir() -> Result<PathBuf> {
    if let Some(d) = MODELS_DIR.get() {
        return Ok(d.clone());
    }
    std::env::var_os("RAWKA_MODELS_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| EngineError::Invalid("chưa đặt thư mục mô hình AI".into()))
}

/// Mô hình đã tải đủ (kích thước đúng; SHA-256 đã kiểm lúc tải).
pub fn model_ready(spec: &ModelSpec) -> bool {
    let Ok(dir) = models_dir() else { return false };
    spec.files.iter().all(|f| std::fs::metadata(dir.join(f.name)).map(|m| m.len() == f.size).unwrap_or(false))
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelStatus {
    pub id: String,
    pub title: String,
    pub license: String,
    pub size_mb: f32,
    pub ready: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PackStatus {
    pub id: String,
    pub title: String,
    pub size_mb: f32,
    pub ready: bool,
    pub recommended: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AiStatus {
    /// Thư viện ONNX Runtime đang dùng (đã nạp), nếu đã nạp.
    pub runtime: Option<String>,
    /// Thiết bị chạy mô hình ("GPU NVIDIA (CUDA)", "CPU"…), biết sau lần chạy đầu.
    pub device: Option<String>,
    /// Gói chạy đã cài sau khi ONNX Runtime đã nạp: cần khởi động lại để dùng.
    pub restart_needed: bool,
    pub has_nvidia: bool,
    /// Có ONNX Runtime của hệ thống (chạy CPU được mà không cần tải gói).
    pub system_runtime: bool,
    pub packs: Vec<PackStatus>,
    pub models_dir: Option<String>,
    pub models: Vec<ModelStatus>,
}

pub fn status() -> AiStatus {
    let rec = recommended_pack().map(|p| p.id);
    let loaded = if RUNTIME_STARTED.load(Ordering::SeqCst) { runtime().ok() } else { None };
    let best_ready = packs().into_iter().find(|p| pack_ready(p) && (p.ep != Ep::Cuda || has_nvidia_driver()));
    AiStatus {
        runtime: loaded.map(|r| r.path.clone()),
        device: DEVICE.lock().ok().and_then(|d| d.clone()),
        restart_needed: match (loaded, best_ready) {
            (Some(rt), Some(p)) => rt.ep != p.ep,
            _ => false,
        },
        has_nvidia: has_nvidia_driver(),
        system_runtime: system_candidates().iter().any(|p| p.components().count() > 1 && p.exists()),
        packs: packs()
            .into_iter()
            .map(|p| PackStatus {
                id: p.id.into(),
                title: p.title.into(),
                size_mb: p.files.iter().map(|f| f.size).sum::<u64>() as f32 / 1e6,
                ready: pack_ready(p),
                recommended: Some(p.id) == rec,
            })
            .collect(),
        models_dir: models_dir().ok().map(|d| d.to_string_lossy().into_owned()),
        models: MODELS
            .iter()
            .map(|m| ModelStatus {
                id: m.id.into(),
                title: m.title.into(),
                license: m.license.into(),
                size_mb: m.files.iter().map(|f| f.size).sum::<u64>() as f32 / 1e6,
                ready: model_ready(m),
            })
            .collect(),
    }
}

// ------------------------------------------------------------------ tải mô hình

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Tải các file còn thiếu của mô hình. `report(đã tải, tổng)` theo byte; huỷ bằng `cancel`.
pub fn download(spec: &ModelSpec, cancel: &AtomicBool, report: &dyn Fn(u64, u64)) -> Result<()> {
    let dir = models_dir()?;
    std::fs::create_dir_all(&dir)?;
    let total: u64 = spec.files.iter().map(|f| f.size).sum();
    let mut done: u64 = 0;
    for f in spec.files {
        let dest = dir.join(f.name);
        if !std::fs::metadata(&dest).map(|m| m.len() == f.size).unwrap_or(false) {
            let base = done;
            fetch(f.url, f.sha256, f.size, &dest, cancel, &|got| report(base + got, total))?;
        }
        done += f.size;
        report(done, total);
    }
    Ok(())
}

// ------------------------------------------------------------------ gói chạy (ONNX Runtime + GPU)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ep {
    /// CPU (ONNX Runtime có sẵn hoặc gói CPU).
    Cpu,
    /// NVIDIA CUDA + cuDNN.
    Cuda,
    /// DirectX 12 (mọi card trên Windows).
    DirectMl,
    /// Apple CoreML (GPU/Neural Engine trên macOS).
    CoreMl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Archive {
    Tgz,
    Zip,
}

pub struct PackFile {
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
    pub archive: Archive,
}

/// Bộ thư viện chạy mô hình tải khi cần: ONNX Runtime (+ thư viện GPU).
pub struct RuntimePack {
    pub id: &'static str,
    pub title: &'static str,
    pub ep: Ep,
    pub files: &'static [PackFile],
    /// Chỉ lấy ra các file có tên này (tên file, không kể thư mục).
    pub keep: &'static [&'static str],
    /// Đoạn phải có trong đường dẫn trong gói (chọn đúng nền tảng); rỗng = mọi đường dẫn.
    pub path_filter: &'static str,
    /// Thư viện ONNX Runtime chính.
    pub entry: &'static str,
    /// Nạp trước (toàn cục) để ONNX Runtime tìm thấy theo tên, không cần LD_LIBRARY_PATH.
    pub preload: &'static [&'static str],
}

const CUDNN_LIBS: [&str; 11] = [
    "libcudnn_graph.so.9",
    "libcudnn_engines_tensor_ir.so.9",
    "libcudnn_engines_precompiled.so.9",
    "libcudnn_engines_runtime_compiled.so.9",
    "libcudnn_heuristic.so.9",
    "libcudnn_ops.so.9",
    "libcudnn_cnn.so.9",
    "libcudnn_adv.so.9",
    "libcudnn_ext.so.9",
    "libcudnn.so.9",
    "libnvrtc-builtins.so.12.9",
];

macro_rules! cuda_preload {
    () => {
        &[
            "libcudart.so.12",
            "libnvJitLink.so.12",
            "libnvrtc-builtins.so.12.9",
            "libnvrtc.so.12",
            "libcublasLt.so.12",
            "libcublas.so.12",
            "libcurand.so.10",
            "libcufft.so.11",
            "libcudnn_graph.so.9",
            "libcudnn_engines_tensor_ir.so.9",
            "libcudnn_engines_precompiled.so.9",
            "libcudnn_engines_runtime_compiled.so.9",
            "libcudnn_heuristic.so.9",
            "libcudnn_ops.so.9",
            "libcudnn_cnn.so.9",
            "libcudnn_adv.so.9",
            "libcudnn_ext.so.9",
            "libcudnn.so.9",
        ]
    };
}

/// Linux x86-64, card NVIDIA: ONNX Runtime GPU 1.23.2 (CUDA 12) + CUDA/cuDNN của NVIDIA (gói
/// pip phân phối lại được). Khoảng 1,9 GB tải về.
pub const PACK_CUDA_LINUX: RuntimePack = RuntimePack {
    id: "cuda",
    title: "GPU NVIDIA (CUDA)",
    ep: Ep::Cuda,
    files: &[
        PackFile {
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-linux-x64-gpu-1.23.2.tgz",
            sha256: "2083e361072a79ce16a90dcd5f5cb3ab92574a82a3ce0ac01e5cfa3158176f53",
            size: 240_893_669,
            archive: Archive::Tgz,
        },
        PackFile {
            url: "https://files.pythonhosted.org/packages/bc/46/a92db19b8309581092a3add7e6fceb4c301a3fd233969856a8cbf042cd3c/nvidia_cuda_runtime_cu12-12.9.79-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl",
            sha256: "25bba2dfb01d48a9b59ca474a1ac43c6ebf7011f1b0b8cc44f54eb6ac48a96c3",
            size: 3_493_179,
            archive: Archive::Zip,
        },
        PackFile {
            url: "https://files.pythonhosted.org/packages/7b/ea/9b6c36aef90766eebb4763aded157039e797ae9789c9c216e960d1d3cd47/nvidia_cublas_cu12-12.9.3.13-py3-none-manylinux_2_27_x86_64.whl",
            sha256: "d7d51055f161b317c7105ddaae90e71eda059026074ffef93cf7cde2886bfe72",
            size: 581_217_458,
            archive: Archive::Zip,
        },
        PackFile {
            url: "https://files.pythonhosted.org/packages/95/f4/61e6996dd20481ee834f57a8e9dca28b1869366a135e0d42e2aa8493bdd4/nvidia_cufft_cu12-11.4.1.4-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl",
            sha256: "c67884f2a7d276b4b80eb56a79322a95df592ae5e765cf1243693365ccab4e28",
            size: 200_877_592,
            archive: Archive::Zip,
        },
        PackFile {
            url: "https://files.pythonhosted.org/packages/31/44/193a0e171750ca9f8320626e8a1f2381e4077a65e69e2fb9708bd479e34a/nvidia_curand_cu12-10.3.10.19-py3-none-manylinux_2_27_x86_64.whl",
            sha256: "49b274db4780d421bd2ccd362e1415c13887c53c214f0d4b761752b8f9f6aa1e",
            size: 68_295_626,
            archive: Archive::Zip,
        },
        PackFile {
            url: "https://files.pythonhosted.org/packages/b0/d4/61e0dbc4673928440c8be78293ae2eb8c485889d29e71b09cc3041934c59/nvidia_cudnn_cu12-9.29.0.40-py3-none-manylinux_2_27_x86_64.whl",
            sha256: "d9b9184290e7f9997bcd7ccaef4e992f7f736e0717755bbd6002afac611e97aa",
            size: 722_408_951,
            archive: Archive::Zip,
        },
        PackFile {
            url: "https://files.pythonhosted.org/packages/b8/85/e4af82cc9202023862090bfca4ea827d533329e925c758f0cde964cb54b7/nvidia_cuda_nvrtc_cu12-12.9.86-py3-none-manylinux2010_x86_64.manylinux_2_12_x86_64.whl",
            sha256: "210cf05005a447e29214e9ce50851e83fc5f4358df8b453155d5e1918094dcb4",
            size: 89_568_129,
            archive: Archive::Zip,
        },
        PackFile {
            url: "https://files.pythonhosted.org/packages/46/0c/c75bbfb967457a0b7670b8ad267bfc4fffdf341c074e0a80db06c24ccfd4/nvidia_nvjitlink_cu12-12.9.86-py3-none-manylinux2010_x86_64.manylinux_2_12_x86_64.whl",
            sha256: "e3f1171dbdc83c5932a45f0f4c99180a70de9bd2718c1ab77d14104f6d7147f9",
            size: 39_748_338,
            archive: Archive::Zip,
        },
    ],
    keep: &[
        "libonnxruntime.so.1.23.2",
        "libonnxruntime_providers_shared.so",
        "libonnxruntime_providers_cuda.so",
        "libcudart.so.12",
        "libcublas.so.12",
        "libcublasLt.so.12",
        "libcurand.so.10",
        "libcufft.so.11",
        "libnvJitLink.so.12",
        "libnvrtc.so.12",
        CUDNN_LIBS[0],
        CUDNN_LIBS[1],
        CUDNN_LIBS[2],
        CUDNN_LIBS[3],
        CUDNN_LIBS[4],
        CUDNN_LIBS[5],
        CUDNN_LIBS[6],
        CUDNN_LIBS[7],
        CUDNN_LIBS[8],
        CUDNN_LIBS[9],
        CUDNN_LIBS[10],
    ],
    path_filter: "",
    entry: "libonnxruntime.so.1.23.2",
    preload: cuda_preload!(),
};

/// Linux x86-64 không có card NVIDIA và không có ONNX Runtime của hệ thống.
pub const PACK_CPU_LINUX: RuntimePack = RuntimePack {
    id: "cpu",
    title: "CPU",
    ep: Ep::Cpu,
    files: &[PackFile {
        url: "https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-linux-x64-1.23.2.tgz",
        sha256: "1fa4dcaef22f6f7d5cd81b28c2800414350c10116f5fdd46a2160082551c5f9b",
        size: 8_309_231,
        archive: Archive::Tgz,
    }],
    keep: &["libonnxruntime.so.1.23.2", "libonnxruntime_providers_shared.so"],
    path_filter: "",
    entry: "libonnxruntime.so.1.23.2",
    preload: &[],
};

/// Windows x64: DirectML (mọi card DirectX 12).
pub const PACK_DIRECTML_WINDOWS: RuntimePack = RuntimePack {
    id: "directml",
    title: "GPU (DirectML)",
    ep: Ep::DirectMl,
    files: &[
        PackFile {
            url: "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime.directml/1.23.0/microsoft.ml.onnxruntime.directml.1.23.0.nupkg",
            sha256: "a33ec2382b3c440bab74042a135733bb6e5085f293b908d3997688a58fe307e7",
            size: 12_746_067,
            archive: Archive::Zip,
        },
        PackFile {
            url: "https://api.nuget.org/v3-flatcontainer/microsoft.ai.directml/1.15.4/microsoft.ai.directml.1.15.4.nupkg",
            sha256: "4e7cb7ddce8cf837a7a75dc029209b520ca0101470fcdf275c1f49736a3615b9",
            size: 202_292_617,
            archive: Archive::Zip,
        },
    ],
    keep: &["onnxruntime.dll", "onnxruntime_providers_shared.dll", "DirectML.dll"],
    path_filter: "x64",
    entry: "onnxruntime.dll",
    preload: &["DirectML.dll"],
};

/// macOS (Intel và Apple Silicon): bản chính thức có CoreML.
pub const PACK_COREML_MACOS: RuntimePack = RuntimePack {
    id: "coreml",
    title: "GPU/Neural Engine (CoreML)",
    ep: Ep::CoreMl,
    files: &[PackFile {
        url: "https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-osx-universal2-1.23.2.tgz",
        sha256: "49ae8e3a66ccb18d98ad3fe7f5906b6d7887df8a5edd40f49eb2b14e20885809",
        size: 42_818_339,
        archive: Archive::Tgz,
    }],
    keep: &["libonnxruntime.1.23.2.dylib"],
    path_filter: "",
    entry: "libonnxruntime.1.23.2.dylib",
    preload: &[],
};

/// Các gói dùng được trên máy này, ưu tiên trước.
pub fn packs() -> Vec<&'static RuntimePack> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        vec![&PACK_CUDA_LINUX, &PACK_CPU_LINUX]
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        vec![&PACK_DIRECTML_WINDOWS]
    } else if cfg!(target_os = "macos") {
        vec![&PACK_COREML_MACOS]
    } else {
        Vec::new()
    }
}

pub fn pack_by_id(id: &str) -> Option<&'static RuntimePack> {
    packs().into_iter().find(|p| p.id == id)
}

fn pack_dir(p: &RuntimePack) -> Result<PathBuf> {
    Ok(models_dir()?.join(format!("runtime-{}", p.id)))
}

const READY: &str = "READY";

pub fn pack_ready(p: &RuntimePack) -> bool {
    pack_dir(p).map(|d| d.join(READY).is_file() && d.join(p.entry).is_file()).unwrap_or(false)
}

/// Máy có driver NVIDIA (thư viện CUDA của driver nạp được).
pub fn has_nvidia_driver() -> bool {
    static R: OnceLock<bool> = OnceLock::new();
    *R.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return false;
        }
        // SAFETY: chỉ nạp thư viện của driver để kiểm tra, không gọi hàm nào.
        unsafe { libloading::Library::new("libcuda.so.1") }.is_ok()
    })
}

/// Gói nên dùng trên máy này (GPU nếu có thể).
pub fn recommended_pack() -> Option<&'static RuntimePack> {
    let ps = packs();
    ps.iter().copied().find(|p| p.ep != Ep::Cpu && (p.ep != Ep::Cuda || has_nvidia_driver())).or_else(|| ps.first().copied())
}

/// Tải một file về `dest` (qua `.part`), kiểm tra kích thước và SHA-256.
fn fetch(url: &str, sha256: &str, size: u64, dest: &Path, cancel: &AtomicBool, report: &dyn Fn(u64)) -> Result<()> {
    use sha2::{Digest, Sha256};
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let part = dest.with_extension("part");
    log::info!("tải {name} từ {url}");
    let mut resp = ureq::get(url).call().map_err(|e| EngineError::Invalid(format!("không tải được {name}: {e}")))?;
    let mut reader = resp.body_mut().as_reader();
    let mut out = std::io::BufWriter::new(std::fs::File::create(&part)?);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut got: u64 = 0;
    let mut last = std::time::Instant::now();
    loop {
        if cancel.load(Ordering::SeqCst) {
            drop(out);
            let _ = std::fs::remove_file(&part);
            return Err(EngineError::Invalid("đã huỷ".into()));
        }
        let n = reader.read(&mut buf).map_err(|e| EngineError::Invalid(format!("lỗi mạng khi tải {name}: {e}")))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        got += n as u64;
        if last.elapsed().as_millis() > 150 {
            report(got);
            last = std::time::Instant::now();
        }
    }
    out.flush()?;
    drop(out);
    let sum = hex(&hasher.finalize());
    if got != size || sum != sha256 {
        let _ = std::fs::remove_file(&part);
        return Err(EngineError::Invalid(format!("file {name} tải về không đúng (kích thước {got}, SHA-256 {sum}); thử lại sau")));
    }
    std::fs::rename(&part, dest)?;
    report(got);
    Ok(())
}

/// Lấy các file cần giữ ra khỏi gói nén.
fn extract(archive: &Path, kind: Archive, pack: &RuntimePack, dir: &Path) -> Result<()> {
    let wanted = |path: &str| -> Option<String> {
        let base = path.rsplit('/').next()?;
        (pack.keep.contains(&base) && path.contains(pack.path_filter)).then(|| base.to_string())
    };
    let io = |e: std::io::Error| EngineError::Invalid(format!("giải nén {}: {e}", archive.display()));
    match kind {
        Archive::Tgz => {
            let f = std::fs::File::open(archive)?;
            let mut t = tar::Archive::new(flate2::read::GzDecoder::new(std::io::BufReader::new(f)));
            for e in t.entries().map_err(io)? {
                let mut e = e.map_err(io)?;
                if !e.header().entry_type().is_file() {
                    continue;
                }
                let path = e.path().map_err(io)?.to_string_lossy().into_owned();
                if let Some(base) = wanted(&path) {
                    let mut out = std::fs::File::create(dir.join(&base))?;
                    std::io::copy(&mut e, &mut out)?;
                }
            }
        }
        Archive::Zip => {
            let f = std::fs::File::open(archive)?;
            let mut z = zip::ZipArchive::new(std::io::BufReader::new(f))
                .map_err(|e| EngineError::Invalid(format!("giải nén {}: {e}", archive.display())))?;
            for i in 0..z.len() {
                let mut e = z.by_index(i).map_err(|e| EngineError::Invalid(format!("giải nén: {e}")))?;
                if !e.is_file() {
                    continue;
                }
                let name = e.name().map(|n| n.into_owned()).unwrap_or_default();
                if let Some(base) = wanted(&name) {
                    let mut out = std::fs::File::create(dir.join(&base))?;
                    std::io::copy(&mut e, &mut out)?;
                }
            }
        }
    }
    Ok(())
}

/// Tải và cài một gói chạy. `report(đã tải, tổng)` theo byte.
pub fn install_pack(pack: &RuntimePack, cancel: &AtomicBool, report: &dyn Fn(u64, u64)) -> Result<()> {
    let dir = pack_dir(pack)?;
    std::fs::create_dir_all(&dir)?;
    let _ = std::fs::remove_file(dir.join(READY));
    let total: u64 = pack.files.iter().map(|f| f.size).sum();
    let mut done = 0u64;
    for (i, f) in pack.files.iter().enumerate() {
        let tmp = dir.join(format!("download-{i}.{}", if f.archive == Archive::Tgz { "tgz" } else { "zip" }));
        let base = done;
        fetch(f.url, f.sha256, f.size, &tmp, cancel, &|got| report(base + got, total))?;
        let r = extract(&tmp, f.archive, pack, &dir);
        let _ = std::fs::remove_file(&tmp);
        r?;
        done += f.size;
    }
    let missing: Vec<&str> = pack.keep.iter().copied().filter(|n| !dir.join(n).is_file()).collect();
    if !missing.is_empty() {
        return Err(EngineError::Invalid(format!("gói {} thiếu: {}", pack.title, missing.join(", "))));
    }
    std::fs::write(dir.join(READY), pack.title)?;
    Ok(())
}

/// Xoá một gói đã cài (giải phóng dung lượng).
pub fn remove_pack(pack: &RuntimePack) -> Result<()> {
    let dir = pack_dir(pack)?;
    if dir.is_dir() {
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
}

// ------------------------------------------------------------------ ONNX Runtime

struct Runtime {
    env: ort::environment::Environment,
    path: String,
    ep: Ep,
    /// Thư viện nạp trước, giữ sống suốt chương trình.
    _preloaded: Vec<libloading::Library>,
}

fn system_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(p) = std::env::var_os("ORT_DYLIB_PATH") {
        v.push(PathBuf::from(p));
    }
    let names: &[&str] = if cfg!(windows) {
        &["onnxruntime.dll"]
    } else if cfg!(target_os = "macos") {
        &["libonnxruntime.dylib", "libonnxruntime.1.dylib"]
    } else {
        &["libonnxruntime.so", "libonnxruntime.so.1"]
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            v.extend(names.iter().map(|n| d.join(n)));
        }
    }
    if cfg!(target_os = "linux") {
        // Bản phân phối thường chỉ có tên kèm số phiên bản đầy đủ (libonnxruntime.so.1.23).
        for dir in ["/usr/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu", "/usr/lib64", "/usr/lib", "/usr/local/lib"] {
            if let Ok(rd) = std::fs::read_dir(dir) {
                let mut found: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("libonnxruntime.so")))
                    .collect();
                found.sort();
                v.extend(found.into_iter().rev());
            }
        }
    }
    v.extend(names.iter().map(PathBuf::from));
    v
}

/// Nạp trước thư viện của gói (toàn cục), lặp lại cho tới khi không nạp thêm được (thứ tự phụ
/// thuộc giữa các thư viện không cần đúng tuyệt đối).
fn preload(dir: &Path, names: &[&str]) -> std::result::Result<Vec<libloading::Library>, String> {
    let mut libs = Vec::new();
    let mut pending: Vec<&str> = names.to_vec();
    let mut last_err = String::new();
    while !pending.is_empty() {
        let before = pending.len();
        pending.retain(|n| {
            let p = dir.join(n);
            #[cfg(unix)]
            let r = unsafe {
                // SAFETY: thư viện của gói đã kiểm SHA-256; nạp toàn cục để ONNX Runtime/cuDNN dùng lại.
                libloading::os::unix::Library::open(
                    Some(&p),
                    libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_GLOBAL,
                )
                .map(libloading::Library::from)
            };
            #[cfg(not(unix))]
            let r = unsafe { libloading::Library::new(&p) };
            match r {
                Ok(l) => {
                    libs.push(l);
                    false
                }
                Err(e) => {
                    last_err = format!("{n}: {e}");
                    true
                }
            }
        });
        if pending.len() == before {
            return Err(last_err);
        }
    }
    Ok(libs)
}

fn init_at(p: &Path, ep: Ep, preloaded: Vec<libloading::Library>) -> std::result::Result<Runtime, String> {
    let r = std::panic::catch_unwind(|| ort::init_from(p));
    match r {
        Ok(Ok(b)) => match b.with_name("rawka").build() {
            Ok(env) => {
                log::info!("ONNX Runtime: {} ({ep:?})", p.display());
                Ok(Runtime { env, path: p.to_string_lossy().into_owned(), ep, _preloaded: preloaded })
            }
            Err(e) => Err(format!("{}: {e}", p.display())),
        },
        Ok(Err(e)) => Err(format!("{}: {e}", p.display())),
        Err(_) => Err(format!("{}: lỗi khi nạp", p.display())),
    }
}

/// Đã nạp ONNX Runtime chưa (nạp rồi thì đổi gói phải khởi động lại).
static RUNTIME_STARTED: AtomicBool = AtomicBool::new(false);

fn runtime() -> Result<&'static Runtime> {
    static RT: OnceLock<std::result::Result<Runtime, String>> = OnceLock::new();
    RT.get_or_init(|| {
        RUNTIME_STARTED.store(true, Ordering::SeqCst);
        let mut errors = Vec::new();
        // Gói đã cài (GPU trước). Chỉ nạp được một ONNX Runtime mỗi tiến trình: gói GPU lỗi thì
        // không thử tiếp được bản khác trong cùng tiến trình nếu đã nạp thư viện chính.
        for pack in packs() {
            if !pack_ready(pack) || (pack.ep == Ep::Cuda && !has_nvidia_driver()) {
                continue;
            }
            let Ok(dir) = pack_dir(pack) else { continue };
            match preload(&dir, pack.preload) {
                Ok(libs) => match init_at(&dir.join(pack.entry), pack.ep, libs) {
                    Ok(rt) => return Ok(rt),
                    Err(e) => errors.push(e),
                },
                Err(e) => errors.push(format!("{}: {e}", pack.title)),
            }
        }
        for p in system_candidates() {
            if p.components().count() > 1 && !p.exists() {
                continue;
            }
            match init_at(&p, Ep::Cpu, Vec::new()) {
                Ok(rt) => return Ok(rt),
                Err(e) => errors.push(e),
            }
        }
        Err(format!("chưa có thư viện chạy mô hình (ONNX Runtime): tải gói trong Cài đặt AI. ({})", errors.join("; ")))
    })
    .as_ref()
    .map_err(|e| EngineError::Invalid(e.clone()))
}

fn ort_err(e: impl std::fmt::Display) -> EngineError {
    EngineError::Invalid(format!("ONNX Runtime: {e}"))
}

/// Thiết bị thực sự chạy mô hình (sau khi tạo phiên đầu tiên).
static DEVICE: Mutex<Option<String>> = Mutex::new(None);

fn builder(rt: &Runtime) -> Result<ort::session::builder::SessionBuilder> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    ort::session::Session::builder(&rt.env)
        .map_err(ort_err)?
        .with_optimization_level(ort::session::builder::GraphOptimizationLevel::Level3)
        .map_err(ort_err)?
        .with_intra_threads(threads)
        .map_err(ort_err)
}

/// Phiên suy luận đang giữ: mỗi lúc chỉ một mô hình, để mô hình này không chiếm VRAM của mô hình
/// kia (card 4 GB còn phải chia với xem trước Vulkan). `cpu`: phiên đã phải lùi về CPU.
struct Loaded {
    id: &'static str,
    cpu: bool,
    sess: Arc<Mutex<ort::session::Session>>,
}
static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);

/// Phiên cho `spec`; `force_cpu` bỏ qua GPU (sau khi GPU thiếu bộ nhớ).
fn session(spec: &ModelSpec, force_cpu: bool) -> Result<Arc<Mutex<ort::session::Session>>> {
    use ort::ep;
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = loaded.as_ref() {
        if l.id == spec.id && (l.cpu || !force_cpu) {
            return Ok(Arc::clone(&l.sess));
        }
    }
    if !model_ready(spec) {
        return Err(EngineError::Invalid(format!("chưa tải mô hình \"{}\"", spec.title)));
    }
    // Thả phiên cũ trước khi tạo phiên mới: bộ nhớ GPU của nó được trả lại ngay.
    *loaded = None;
    let rt = runtime()?;
    let path = models_dir()?.join(spec.files[0].name);
    let gpu: Option<(ep::ExecutionProviderDispatch, &str)> = match rt.ep {
        _ if force_cpu => None,
        Ep::Cuda => Some((
            ep::CUDA::default()
                .with_conv_algorithm_search(ep::cuda::ConvAlgorithmSearch::Heuristic)
                .with_tf32(true)
                // Xin đúng lượng cần thay vì gấp đôi vùng nhớ mỗi lần thiếu.
                .with_arena_extend_strategy(ep::ArenaExtendStrategy::SameAsRequested)
                .build()
                .error_on_failure(),
            "GPU NVIDIA (CUDA)",
        )),
        Ep::DirectMl => Some((ep::DirectML::default().build().error_on_failure(), "GPU (DirectML)")),
        Ep::CoreMl => Some((ep::CoreML::default().build().error_on_failure(), "CoreML")),
        Ep::Cpu => None,
    };
    let mut s = None;
    if let Some((dispatch, label)) = gpu {
        match builder(rt)?.with_execution_providers([dispatch]).map_err(ort_err).and_then(|b| {
            let mut b = b;
            b.commit_from_file(&path).map_err(ort_err)
        }) {
            Ok(sess) => {
                *DEVICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(label.into());
                s = Some(sess);
            }
            Err(e) => log::warn!("không dùng được {label}, chạy CPU: {e}"),
        }
    }
    let (s, cpu) = match s {
        Some(s) => (s, false),
        None => {
            // oneDNN nếu bản ONNX Runtime có (bản hệ thống Linux), không thì CPU mặc định.
            let mut b = builder(rt)?.with_execution_providers([ep::OneDNN::default().build()]).map_err(ort_err)?;
            let sess = b.commit_from_file(&path).map_err(ort_err)?;
            let label = if force_cpu { "CPU (GPU thiếu bộ nhớ)" } else { "CPU" };
            *DEVICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(label.into());
            (sess, true)
        }
    };
    let s = Arc::new(Mutex::new(s));
    let id: &'static str = MODELS.iter().find(|m| m.id == spec.id).map(|m| m.id).unwrap_or("?");
    *loaded = Some(Loaded { id, cpu, sess: Arc::clone(&s) });
    Ok(s)
}

/// Đầu mỗi việc lớn: bỏ phiên đã lùi về CPU lần trước để thử lại GPU (bộ nhớ có thể đã rảnh).
fn retry_gpu() {
    let mut l = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if l.as_ref().is_some_and(|l| l.cpu) {
        *l = None;
    }
}

/// Lỗi do GPU hết bộ nhớ (CUDA/DirectML/CoreML báo khác nhau).
fn is_oom(e: &EngineError) -> bool {
    let m = e.to_string().to_lowercase();
    ["failed to allocate memory", "out of memory", "cudaerrormemoryallocation", "e_outofmemory", "insufficient memory"]
        .iter()
        .any(|k| m.contains(k))
}

/// Chạy mô hình một đầu vào NCHW, trả về (kích thước, dữ liệu) của đầu ra thứ nhất.
///
/// GPU hết bộ nhớ: thả phiên (trả VRAM) rồi thử lại một lần. Vẫn thiếu thì lùi về CPU nếu
/// `cpu_fallback`, không thì trả lỗi để người gọi thử đầu vào nhỏ hơn (xem `is_oom`).
fn run(spec: &ModelSpec, shape: [usize; 4], data: Vec<f32>, cpu_fallback: bool) -> Result<(Vec<i64>, Vec<f32>)> {
    let once = |force_cpu: bool, data: Vec<f32>| -> Result<(Vec<i64>, Vec<f32>)> {
        let s = session(spec, force_cpu)?;
        let mut s = s.lock().unwrap_or_else(|e| e.into_inner());
        let name = s.inputs().first().map(|i| i.name().to_string()).ok_or_else(|| ort_err("mô hình không có đầu vào"))?;
        let t = ort::value::Tensor::from_array((shape, data)).map_err(ort_err)?;
        let out = s.run(ort::inputs![name => t]).map_err(ort_err)?;
        let (sh, v) = out[0].try_extract_tensor::<f32>().map_err(ort_err)?;
        Ok((sh.iter().copied().collect(), v.to_vec()))
    };
    match once(false, data.clone()) {
        Err(e) if is_oom(&e) => {
            log::warn!("GPU thiếu bộ nhớ khi chạy \"{}\" ({}×{}), thử lại", spec.title, shape[3], shape[2]);
            *LOADED.lock().unwrap_or_else(|e| e.into_inner()) = None;
            match once(false, data.clone()) {
                Err(e) if is_oom(&e) && cpu_fallback => {
                    log::warn!("GPU vẫn thiếu bộ nhớ, chạy \"{}\" trên CPU", spec.title);
                    *LOADED.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    once(true, data)
                }
                r => r,
            }
        }
        r => r,
    }
}

// ------------------------------------------------------------------ chủ thể

/// Kích thước đầu vào của IS-Net.
const SUBJECT_EDGE: usize = 1024;

/// Bộ nhớ đệm mặt nạ chủ thể theo ảnh (đường dẫn + thời điểm sửa + kích thước): xuất hàng loạt
/// và mở lại ảnh không phải chạy lại mô hình.
fn subject_cache() -> &'static Mutex<Vec<(String, Arc<MaskRaster>)>> {
    static C: OnceLock<Mutex<Vec<(String, Arc<MaskRaster>)>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

pub fn subject_key(path: &Path, full_w: u32, full_h: u32) -> String {
    let raw = crate::vcopy::raw_file(path);
    let mtime = std::fs::metadata(&raw)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{}|{mtime}|{full_w}x{full_h}", raw.to_string_lossy())
}

/// Mặt nạ chủ thể đã tính cho ảnh này (nếu có trong bộ nhớ đệm).
pub fn cached_subject(key: &str) -> Option<Arc<MaskRaster>> {
    subject_cache().lock().ok()?.iter().find(|(k, _)| k == key).map(|(_, r)| Arc::clone(r))
}

/// Nhận diện chủ thể trên ảnh xem trước (toạ độ nguồn), ra raster mặt nạ cho ảnh gốc W×H.
pub fn subject_mask(key: &str, preview: &LinearImage, full_w: u32, full_h: u32) -> Result<Arc<MaskRaster>> {
    if let Some(r) = cached_subject(key) {
        return Ok(r);
    }
    let t0 = std::time::Instant::now();
    let srgb = rawka_sys::rec2020_to_srgb8(&preview.data)?;
    let rgb = image::RgbImage::from_raw(preview.width, preview.height, srgb)
        .ok_or_else(|| EngineError::Invalid("ảnh xem trước lỗi".into()))?;
    let e = SUBJECT_EDGE as u32;
    let small = image::imageops::resize(&rgb, e, e, image::imageops::FilterType::Triangle);
    // Chuẩn hoá như rembg: chia cho giá trị lớn nhất, trừ trung bình ImageNet, độ lệch 1.
    let mx = small.as_raw().iter().copied().max().unwrap_or(255).max(1) as f32;
    let mean = [0.485f32, 0.456, 0.406];
    let n = SUBJECT_EDGE * SUBJECT_EDGE;
    let mut input = vec![0f32; 3 * n];
    for (i, p) in small.pixels().enumerate() {
        for c in 0..3 {
            input[c * n + i] = p.0[c] as f32 / mx - mean[c];
        }
    }
    let (shape, out) = run(&SUBJECT, [1, 3, SUBJECT_EDGE, SUBJECT_EDGE], input, true)?;
    let (oh, ow) = (shape[shape.len() - 2] as usize, shape[shape.len() - 1] as usize);
    let pred = &out[..ow * oh];
    let (lo, hi) = pred.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
    let k = 1.0 / (hi - lo).max(1e-6);
    let (rw, rh) = masks::raster_dims(full_w, full_h);
    let mut r = MaskRaster::new(rw, rh);
    r.data.par_chunks_mut(rw as usize).enumerate().for_each(|(j, row)| {
        let y = ((j as f32 + 0.5) / rh as f32 * oh as f32 - 0.5).clamp(0.0, (oh - 1) as f32);
        let (y0, fy) = (y.floor() as usize, y.fract());
        let y1 = (y0 + 1).min(oh - 1);
        for (i, v) in row.iter_mut().enumerate() {
            let x = ((i as f32 + 0.5) / rw as f32 * ow as f32 - 0.5).clamp(0.0, (ow - 1) as f32);
            let (x0, fx) = (x.floor() as usize, x.fract());
            let x1 = (x0 + 1).min(ow - 1);
            let a = pred[y0 * ow + x0] + (pred[y0 * ow + x1] - pred[y0 * ow + x0]) * fx;
            let b = pred[y1 * ow + x0] + (pred[y1 * ow + x1] - pred[y1 * ow + x0]) * fx;
            *v = ((a + (b - a) * fy - lo) * k).clamp(0.0, 1.0);
        }
    });
    log::info!("chủ thể: {} ms", t0.elapsed().as_millis());
    let r = Arc::new(r);
    if let Ok(mut c) = subject_cache().lock() {
        c.retain(|(k, _)| k != key);
        c.push((key.to_string(), Arc::clone(&r)));
        if c.len() > 8 {
            c.remove(0);
        }
    }
    Ok(r)
}

// ------------------------------------------------------------------ khử nhiễu

#[inline]
fn oetf(v: f32) -> f32 {
    if v <= 0.003_130_8 { 12.92 * v.max(0.0) } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

#[inline]
fn eotf(v: f32) -> f32 {
    if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// Cạnh ô xử lý (thử lần lượt khi GPU thiếu bộ nhớ) và lề chồng. SCUNet cần cạnh là bội của 64
/// (3 lần giảm mẫu × cửa sổ 8). Ô 512 cần khoảng 2,5 GB VRAM; ô 256 chậm hơn ~35% (lề chồng
/// chiếm nhiều hơn) nhưng vẫn nhanh hơn CPU cả chục lần.
const TILES: [usize; 3] = [512, 384, 256];
const MARGIN: usize = 32;

/// Khử nhiễu ảnh Rec.2020 tuyến tính tại chỗ. `strength` 0..1 (trộn với ảnh gốc).
///
/// Mô hình học trên ảnh 8-bit mã hoá gamma sRGB trong [0, 1]: ảnh được chia cho mức sáng gần
/// lớn nhất, mã hoá gamma (giữ gam màu Rec.2020: mô hình không phụ thuộc nhiều vào hệ màu),
/// chạy theo ô có lề chồng, rồi giải mã ngược. Điểm vượt mức trắng giữ nguyên.
pub fn denoise_image(img: &mut LinearImage, strength: f32, prog: &Progress, from: f32, to: f32) -> Result<()> {
    retry_gpu();
    let (w, h) = (img.width as usize, img.height as usize);
    let mut mx: Vec<f32> = img.data.par_chunks(3 * 5).map(|p| p[0].max(p[1]).max(p[2])).collect();
    let k = (mx.len() as f64 * 0.9995) as usize;
    let white = if mx.is_empty() {
        1.0
    } else {
        let i = k.min(mx.len() - 1);
        mx.select_nth_unstable_by(i, f32::total_cmp).1.max(1e-4)
    };
    drop(mx);
    let inv = 1.0 / white;
    let enc: Vec<f32> = img.data.par_iter().map(|v| oetf((v * inv).min(1.0))).collect();
    let mut out = enc.clone();
    let mut tiles = TILES.iter().copied().peekable();
    loop {
        let tile = tiles.next().unwrap_or(TILES[0]);
        // Ô nhỏ nhất vẫn thiếu bộ nhớ: lùi về CPU, với ô lớn nhất (CPU không thiếu bộ nhớ).
        let last = tiles.peek().is_none();
        match denoise_tiles(&enc, &mut out, w, h, tile, false, prog, from, to) {
            Err(e) if is_oom(&e) && !last => {
                log::warn!("khử nhiễu: GPU thiếu bộ nhớ với ô {tile}, thử ô nhỏ hơn");
                *LOADED.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            Err(e) if is_oom(&e) => {
                log::warn!("khử nhiễu: GPU thiếu bộ nhớ cả với ô {tile}, chạy CPU");
                *LOADED.lock().unwrap_or_else(|e| e.into_inner()) = None;
                denoise_tiles(&enc, &mut out, w, h, TILES[0], true, prog, from, to)?;
                break;
            }
            r => {
                r?;
                break;
            }
        }
    }
    prog_step(prog, 1, 1, from, to)?;
    img.data.par_chunks_mut(3).zip(enc.par_chunks(3)).zip(out.par_chunks(3)).for_each(|((p, e), d)| {
        // Gần mức trắng: giảm dần tác dụng, điểm cháy giữ nguyên.
        let m = p[0].max(p[1]).max(p[2]) * inv;
        let s = strength * (1.0 - masks::smoothstep(0.92, 1.0, m));
        if s <= 0.0 {
            return;
        }
        for c in 0..3 {
            let v = e[c] + s * (d[c].clamp(0.0, 1.0) - e[c]);
            p[c] = eotf(v) * white;
        }
    });
    Ok(())
}

/// Chạy mô hình theo ô cạnh `tile` (lề chồng `MARGIN`) trên ảnh đã mã hoá `enc`, ghi vào `out`.
/// `cpu_fallback`: xem `run`.
#[allow(clippy::too_many_arguments)]
fn denoise_tiles(
    enc: &[f32],
    out: &mut [f32],
    w: usize,
    h: usize,
    tile: usize,
    cpu_fallback: bool,
    prog: &Progress,
    from: f32,
    to: f32,
) -> Result<()> {
    let core = tile - 2 * MARGIN;
    let (nx, ny) = (w.div_ceil(core), h.div_ceil(core));
    let total = nx * ny;
    for ty in 0..ny {
        for tx in 0..nx {
            let done = ty * nx + tx;
            prog_step(prog, done, total, from, to)?;
            let (cx0, cy0) = (tx * core, ty * core);
            let (cx1, cy1) = ((cx0 + core).min(w), (cy0 + core).min(h));
            // Vùng đưa vào mô hình: lõi + lề, bội của 64, điểm ngoài ảnh lấy đối xứng.
            let (ix0, iy0) = (cx0 as isize - MARGIN as isize, cy0 as isize - MARGIN as isize);
            let iw = (cx1 - cx0 + 2 * MARGIN).next_multiple_of(64);
            let ih = (cy1 - cy0 + 2 * MARGIN).next_multiple_of(64);
            let refl = |v: isize, n: usize| -> usize {
                let n = n as isize;
                let mut v = v;
                if v < 0 {
                    v = -v;
                }
                if v >= n {
                    v = 2 * n - 2 - v;
                }
                v.clamp(0, n - 1) as usize
            };
            let plane = iw * ih;
            let mut input = vec![0f32; 3 * plane];
            for y in 0..ih {
                let sy = refl(iy0 + y as isize, h);
                for x in 0..iw {
                    let sx = refl(ix0 + x as isize, w);
                    let o = (sy * w + sx) * 3;
                    for c in 0..3 {
                        input[c * plane + y * iw + x] = enc[o + c];
                    }
                }
            }
            let (_, res) = run(&DENOISE, [1, 3, ih, iw], input, cpu_fallback)?;
            for y in cy0..cy1 {
                let ly = y - cy0 + MARGIN;
                for x in cx0..cx1 {
                    let lx = x - cx0 + MARGIN;
                    let o = (y * w + x) * 3;
                    for c in 0..3 {
                        out[o + c] = res[c * plane + ly * iw + lx];
                    }
                }
            }
        }
    }
    Ok(())
}

fn prog_step(prog: &Progress, done: usize, total: usize, from: f32, to: f32) -> Result<()> {
    if prog.cancel.load(Ordering::SeqCst) {
        return Err(EngineError::Invalid("đã huỷ".into()));
    }
    (prog.report)("Khử nhiễu AI", from + (to - from) * done as f32 / total.max(1) as f32);
    Ok(())
}

/// Khử nhiễu một file RAW, ghi DNG mới cạnh ảnh gốc (`<tên>-Denoise.dng`) mang theo chỉnh
/// sửa của ảnh gốc (bỏ giảm nhiễu thường, đã làm rồi). `strength` 0..100.
pub fn denoise_to_dng(path: &Path, strength: f32, prog: &Progress) -> Result<MergeResult> {
    let t0 = std::time::Instant::now();
    if !model_ready(&DENOISE) {
        return Err(EngineError::Invalid(format!("chưa tải mô hình \"{}\"", DENOISE.title)));
    }
    runtime()?;
    (prog.report)("Giải mã", 0.02);
    let params = crate::params::load_sidecar_full(path).map(|s| s.params).unwrap_or_default();
    let (mut img, meta) = crate::decode_linear(path, &params.sanitized())?;
    denoise_image(&mut img, (strength / 100.0).clamp(0.0, 1.0), prog, 0.05, 0.93)?;
    let out = merge::output_path(path, "Denoise");
    let start = crate::params::EditParams { nr_luma: 0.0, nr_chroma: 0.0, ..params };
    let (w, h) = (img.width, img.height);
    let exposure = merge::finish(img.data, w, h, &meta, &[path], &out, start, prog)?;
    Ok(MergeResult { path: out.to_string_lossy().into_owned(), width: w, height: h, exposure, ms: t0.elapsed().as_millis() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCUNET_REV: &str = "6d11417ee2fbcc73783c502a238ac115097754fe";

    #[test]
    fn transfer_round_trip() {
        for v in [0.0f32, 0.001, 0.01, 0.18, 0.5, 1.0] {
            assert!((eotf(oetf(v)) - v).abs() < 1e-5);
        }
    }

    #[test]
    fn models_known() {
        assert!(model_by_id("subject").is_some() && model_by_id("denoise").is_some());
        assert!(DENOISE.files[0].url.contains(SCUNET_REV));
        for m in MODELS {
            for f in m.files {
                assert_eq!(f.sha256.len(), 64);
            }
        }
    }

    /// Chạy thật khi có mô hình và ONNX Runtime (đặt RAWKA_MODELS_DIR).
    #[test]
    fn denoise_runs_when_available() {
        if !model_ready(&DENOISE) || runtime().is_err() {
            eprintln!("bỏ qua: chưa có mô hình/ONNX Runtime");
            return;
        }
        let (w, h) = (300u32, 200u32);
        let mut seed = 7u32;
        // Có một mảng trắng: mức trắng của ảnh thật cao hơn hẳn vùng có nhiễu.
        let clean = |x: u32, y: u32| if x < 12 && y < 12 { 1.0 } else { 0.05 + 0.3 * (((x / 40 + y / 40) % 2) as f32) };
        let mut img = LinearImage {
            width: w,
            height: h,
            data: (0..w * h)
                .flat_map(|i| {
                    let v = clean(i % w, i / w);
                    [0, 1, 2].map(|_| {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        (v + ((seed & 0xffff) as f32 / 65535.0 - 0.5) * 0.06).max(0.0)
                    })
                })
                .collect(),
        };
        let err = |img: &LinearImage| -> f32 {
            img.data.chunks(3).enumerate().map(|(i, p)| (p[1] - clean(i as u32 % w, i as u32 / w)).abs()).sum::<f32>()
                / (w * h) as f32
        };
        let before = err(&img);
        let cancel = AtomicBool::new(false);
        let report = |_: &str, _: f32| {};
        denoise_image(&mut img, 1.0, &Progress { cancel: &cancel, report: &report }, 0.0, 1.0).unwrap();
        let after = err(&img);
        assert!(after < before * 0.5, "trước {before}, sau {after}");
    }
}
