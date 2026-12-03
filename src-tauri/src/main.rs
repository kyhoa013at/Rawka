// Ẩn cửa sổ console trên Windows ở bản release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Ứng dụng desktop Rawka: lớp Tauri mỏng nối giao diện web (ui/) với rawka-engine.
//!
//! Lệnh nặng (giải mã, xuất file) chạy trên luồng riêng (spawn_blocking) để
//! không chặn giao diện.

use rawka_engine::{params::EditParams, Engine, LensStatus, OpenInfo, PreviewFrame};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::ipc::Response;
use tauri::State;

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

#[tauri::command]
async fn open_raw(path: String, engine: State<'_, SharedEngine>) -> Result<OpenInfo, String> {
    let engine = Arc::clone(&engine);
    blocking(move || lock(&engine)?.open(&PathBuf::from(path)).map_err(|e| e.to_string())).await
}

fn frame_response(frame: PreviewFrame) -> Response {
    let mut out = Vec::with_capacity(8 + frame.rgba.len());
    out.extend_from_slice(&frame.width.to_le_bytes());
    out.extend_from_slice(&frame.height.to_le_bytes());
    out.extend_from_slice(&frame.rgba);
    Response::new(out)
}

/// Trả về ảnh xem trước dạng nhị phân: [rộng u32 LE][cao u32 LE][RGBA8...].
#[tauri::command]
async fn render_preview(params: EditParams, engine: State<'_, SharedEngine>) -> Result<Response, String> {
    let engine = Arc::clone(&engine);
    blocking(move || {
        let frame = lock(&engine)?.render_preview(&params).map_err(|e| e.to_string())?;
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
    engine: State<'_, SharedEngine>,
) -> Result<Response, String> {
    let engine = Arc::clone(&engine);
    blocking(move || {
        let frame = lock(&engine)?.render_region(&params, x, y, w, h, scale).map_err(|e| e.to_string())?;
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

#[tauri::command]
async fn save_params(params: EditParams, engine: State<'_, SharedEngine>) -> Result<(), String> {
    lock(&engine)?.save_params(&params).map_err(|e| e.to_string())
}

#[tauri::command]
async fn export_jpeg(
    params: EditParams,
    out_path: String,
    quality: Option<u8>,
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
        rawka_engine::export_jpeg(&src, &params, &PathBuf::from(out_path), quality.unwrap_or(92))
            .map_err(|e| e.to_string())?;
        Ok(t.elapsed().as_millis())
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
        .invoke_handler(tauri::generate_handler![
            app_info,
            startup_file,
            open_raw,
            render_preview,
            render_region,
            lens_status,
            save_params,
            export_jpeg
        ])
        .run(tauri::generate_context!())
        .expect("không khởi động được Rawka");
}
