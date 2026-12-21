// Ẩn cửa sổ console trên Windows ở bản release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Ứng dụng desktop Rawka: lớp Tauri mỏng nối giao diện web (ui/) với rawka-engine.
//!
//! Lệnh nặng (giải mã, xuất file) chạy trên luồng riêng (spawn_blocking) để
//! không chặn giao diện.

use rawka_engine::{
    catalog::{self, Catalog, CatalogPhoto, CollectionInfo, RootInfo, SyncStats},
    export::ExportOptions,
    history::PackedHistory,
    library::{self, FolderListing, ThumbCache},
    params::{self, ColorLabel, EditParams, Flag},
    presets::{self, Preset},
    vcopy, Engine, LensStatus, OpenInfo, PreviewFrame,
};
use serde::Serialize;
use std::path::{Path, PathBuf};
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

/// Học màu cho ảnh đang mở. `reference`: file ảnh mẫu (JPEG/PNG, hoặc RAW: đã chỉnh thì theo
/// sidecar, chưa chỉnh thì JPEG nhúng); không có = JPEG nhúng của chính ảnh ("Màu như máy ảnh").
#[tauri::command]
async fn learn_color(
    params: EditParams,
    reference: Option<String>,
    engine: State<'_, SharedEngine>,
) -> Result<EditParams, String> {
    let engine = Arc::clone(&engine);
    blocking(move || {
        let reference = reference.map(PathBuf::from);
        lock(&engine)?.learn_color(&params, reference.as_deref()).map_err(|e| e.to_string())
    })
    .await
}

/// Tự động cân trắng (`wb`) và/hoặc các thanh tông (`tone`) cho ảnh đang mở.
#[tauri::command]
async fn auto_adjust(
    params: EditParams,
    tone: bool,
    wb: bool,
    engine: State<'_, SharedEngine>,
) -> Result<EditParams, String> {
    let engine = Arc::clone(&engine);
    blocking(move || {
        let what = rawka_engine::auto::AutoWhat { tone, white_balance: wb };
        lock(&engine)?.auto_adjust(&params, what).map_err(|e| e.to_string())
    })
    .await
}

/// Chỗ lấy mẫu tự động cho vết xoá (toạ độ chuẩn hoá).
#[tauri::command]
async fn heal_source(
    params: EditParams,
    x: f32,
    y: f32,
    radius: f32,
    engine: State<'_, SharedEngine>,
) -> Result<(f32, f32), String> {
    let engine = Arc::clone(&engine);
    blocking(move || lock(&engine)?.heal_source(&params, x, y, radius).map_err(|e| e.to_string())).await
}

