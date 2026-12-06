// Ẩn cửa sổ console trên Windows ở bản release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Ứng dụng desktop Rawka: lớp Tauri mỏng nối giao diện web (ui/) với rawka-engine.
//!
//! Lệnh nặng (giải mã, xuất file) chạy trên luồng riêng (spawn_blocking) để
//! không chặn giao diện.

use rawka_engine::{
    export::ExportOptions,
    history::PackedHistory,
    library::{self, FolderListing, ThumbCache},
    params::{ColorLabel, EditParams},
    presets::{self, Preset},
    Engine, LensStatus, OpenInfo, PreviewFrame,
};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::ipc::Response;
use tauri::{Emitter, Manager, State};

type SharedEngine = Arc<Mutex<Engine>>;

#[derive(Serialize)]
struct AppInfo {
    version: &'static str,
    core: String,
    backend: String,
    has_lensfun: bool,
}

fn lock(engine: &SharedEngine) -> Result<std::sync::MutexGuard<'_, Engine>, String> {
    engine.lock().map_err(|_| "engine bị khoá do lỗi trước đó".to_string())
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn app_info(engine: State<'_, SharedEngine>) -> Result<AppInfo, String> {
    let backend = lock(&engine)?.backend_name();
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        core: rawka_engine::core_version(),
        backend,
        has_lensfun: rawka_engine::has_lensfun(),
    })
}

/// Thư mục hồ sơ DCP mặc định: thư mục của ứng dụng, chỗ Adobe Camera Raw / DNG Converter cài
/// hồ sơ, và hồ sơ đi kèm RawTherapee (Linux). Chỉ giữ thư mục có thật.
fn default_profile_dirs(app: &tauri::AppHandle) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(d) = app.path().app_config_dir() {
        v.push(d.join("profiles"));
    }
    if cfg!(windows) {
        v.push(PathBuf::from(r"C:\ProgramData\Adobe\CameraRaw\CameraProfiles"));
    }
    if cfg!(target_os = "macos") {
        v.push(PathBuf::from("/Library/Application Support/Adobe/CameraRaw/CameraProfiles"));
        if let Ok(h) = app.path().home_dir() {
            v.push(h.join("Library/Application Support/Adobe/CameraRaw/CameraProfiles"));
        }
    }
    if cfg!(target_os = "linux") {
        v.push(PathBuf::from("/usr/share/rawtherapee/dcpprofiles"));
    }
    v.retain(|d| d.is_dir());
    v
}

/// Đặt thư mục tìm hồ sơ DCP = mặc định + `extra` (người dùng thêm). Trả về danh sách đang dùng.
#[tauri::command]
fn set_profile_dirs(extra: Vec<String>, app: tauri::AppHandle) -> Vec<String> {
    let mut dirs = default_profile_dirs(&app);
    for e in extra {
        let p = PathBuf::from(e);
        if p.is_dir() && !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    let names = dirs.iter().map(|d| d.to_string_lossy().into_owned()).collect();
    rawka_engine::dcp::set_search_dirs(dirs);
    names
}

/// Hồ sơ DCP cho máy của ảnh đang mở.
#[tauri::command]
async fn list_profiles(engine: State<'_, SharedEngine>) -> Result<Vec<rawka_engine::dcp::ProfileInfo>, String> {
    let engine = Arc::clone(&engine);
    blocking(move || Ok(lock(&engine)?.profiles())).await
}

#[tauri::command]
async fn open_raw(path: String, engine: State<'_, SharedEngine>) -> Result<OpenInfo, String> {
    let engine = Arc::clone(&engine);
    blocking(move || lock(&engine)?.open(&PathBuf::from(path)).map_err(|e| e.to_string())).await
}

fn frame_response(frame: PreviewFrame) -> Response {
    Response::new(frame.into_ipc_bytes())
}

/// Trả về ảnh xem trước dạng nhị phân: [rộng u32 LE][cao u32 LE][RGBA8...].
/// `overlay`: chỉ số mặt nạ cần tô lớp phủ đỏ (xem vùng chọn).
#[tauri::command]
async fn render_preview(
    params: EditParams,
    overlay: Option<usize>,
    engine: State<'_, SharedEngine>,
) -> Result<Response, String> {
    let engine = Arc::clone(&engine);
    blocking(move || {
        let frame = lock(&engine)?.render_preview_with(&params, overlay).map_err(|e| e.to_string())?;
        Ok(frame_response(frame))
    })
    .await
}

/// Một vùng của ảnh đầu ra lấy từ ảnh gốc (xem 100%), cùng định dạng với render_preview.
/// (x, y) theo điểm ảnh gốc của ảnh đầu ra; w, h là kích thước kết quả; scale = điểm kết quả / điểm gốc.
#[tauri::command]
async fn render_region(
    params: EditParams,
    x: f64,
    y: f64,
    w: u32,
    h: u32,
    scale: f64,
    overlay: Option<usize>,
    engine: State<'_, SharedEngine>,
) -> Result<Response, String> {
    let engine = Arc::clone(&engine);
    blocking(move || {
        let frame =
            lock(&engine)?.render_region_with(&params, x, y, w, h, scale, overlay).map_err(|e| e.to_string())?;
        Ok(frame_response(frame))
    })
    .await
}

/// File RAW truyền qua dòng lệnh (`rawka ANH.NEF`, hoặc liên kết loại file của hệ điều hành).
#[tauri::command]
fn startup_file() -> Option<String> {
    std::env::args().skip(1).find(|a| !a.starts_with('-'))
}

#[tauri::command]
async fn lens_status(engine: State<'_, SharedEngine>) -> Result<LensStatus, String> {
    Ok(lock(&engine)?.lens_status())
}

/// `history`: lịch sử dạng nén (xem rawka_engine::history), giao diện gửi sau mỗi bước chỉnh.
#[tauri::command]
async fn save_params(
    params: EditParams,
    history: Option<PackedHistory>,
    history_index: Option<usize>,
    engine: State<'_, SharedEngine>,
) -> Result<(), String> {
    let engine = Arc::clone(&engine);
    blocking(move || {
        let e = lock(&engine)?;
        match history {
            Some(h) => {
                let idx = history_index.unwrap_or(h.len().saturating_sub(1));
                e.save_params_with_history(&params, h, idx)
            }
            None => e.save_params(&params),
        }
        .map_err(|e| e.to_string())
    })
    .await
}

fn presets_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_config_dir().map_err(|e| e.to_string())?.join("presets"))
}