/// Upright tự động (xem `rawka_engine::upright`).
#[tauri::command]
async fn auto_upright(
    params: EditParams,
    mode: rawka_engine::upright::UprightMode,
    engine: State<'_, SharedEngine>,
) -> Result<EditParams, String> {
    let engine = Arc::clone(&engine);
    blocking(move || lock(&engine)?.auto_upright(&params, mode).map_err(|e| e.to_string())).await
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

/// Dán thiết lập (một phần tham số) cho nhiều file RAW: chỉ ghi sidecar, thêm bước lịch sử `label`.
#[tauri::command]
async fn apply_params_to_files(
    label: String,
    params: serde_json::Map<String, serde_json::Value>,
    paths: Vec<String>,
) -> Result<ApplyResult, String> {
    blocking(move || {
        let mut res = ApplyResult { applied: 0, failed: Vec::new() };
        for p in paths {
            match presets::apply_partial_to_file(&PathBuf::from(&p), &label, &params) {
                Ok(()) => res.applied += 1,
                Err(e) => res.failed.push((p, e.to_string())),
            }
        }
        Ok(res)
    })
    .await
}

/// Tham số đã lưu của một file RAW (sidecar, hoặc mặc định nếu chưa chỉnh): nguồn khi sao chép/
/// đồng bộ thiết lập từ Thư viện.
#[tauri::command]
async fn read_params(path: String) -> Result<EditParams, String> {
    blocking(move || Ok(params::load_sidecar(&PathBuf::from(&path)).unwrap_or_default())).await
}

/// Tạo bản sao ảo của `path`. `params`: tham số cho bản sao (ảnh đang chỉnh: tham số hiện tại);
/// không có thì lấy từ sidecar của `path`. Trả về danh tính của bản sao (`ANH#n.EXT`).
#[tauri::command]
async fn create_virtual_copy(
    path: String,
    params: Option<EditParams>,
    catalog: State<'_, SharedCatalog>,
) -> Result<String, String> {
    let catalog = Arc::clone(&catalog);
    blocking(move || {
        let src = PathBuf::from(&path);
        let p = params.unwrap_or_else(|| params::load_sidecar(&src).unwrap_or_default());
        let id = vcopy::create(&src, &p).map_err(|e| e.to_string())?;
        refresh_catalog_folder(&catalog, &id);
        Ok(id.to_string_lossy().into_owned())
    })
    .await
}

/// Xoá bản sao ảo (chỉ sidecar của nó).
#[tauri::command]
async fn delete_virtual_copy(path: String, catalog: State<'_, SharedCatalog>) -> Result<(), String> {
    let catalog = Arc::clone(&catalog);
    blocking(move || {
        let id = PathBuf::from(&path);
        vcopy::delete(&id).map_err(|e| e.to_string())?;
        refresh_catalog_folder(&catalog, &id);
        Ok(())
    })
    .await
}

/// Catalog có chứa thư mục của `id` thì quét lại (thêm/bỏ bản sao ảo). Lỗi bỏ qua: catalog chỉ là
/// chỉ mục, lần quét sau sẽ sửa.
fn refresh_catalog_folder(catalog: &SharedCatalog, id: &std::path::Path) {
    let Some(dir) = id.parent() else { return };
    let roots = catalog.lock().ok().and_then(|c| c.roots().ok()).unwrap_or_default();
    for r in roots.iter().filter(|r| dir.starts_with(&r.path)) {
        let _ = catalog::sync(catalog, &r.path);
    }
}

/// Lưu danh sách snapshot của ảnh `path` vào sidecar.
#[tauri::command]
async fn save_snapshots(path: String, snapshots: Vec<params::Snapshot>) -> Result<(), String> {
    blocking(move || params::save_snapshots(&PathBuf::from(&path), snapshots).map_err(|e| e.to_string())).await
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

/// Ảnh watermark thu nhỏ (PNG) cho xem trước trong hộp thoại Xuất.
#[tauri::command]
async fn watermark_preview(path: String) -> Result<Response, String> {
    blocking(move || {
        rawka_engine::watermark::preview_png(std::path::Path::new(&path)).map(Response::new).map_err(|e| e.to_string())
    })
    .await
}

/// Cờ huỷ xuất hàng loạt (kiểm tra trước mỗi ảnh).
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

/// Xuất nhiều file RAW theo sidecar của từng file vào `out_dir`, vài ảnh cùng lúc (xem
/// export::batch_workers). Phát sự kiện "export-progress" sau mỗi ảnh.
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
        let total = paths.len();
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let workers = rawka_engine::export::batch_workers();
        let r = rawka_engine::export::export_batch(&paths, &dir, &options, workers, &EXPORT_CANCEL, |done, p| {
            let path = p.to_string_lossy().into_owned();
            let _ = app.emit("export-progress", ExportProgress { done, total, path });
        });
        let s = |p: &PathBuf| p.to_string_lossy().into_owned();
        Ok(BatchResult {
            exported: r.exported.iter().map(s).collect(),
            failed: r.failed.iter().map(|(p, e)| (s(p), e.clone())).collect(),
            cancelled: r.cancelled,
            ms: t.elapsed().as_millis(),
        })
    })
    .await
}

#[tauri::command]
fn cancel_export() {
    EXPORT_CANCEL.store(true, std::sync::atomic::Ordering::SeqCst);
}

// ---------- Gộp ảnh (HDR, panorama) ----------

static MERGE_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Serialize)]
struct MergeProgress {
    step: String,
    frac: f32,
}