#[tauri::command]
fn list_presets(app: tauri::AppHandle) -> Result<Vec<Preset>, String> {
    Ok(presets::list(&presets_dir(&app)?))
}

#[tauri::command]
fn save_preset(
    name: String,
    params: serde_json::Map<String, serde_json::Value>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    presets::save(&presets_dir(&app)?, &Preset { name, params }).map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_preset(name: String, app: tauri::AppHandle) -> Result<(), String> {
    presets::delete(&presets_dir(&app)?, &name).map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct ApplyResult {
    applied: usize,
    /// (đường dẫn, lỗi)
    failed: Vec<(String, String)>,
}

/// Áp preset cho nhiều file RAW: chỉ ghi sidecar, không cần giải mã ảnh.
#[tauri::command]
async fn apply_preset_to_files(name: String, paths: Vec<String>, app: tauri::AppHandle) -> Result<ApplyResult, String> {
    let dir = presets_dir(&app)?;
    blocking(move || {
        let preset = presets::find(&dir, &name).ok_or_else(|| format!("không có preset \"{name}\""))?;
        let mut res = ApplyResult { applied: 0, failed: Vec::new() };
        for p in paths {
            match presets::apply_to_file(&PathBuf::from(&p), &preset) {
                Ok(()) => res.applied += 1,
                Err(e) => res.failed.push((p, e.to_string())),
            }
        }
        Ok(res)
    })
    .await
}

#[tauri::command]
async fn export_image(
    params: EditParams,
    out_path: String,
    options: ExportOptions,
    engine: State<'_, SharedEngine>,
) -> Result<u128, String> {
    // Lấy ảnh gốc rồi nhả khoá ngay: xem trước vẫn chạy trong lúc xuất.
    let engine = Arc::clone(&engine);
    let src = {
        let params = params.clone();
        blocking(move || lock(&engine)?.export_source(&params).map_err(|e| e.to_string())).await?
    };
    blocking(move || {
        let t = std::time::Instant::now();
        rawka_engine::export::export(&src, &params, &PathBuf::from(out_path), &options).map_err(|e| e.to_string())?;
        Ok(t.elapsed().as_millis())
    })
    .await
}

/// Cờ huỷ xuất hàng loạt (kiểm tra giữa hai ảnh).
static EXPORT_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Serialize)]
struct ExportProgress {
    done: usize,
    total: usize,
    /// File RAW vừa xử lý xong (thành công hay lỗi).
    path: String,
}

#[derive(Serialize)]
struct BatchResult {
    exported: Vec<String>,
    /// (đường dẫn, lỗi)
    failed: Vec<(String, String)>,
    cancelled: bool,
    ms: u128,
}