/// Gộp các ảnh đã chọn thành một DNG cạnh ảnh đầu tiên (`kind`: "hdr" | "panorama"), kèm
/// sidecar chỉnh sẵn. Phát sự kiện "merge-progress"; thêm file mới vào danh mục.
#[tauri::command]
async fn merge_photos(
    kind: String,
    paths: Vec<String>,
    hdr: Option<rawka_engine::merge::HdrOptions>,
    pano: Option<rawka_engine::merge::PanoOptions>,
    app: tauri::AppHandle,
    cat: State<'_, SharedCatalog>,
) -> Result<rawka_engine::merge::MergeResult, String> {
    use rawka_engine::merge;
    use std::sync::atomic::Ordering;
    MERGE_CANCEL.store(false, Ordering::SeqCst);
    let cat = Arc::clone(&cat);
    blocking(move || {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let first = paths.first().ok_or("chưa chọn ảnh")?;
        let report = |step: &str, frac: f32| {
            let _ = app.emit("merge-progress", MergeProgress { step: step.into(), frac });
        };
        let prog = merge::Progress { cancel: &MERGE_CANCEL, report: &report };
        let r = match kind.as_str() {
            "hdr" => {
                let out = merge::output_path(first, "HDR");
                merge::merge_hdr(&paths, hdr.unwrap_or_default(), &out, &prog)
            }
            "panorama" => {
                let out = merge::output_path(first, "Pano");
                merge::merge_panorama(&paths, pano.unwrap_or_default(), &out, &prog)
            }
            _ => return Err(format!("kiểu gộp không hỗ trợ: {kind}")),
        }
        .map_err(|e| e.to_string())?;
        if let Ok(mut c) = cat.lock() {
            if let Err(e) = c.add_beside(Path::new(&r.path), first) {
                log::warn!("không thêm được {} vào danh mục: {e}", r.path);
            }
        }
        Ok(r)
    })
    .await
}

#[tauri::command]
fn cancel_merge() {
    MERGE_CANCEL.store(true, std::sync::atomic::Ordering::SeqCst);
}

// ---------- AI (chủ thể, khử nhiễu) ----------

static AI_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Serialize)]
struct AiProgress {
    id: String,
    done: u64,
    total: u64,
}

#[tauri::command]
async fn ai_status() -> Result<rawka_engine::ai::AiStatus, String> {
    blocking(|| Ok(rawka_engine::ai::status())).await
}

/// Tải và cài một gói chạy (`kind` = "pack") hoặc một mô hình (`kind` = "model"). Phát sự kiện
/// "ai-progress".
#[tauri::command]
async fn ai_install(kind: String, id: String, app: tauri::AppHandle) -> Result<rawka_engine::ai::AiStatus, String> {
    use rawka_engine::ai;
    use std::sync::atomic::Ordering;
    AI_CANCEL.store(false, Ordering::SeqCst);
    blocking(move || {
        let report = |done: u64, total: u64| {
            let _ = app.emit("ai-progress", AiProgress { id: id.clone(), done, total });
        };
        match kind.as_str() {
            "pack" => {
                let p = ai::pack_by_id(&id).ok_or_else(|| format!("không có gói {id} cho máy này"))?;
                ai::install_pack(p, &AI_CANCEL, &report)
            }
            "model" => {
                let m = ai::model_by_id(&id).ok_or_else(|| format!("không có mô hình {id}"))?;
                ai::download(m, &AI_CANCEL, &report)
            }
            _ => return Err(format!("loại không hỗ trợ: {kind}")),
        }
        .map_err(|e| e.to_string())?;
        Ok(ai::status())
    })
    .await
}

#[tauri::command]
fn ai_cancel() {
    AI_CANCEL.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[tauri::command]
async fn ai_remove_pack(id: String) -> Result<rawka_engine::ai::AiStatus, String> {
    use rawka_engine::ai;
    blocking(move || {
        let p = ai::pack_by_id(&id).ok_or_else(|| format!("không có gói {id}"))?;
        ai::remove_pack(p).map_err(|e| e.to_string())?;
        Ok(ai::status())
    })
    .await
}

/// Khử nhiễu AI ảnh `path` ra DNG mới cạnh ảnh gốc (thêm vào danh mục). Phát "merge-progress";
/// huỷ bằng `cancel_merge`.
#[tauri::command]
async fn ai_denoise(
    path: String,
    strength: f32,
    app: tauri::AppHandle,
    cat: State<'_, SharedCatalog>,
) -> Result<rawka_engine::merge::MergeResult, String> {
    use std::sync::atomic::Ordering;
    MERGE_CANCEL.store(false, Ordering::SeqCst);
    let cat = Arc::clone(&cat);
    blocking(move || {
        let src = PathBuf::from(&path);
        let report = |step: &str, frac: f32| {
            let _ = app.emit("merge-progress", MergeProgress { step: step.into(), frac });
        };
        let prog = rawka_engine::merge::Progress { cancel: &MERGE_CANCEL, report: &report };
        let r = rawka_engine::ai::denoise_to_dng(&src, strength, &prog).map_err(|e| e.to_string())?;
        if let Ok(mut c) = cat.lock() {
            if let Err(e) = c.add_beside(Path::new(&r.path), &src) {
                log::warn!("không thêm được {} vào danh mục: {e}", r.path);
            }
        }
        Ok(r)
    })
    .await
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
async fn library_thumb(
    path: String,
    edge: Option<u32>,
    cache: State<'_, Arc<ThumbCache>>,
    app: tauri::AppHandle,
) -> Result<Response, String> {
    let cache = Arc::clone(&cache);
    let edge = edge.unwrap_or(library::THUMB_EDGE).clamp(64, 1024);
    blocking(move || {
        let (t, stale) = cache.get_full(&PathBuf::from(&path), edge).map_err(|e| e.to_string())?;
        if stale {
            render_edited_thumb_later(Arc::clone(&cache), path, edge, app);
        }
        let json = serde_json::to_vec(&t.info).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(4 + json.len() + t.jpeg.len());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&json);
        out.extend_from_slice(&t.jpeg);
        Ok(Response::new(out))
    })
    .await
}

/// Ảnh có chỉnh màu mà chưa có thumbnail áp chỉnh sửa (vd. vừa áp preset hàng loạt): dựng ở nền
/// (mỗi lần một ảnh, xem ThumbCache::render_edited) rồi báo giao diện "thumb-updated".
fn render_edited_thumb_later(cache: Arc<ThumbCache>, path: String, edge: u32, app: tauri::AppHandle) {
    use std::collections::HashSet;
    // Đang dựng hoặc đã lỗi trong phiên này: không thử lại.
    static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    {
        let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if !g.get_or_insert_with(HashSet::new).insert(path.clone()) {
            return;
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        match cache.render_edited(&PathBuf::from(&path), edge) {
            Ok(()) => {
                let _ = app.emit("thumb-updated", &path);
                // Lần chỉnh sau (tham số khác) lại cần dựng: cho phép thử lại.
                SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashSet::new).remove(&path);
            }
            Err(e) => log::warn!("không dựng được thumbnail đã chỉnh cho {path}: {e}"),
        }
    });
}

/// Lưu thumbnail áp chỉnh sửa của ảnh đang mở từ ảnh xem trước (gần như miễn phí: ảnh nền đã có
/// sẵn), và cập nhật catalog. Gọi khi rời ảnh (sang Thư viện, mở ảnh khác).
#[tauri::command]
async fn library_store_edited_thumb(
    params: EditParams,
    engine: State<'_, SharedEngine>,
    cache: State<'_, Arc<ThumbCache>>,
    cat: State<'_, SharedCatalog>,
) -> Result<(), String> {
    let (engine, cache, cat) = (Arc::clone(&engine), Arc::clone(&cache), Arc::clone(&cat));
    blocking(move || {
        let (path, frame) = {
            let mut e = lock(&engine)?;
            let Some(path) = e.current_path().map(|p| p.to_path_buf()) else { return Ok(()) };
            (path, e.render_preview(&params).map_err(|e| e.to_string())?)
        };
        cache
            .store_edited(&path, library::THUMB_EDGE, &params, frame.width, frame.height, frame.rgba())
            .map_err(|e| e.to_string())?;
        if let Ok(mut c) = cat.lock() {
            let _ = c.refresh(&[path]);
        }
        Ok(())
    })
    .await
}