/// Xuất nhiều file RAW theo sidecar của từng file vào `out_dir`, lần lượt từng ảnh (mỗi ảnh đã
/// chạy đa luồng). Phát sự kiện "export-progress" sau mỗi ảnh.
#[tauri::command]
async fn export_batch(
    paths: Vec<String>,
    out_dir: String,
    options: ExportOptions,
    app: tauri::AppHandle,
) -> Result<BatchResult, String> {
    use std::sync::atomic::Ordering;
    EXPORT_CANCEL.store(false, Ordering::SeqCst);
    blocking(move || {
        let t = std::time::Instant::now();
        let dir = PathBuf::from(&out_dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut res = BatchResult { exported: Vec::new(), failed: Vec::new(), cancelled: false, ms: 0 };
        let total = paths.len();
        for (k, p) in paths.into_iter().enumerate() {
            if EXPORT_CANCEL.load(Ordering::SeqCst) {
                res.cancelled = true;
                break;
            }
            match rawka_engine::export::export_file(&PathBuf::from(&p), &dir, &options) {
                Ok(out) => res.exported.push(out.to_string_lossy().into_owned()),
                Err(e) => res.failed.push((p.clone(), e.to_string())),
            }
            let _ = app.emit("export-progress", ExportProgress { done: k + 1, total, path: p });
        }
        res.ms = t.elapsed().as_millis();
        Ok(res)
    })
    .await
}

#[tauri::command]
fn cancel_export() {
    EXPORT_CANCEL.store(true, std::sync::atomic::Ordering::SeqCst);
}

// ---------- Thư viện ảnh ----------

/// Thư mục mở mặc định của thư viện: thư mục Ảnh của người dùng, không có thì thư mục nhà.
#[tauri::command]
fn library_home(app: tauri::AppHandle) -> Option<String> {
    let p = app.path();
    p.picture_dir().ok().filter(|d| d.is_dir()).or_else(|| p.home_dir().ok()).map(|d| d.to_string_lossy().into_owned())
}

#[tauri::command]
async fn library_scan(path: String) -> Result<FolderListing, String> {
    blocking(move || library::scan_folder(&PathBuf::from(path)).map_err(|e| e.to_string())).await
}

/// Thumbnail dạng nhị phân: [độ dài JSON u32 LE][JSON thông tin chụp][JPEG].
#[tauri::command]
async fn library_thumb(path: String, edge: Option<u32>, cache: State<'_, Arc<ThumbCache>>) -> Result<Response, String> {
    let cache = Arc::clone(&cache);
    let edge = edge.unwrap_or(library::THUMB_EDGE).clamp(64, 1024);
    blocking(move || {
        let t = cache.get(&PathBuf::from(path), edge).map_err(|e| e.to_string())?;
        let json = serde_json::to_vec(&t.info).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(4 + json.len() + t.jpeg.len());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&json);
        out.extend_from_slice(&t.jpeg);
        Ok(Response::new(out))
    })
    .await
}

/// Đặt sao (0..5) và/hoặc nhãn màu cho nhiều ảnh (ghi vào sidecar).
/// `label`: bỏ trống = giữ nguyên, "" = bỏ nhãn, "red" | "yellow" | "green" | "blue" | "purple".
#[tauri::command]
async fn library_set_meta(
    paths: Vec<String>,
    rating: Option<u8>,
    label: Option<String>,
) -> Result<Vec<(String, String)>, String> {
    let label = match label.as_deref() {
        None => None,
        Some("") => Some(None),
        Some(l) => Some(Some(
            serde_json::from_value::<ColorLabel>(serde_json::Value::String(l.to_string()))
                .map_err(|_| format!("nhãn màu không hợp lệ: {l}"))?,
        )),
    };
    blocking(move || {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        Ok(library::set_library_meta(&paths, rating, label))
    })
    .await
}

/// Mặc định: log của Rawka ở mức info; log nội bộ của wgpu chỉ từ warn trở lên,
/// riêng backend GLES/EGL tắt hẳn (driver Mesa báo lỗi vô hại như `eglSwapInterval`).
/// Ghi đè bằng `RUST_LOG`, ví dụ `RUST_LOG=debug`.
const DEFAULT_LOG_FILTER: &str = "info,wgpu_core=warn,wgpu_hal=warn,wgpu_hal::gles=off,naga=warn";

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(DEFAULT_LOG_FILTER)).init();
    // RAWKA_CPU=1 buộc dùng CPU cho xem trước (khi driver GPU có vấn đề).
    let use_gpu = std::env::var("RAWKA_CPU").map(|v| v != "1").unwrap_or(true);
    let engine: SharedEngine = Arc::new(Mutex::new(Engine::new(use_gpu)));
    log::info!("Rawka {} — {}", env!("CARGO_PKG_VERSION"), rawka_engine::core_version());

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(engine)
        .setup(|app| {
            // Bộ đệm thumbnail trong thư mục cache của hệ điều hành (~/.cache/<id>/thumbs trên Linux).
            let dir = app
                .path()
                .app_cache_dir()
                .map(|d| d.join("thumbs"))
                .unwrap_or_else(|_| std::env::temp_dir().join("rawka-thumbs"));
            app.manage(Arc::new(ThumbCache::new(dir)));
            // Giao diện gọi set_profile_dirs lúc khởi động (kèm thư mục người dùng thêm); đặt
            // trước phần mặc định phòng khi ảnh được mở trước đó.
            rawka_engine::dcp::set_search_dirs(default_profile_dirs(app.handle()));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            startup_file,
            open_raw,
            render_preview,
            render_region,
            lens_status,
            save_params,
            list_presets,
            save_preset,
            delete_preset,
            apply_preset_to_files,
            export_image,
            set_profile_dirs,
            list_profiles,
            export_batch,
            cancel_export,
            library_home,
            library_scan,
            library_thumb,
            library_set_meta
        ])
        .run(tauri::generate_context!())
        .expect("không khởi động được Rawka");
}