/// Đặt sao (0..5) và/hoặc nhãn màu cho nhiều ảnh (ghi vào sidecar).
/// `label`: bỏ trống = giữ nguyên, "" = bỏ nhãn, "red" | "yellow" | "green" | "blue" | "purple".
/// `write_xmp`: ghi cả ra file `.xmp` đi kèm cho phần mềm khác (mặc định có).
#[tauri::command]
async fn library_set_meta(
    paths: Vec<String>,
    rating: Option<u8>,
    label: Option<String>,
    flag: Option<String>,
    write_xmp: Option<bool>,
    cat: State<'_, SharedCatalog>,
) -> Result<Vec<(String, String)>, String> {
    let label = match label.as_deref() {
        None => None,
        Some("") => Some(None),
        Some(l) => Some(Some(
            serde_json::from_value::<ColorLabel>(serde_json::Value::String(l.to_string()))
                .map_err(|_| format!("nhãn màu không hợp lệ: {l}"))?,
        )),
    };
    let flag = match flag.as_deref() {
        None => None,
        Some("") => Some(None),
        Some(f) => Some(Some(
            serde_json::from_value::<Flag>(serde_json::Value::String(f.to_string()))
                .map_err(|_| format!("cờ không hợp lệ: {f}"))?,
        )),
    };
    let cat = Arc::clone(&cat);
    blocking(move || {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let change = library::MetaChange { rating, label, flag, write_xmp: write_xmp.unwrap_or(true) };
        let failed = library::set_library_meta(&paths, change);
        if let Ok(mut c) = cat.lock() {
            let _ = c.refresh(&paths);
        }
        Ok(failed)
    })
    .await
}

// ---------- Catalog ----------

type SharedCatalog = Arc<Mutex<Catalog>>;

#[tauri::command]
async fn catalog_roots(cat: State<'_, SharedCatalog>) -> Result<Vec<RootInfo>, String> {
    let cat = Arc::clone(&cat);
    blocking(move || lock_cat(&cat)?.roots().map_err(|e| e.to_string())).await
}

fn lock_cat(cat: &SharedCatalog) -> Result<std::sync::MutexGuard<'_, Catalog>, String> {
    cat.lock().map_err(|_| "catalog bị khoá do lỗi trước đó".to_string())
}

/// Thêm thư mục (cả thư mục con) vào catalog rồi lập chỉ mục. Trả về gốc thật sự dùng.
#[tauri::command]
async fn catalog_add(path: String, cat: State<'_, SharedCatalog>) -> Result<(String, SyncStats), String> {
    let cat = Arc::clone(&cat);
    blocking(move || {
        let root = lock_cat(&cat)?.add_root(&PathBuf::from(path)).map_err(|e| e.to_string())?;
        let stats = catalog::sync(&cat, &root).map_err(|e| e.to_string())?;
        Ok((root, stats))
    })
    .await
}

#[tauri::command]
async fn catalog_remove(root: String, cat: State<'_, SharedCatalog>) -> Result<(), String> {
    let cat = Arc::clone(&cat);
    blocking(move || lock_cat(&cat)?.remove_root(&root).map_err(|e| e.to_string())).await
}

/// Quét lại một gốc, hoặc tất cả nếu `root` trống.
#[tauri::command]
async fn catalog_sync(root: Option<String>, cat: State<'_, SharedCatalog>) -> Result<SyncStats, String> {
    let cat = Arc::clone(&cat);
    blocking(move || {
        let roots = match root {
            Some(r) => vec![r],
            None => lock_cat(&cat)?.roots().map_err(|e| e.to_string())?.into_iter().map(|r| r.path).collect(),
        };
        let mut total = SyncStats::default();
        for r in roots {
            let s = catalog::sync(&cat, &r).map_err(|e| e.to_string())?;
            total.total += s.total;
            total.updated += s.updated;
            total.removed += s.removed;
            total.ms += s.ms;
        }
        Ok(total)
    })
    .await
}

#[tauri::command]
async fn catalog_photos(root: Option<String>, cat: State<'_, SharedCatalog>) -> Result<Vec<CatalogPhoto>, String> {
    let cat = Arc::clone(&cat);
    blocking(move || lock_cat(&cat)?.photos(root.as_deref()).map_err(|e| e.to_string())).await
}

/// Thêm/bớt từ khoá cho các ảnh (ghi cả `dc:subject` ra file `.xmp` nếu `write_xmp`).
#[tauri::command]
async fn library_set_keywords(
    paths: Vec<String>,
    add: Vec<String>,
    remove: Vec<String>,
    write_xmp: Option<bool>,
    cat: State<'_, SharedCatalog>,
) -> Result<Vec<(String, String)>, String> {
    let cat = Arc::clone(&cat);
    blocking(move || {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let failed = library::set_keywords(&paths, &add, &remove, write_xmp.unwrap_or(true));
        if let Ok(mut c) = cat.lock() {
            let _ = c.refresh(&paths);
        }
        Ok(failed)
    })
    .await
}

/// Thông tin chụp (máy, ống kính, ISO, khẩu, tiêu cự, ngày) để lọc ảnh trong thư mục.
#[tauri::command]
async fn library_exif(paths: Vec<String>) -> Result<Vec<library::ExifSummary>, String> {
    blocking(move || {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        Ok(library::read_exif(&paths))
    })
    .await
}

#[tauri::command]
async fn collection_list(cat: State<'_, SharedCatalog>) -> Result<Vec<CollectionInfo>, String> {
    let cat = Arc::clone(&cat);
    blocking(move || lock_cat(&cat)?.collections().map_err(|e| e.to_string())).await
}

#[tauri::command]
async fn collection_create(name: String, cat: State<'_, SharedCatalog>) -> Result<i64, String> {
    let cat = Arc::clone(&cat);
    blocking(move || lock_cat(&cat)?.create_collection(&name).map_err(|e| e.to_string())).await
}

#[tauri::command]
async fn collection_rename(id: i64, name: String, cat: State<'_, SharedCatalog>) -> Result<(), String> {
    let cat = Arc::clone(&cat);
    blocking(move || lock_cat(&cat)?.rename_collection(id, &name).map_err(|e| e.to_string())).await
}

#[tauri::command]
async fn collection_delete(id: i64, cat: State<'_, SharedCatalog>) -> Result<(), String> {
    let cat = Arc::clone(&cat);
    blocking(move || lock_cat(&cat)?.delete_collection(id).map_err(|e| e.to_string())).await
}

#[tauri::command]
async fn collection_add(id: i64, paths: Vec<String>, cat: State<'_, SharedCatalog>) -> Result<usize, String> {
    let cat = Arc::clone(&cat);
    blocking(move || lock_cat(&cat)?.collection_add(id, &paths).map_err(|e| e.to_string())).await
}

#[tauri::command]
async fn collection_remove(id: i64, paths: Vec<String>, cat: State<'_, SharedCatalog>) -> Result<(), String> {
    let cat = Arc::clone(&cat);
    blocking(move || lock_cat(&cat)?.collection_remove(id, &paths).map_err(|e| e.to_string())).await
}

#[tauri::command]
async fn collection_photos(id: i64, cat: State<'_, SharedCatalog>) -> Result<Vec<CatalogPhoto>, String> {
    let cat = Arc::clone(&cat);
    blocking(move || catalog::collection_photos(&cat, id).map_err(|e| e.to_string())).await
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
            // Mô hình AI và thư viện chạy (ONNX Runtime, CUDA…) tải về thư mục dữ liệu.
            if let Ok(d) = app.path().app_data_dir() {
                rawka_engine::ai::set_models_dir(d.join("ai"));
            }
            // Catalog trong thư mục dữ liệu của ứng dụng; mở lỗi thì dùng catalog tạm trong bộ nhớ.
            let db = app.path().app_data_dir().map(|d| d.join("catalog.sqlite"));
            let cat = match db
                .as_ref()
                .map_err(|e| e.to_string())
                .and_then(|p| Catalog::open(p).map_err(|e| e.to_string()))
            {
                Ok(c) => c,
                Err(e) => {
                    log::error!("không mở được catalog: {e}; dùng catalog tạm");
                    Catalog::open_in_memory().expect("SQLite trong bộ nhớ")
                }
            };
            app.manage::<SharedCatalog>(Arc::new(Mutex::new(cat)));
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
            learn_color,
            auto_adjust,
            auto_upright,
            heal_source,
            lens_status,
            save_params,
            list_presets,
            save_preset,
            delete_preset,
            apply_preset_to_files,
            apply_params_to_files,
            create_virtual_copy,
            delete_virtual_copy,
            save_snapshots,
            read_params,
            export_image,
            set_profile_dirs,
            list_profiles,
            export_batch,
            watermark_preview,
            cancel_export,
            merge_photos,
            cancel_merge,
            ai_status,
            ai_install,
            ai_cancel,
            ai_remove_pack,
            ai_denoise,
            library_home,
            library_scan,
            library_thumb,
            library_set_meta,
            library_store_edited_thumb,
            catalog_roots,
            catalog_add,
            catalog_remove,
            catalog_sync,
            catalog_photos,
            library_set_keywords,
            library_exif,
            collection_list,
            collection_create,
            collection_rename,
            collection_delete,
            collection_add,
            collection_remove,
            collection_photos
        ])
        .run(tauri::generate_context!())
        .expect("không khởi động được Rawka");
}
