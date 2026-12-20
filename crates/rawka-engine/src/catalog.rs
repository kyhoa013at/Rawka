//! Catalog SQLite: chỉ mục ảnh của nhiều thư mục gốc (tìm cả thư mục con) để duyệt, tìm, lọc
//! trên tất cả cùng lúc mà không phải quét lại đĩa.
//!
//! Sidecar `.rawka.json` (và `.xmp`) vẫn là nguồn dữ liệu gốc; catalog chỉ là bản sao để tra
//! nhanh, xoá đi thì lập lại được. Quét tăng dần: chỉ đọc lại file có RAW hoặc sidecar thay đổi
//! (theo kích thước và thời gian sửa). Phần đọc file chạy ngoài khoá, song song.

use crate::library::{is_raw, PhotoEntry};
use crate::params::{self, ColorLabel, Flag, LibraryMeta};
use crate::{EngineError, Result};
use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

/// v2: từ khoá, ISO/khẩu/tiêu cự/tốc độ; bộ sưu tập.
const SCHEMA_VERSION: i32 = 2;

impl From<rusqlite::Error> for EngineError {
    fn from(e: rusqlite::Error) -> Self {
        EngineError::Invalid(format!("catalog: {e}"))
    }
}

pub struct Catalog {
    conn: Connection,
}

#[derive(Debug, Clone, Serialize)]
pub struct RootInfo {
    pub path: String,
    pub photo_count: usize,
    /// Lần quét cuối, giây Unix.
    pub synced: i64,
}

/// Một ảnh trong catalog: như ảnh của thư mục, thêm thư mục chứa và thông tin chụp.
#[derive(Debug, Clone, Serialize)]
pub struct CatalogPhoto {
    #[serde(flatten)]
    pub entry: PhotoEntry,
    pub folder: String,
    /// Thời điểm chụp, giây Unix (0 nếu không rõ).
    pub taken_at: i64,
    pub camera: String,
    pub lens: String,
    pub iso: f32,
    pub aperture: f32,
    pub focal_mm: f32,
    pub shutter_s: f32,
}

/// Bộ sưu tập: nhóm ảnh do người dùng gom (ảnh ở bất kỳ thư mục nào).
#[derive(Debug, Clone, Serialize)]
pub struct CollectionInfo {
    pub id: i64,
    pub name: String,
    pub photo_count: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SyncStats {
    pub total: usize,
    pub updated: usize,
    pub removed: usize,
    pub ms: u128,
}

/// Dữ liệu một dòng của bảng `photos`.
#[derive(Debug, Clone)]
struct Row {
    path: String,
    folder: String,
    file_name: String,
    size: u64,
    mtime: i64,
    side_mtime: i64,
    taken: i64,
    make: String,
    model: String,
    lens: String,
    iso: f32,
    aperture: f32,
    focal: f32,
    shutter: f32,
    keywords: Vec<String>,
    meta: LibraryMeta,
    edited: bool,
}

impl Row {
    fn photo(&self) -> CatalogPhoto {
        CatalogPhoto {
            entry: PhotoEntry {
                path: self.path.clone(),
                file_name: self.file_name.clone(),
                size: self.size,
                modified: self.mtime,
                rating: self.meta.rating,
                label: self.meta.label,
                flag: self.meta.flag,
                edited: self.edited,
                virtual_copy: crate::vcopy::is_virtual(Path::new(&self.path)),
                keywords: self.keywords.clone(),
            },
            folder: self.folder.clone(),
            taken_at: self.taken,
            camera: crate::library::camera_name(&self.make, &self.model),
            lens: self.lens.clone(),
            iso: self.iso,
            aperture: self.aperture,
            focal_mm: self.focal,
            shutter_s: self.shutter,
        }
    }
}

fn join_keywords(k: &[String]) -> String {
    k.join("\n")
}

fn split_keywords(s: &str) -> Vec<String> {
    s.split('\n').filter(|k| !k.is_empty()).map(String::from).collect()
}

fn mtime(p: &Path) -> i64 {
    std::fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Thời gian sửa mới nhất của các sidecar (Rawka và XMP).
fn side_mtime(raw: &Path) -> i64 {
    let mut t = mtime(&params::sidecar_path(raw));
    for ext in ["xmp", "XMP"] {
        t = t.max(mtime(&raw.with_extension(ext)));
        let mut full = raw.as_os_str().to_owned();
        full.push(".");
        full.push(ext);
        t = t.max(mtime(Path::new(&full)));
    }
    t
}

fn label_str(l: Option<ColorLabel>) -> Option<String> {
    l.and_then(|l| serde_json::to_value(l).ok()).and_then(|v| v.as_str().map(String::from))
}

fn label_from(s: Option<String>) -> Option<ColorLabel> {
    s.and_then(|s| serde_json::from_value(serde_json::Value::String(s)).ok())
}

fn flag_str(f: Option<Flag>) -> Option<String> {
    f.and_then(|f| serde_json::to_value(f).ok()).and_then(|v| v.as_str().map(String::from))
}

fn flag_from(s: Option<String>) -> Option<Flag> {
    s.and_then(|s| serde_json::from_value(serde_json::Value::String(s)).ok())
}

/// Đọc đủ thông tin của một file RAW để ghi vào catalog.
fn read_row(path: &Path, size: u64, mt: i64) -> Row {
    let (own, edited, kw) = match params::load_listing(path) {
        Some((lib, p, kw)) => (lib, !p.is_unedited(), kw),
        None => (LibraryMeta::default(), false, None),
    };
    let meta = crate::xmp::effective(path, own);
    let keywords = crate::xmp::effective_keywords(path, kw);
    let info = crate::vcopy::raw_file(path).to_str().and_then(|s| rawka_sys::read_info(s).ok());
    Row {
        path: path.to_string_lossy().into_owned(),
        folder: path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
        file_name: path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        size,
        mtime: mt,
        side_mtime: side_mtime(path),
        taken: info.as_ref().map(|i| i.timestamp).unwrap_or(0),
        make: info.as_ref().map(|i| i.make.clone()).unwrap_or_default(),
        model: info.as_ref().map(|i| i.model.clone()).unwrap_or_default(),
        lens: info.as_ref().map(|i| i.lens.clone()).unwrap_or_default(),
        iso: info.as_ref().map(|i| i.iso).unwrap_or(0.0),
        aperture: info.as_ref().map(|i| i.aperture).unwrap_or(0.0),
        focal: info.as_ref().map(|i| i.focal_mm).unwrap_or(0.0),
        shutter: info.as_ref().map(|i| i.shutter_s).unwrap_or(0.0),
        keywords,
        meta,
        edited,
    }
}

/// Liệt kê file RAW dưới `root` (cả thư mục con, bỏ thư mục/file ẩn), kèm kích thước và mtime.
fn walk(root: &Path) -> Vec<(PathBuf, u64, i64)> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut seen = HashSet::new();
    while let Some((dir, depth)) = stack.pop() {
        // Tránh vòng lặp do liên kết tượng trưng.
        if let Ok(c) = dir.canonicalize() {
            if !seen.insert(c) {
                continue;
            }
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let (mut names, mut raws) = (HashSet::new(), HashMap::new());
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            names.insert(name.clone());
            let p = e.path();
            let Ok(md) = std::fs::metadata(&p) else { continue };
            if md.is_dir() {
                if depth < 32 {
                    stack.push((p, depth + 1));
                }
            } else if md.is_file() && is_raw(&p) {
                let mt = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                raws.insert(name, (md.len(), mt));
                out.push((p, md.len(), mt));
            }
        }
        // Bản sao ảo: kích thước, mtime của file RAW gốc.
        let raw_names: HashSet<String> = raws.keys().cloned().collect();
        for (id, master) in crate::vcopy::copies_in(&dir, &names, &raw_names) {
            let key = master.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if let Some(&(size, mt)) = raws.get(&key) {
                out.push((id, size, mt));
            }
        }
    }
    out
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `a` nằm trong (hoặc là) thư mục `b`.
fn is_within(a: &Path, b: &Path) -> bool {
    a.starts_with(b)
}

impl Catalog {
    pub fn open(path: &Path) -> Result<Catalog> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Catalog> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Catalog> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS roots(
                 path TEXT PRIMARY KEY, added INTEGER NOT NULL, synced INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS photos(
                 path TEXT PRIMARY KEY, root TEXT NOT NULL, folder TEXT NOT NULL, file_name TEXT NOT NULL,
                 size INTEGER NOT NULL, mtime INTEGER NOT NULL, side_mtime INTEGER NOT NULL,
                 taken INTEGER NOT NULL, make TEXT NOT NULL, model TEXT NOT NULL, lens TEXT NOT NULL,
                 rating INTEGER NOT NULL, label TEXT, flag TEXT, manual INTEGER NOT NULL, edited INTEGER NOT NULL,
                 keywords TEXT NOT NULL DEFAULT '', iso REAL NOT NULL DEFAULT 0, aperture REAL NOT NULL DEFAULT 0,
                 focal REAL NOT NULL DEFAULT 0, shutter REAL NOT NULL DEFAULT 0);
             CREATE INDEX IF NOT EXISTS photos_root ON photos(root);
             CREATE INDEX IF NOT EXISTS photos_taken ON photos(taken);
             CREATE TABLE IF NOT EXISTS collections(
                 id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, created INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS collection_photos(
                 collection INTEGER NOT NULL, path TEXT NOT NULL, added INTEGER NOT NULL,
                 PRIMARY KEY(collection, path));",
        )?;
        let v: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v > SCHEMA_VERSION {
            return Err(EngineError::Invalid(format!("catalog của phiên bản mới hơn (lược đồ {v})")));
        }
        if v == 1 {
            // Thêm cột mới; đặt side_mtime = -1 để lần quét sau đọc lại mọi ảnh.
            conn.execute_batch(
                "ALTER TABLE photos ADD COLUMN keywords TEXT NOT NULL DEFAULT '';
                 ALTER TABLE photos ADD COLUMN iso REAL NOT NULL DEFAULT 0;
                 ALTER TABLE photos ADD COLUMN aperture REAL NOT NULL DEFAULT 0;
                 ALTER TABLE photos ADD COLUMN focal REAL NOT NULL DEFAULT 0;
                 ALTER TABLE photos ADD COLUMN shutter REAL NOT NULL DEFAULT 0;
                 UPDATE photos SET side_mtime = -1;",
            )?;
        }
        if v != SCHEMA_VERSION {
            conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
        }
        Ok(Catalog { conn })
    }

    pub fn roots(&self) -> Result<Vec<RootInfo>> {
        let mut st = self.conn.prepare(
            "SELECT r.path, r.synced, (SELECT COUNT(*) FROM photos p WHERE p.root = r.path)
             FROM roots r ORDER BY r.path",
        )?;
        let rows = st.query_map([], |r| {
            Ok(RootInfo { path: r.get(0)?, synced: r.get(1)?, photo_count: r.get::<_, i64>(2)? as usize })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Thêm thư mục gốc. Thư mục đã nằm trong một gốc có sẵn thì không thêm; gốc cũ nằm trong
    /// thư mục mới thì được gộp vào. Cần gọi `sync` sau đó.
    pub fn add_root(&mut self, dir: &Path) -> Result<String> {
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        if !dir.is_dir() {
            return Err(EngineError::Invalid(format!("không phải thư mục: {}", dir.display())));
        }
        let key = dir.to_string_lossy().into_owned();
        let existing = self.roots()?;
        if let Some(r) = existing.iter().find(|r| is_within(&dir, Path::new(&r.path))) {
            return Ok(r.path.clone());
        }
        let tx = self.conn.transaction()?;
        for r in existing.iter().filter(|r| is_within(Path::new(&r.path), &dir)) {
            tx.execute("UPDATE photos SET root = ?1 WHERE root = ?2", params![key, r.path])?;
            tx.execute("DELETE FROM roots WHERE path = ?1", params![r.path])?;
        }
        tx.execute("INSERT OR IGNORE INTO roots(path, added) VALUES (?1, ?2)", params![key, now()])?;
        tx.commit()?;
        Ok(key)
    }

    /// Bỏ thư mục gốc khỏi catalog (không đụng tới file).
    pub fn remove_root(&mut self, root: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM photos WHERE root = ?1", params![root])?;
        tx.execute("DELETE FROM roots WHERE path = ?1", params![root])?;
        tx.commit()?;
        Ok(())
    }

    /// (kích thước, mtime, mtime sidecar) của các ảnh đã có trong gốc.
    fn known(&self, root: &str) -> Result<HashMap<String, (u64, i64, i64)>> {
        let mut st = self.conn.prepare("SELECT path, size, mtime, side_mtime FROM photos WHERE root = ?1")?;
        let rows = st.query_map(params![root], |r| {
            Ok((r.get::<_, String>(0)?, (r.get::<_, i64>(1)? as u64, r.get(2)?, r.get(3)?)))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    fn upsert(tx: &rusqlite::Transaction, root: &str, rows: &[Row]) -> Result<()> {
        let mut st = tx.prepare(
            "INSERT INTO photos(path, root, folder, file_name, size, mtime, side_mtime, taken, make, model, lens,
                                rating, label, flag, manual, edited, keywords, iso, aperture, focal, shutter)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
             ON CONFLICT(path) DO UPDATE SET root = excluded.root, folder = excluded.folder,
                 file_name = excluded.file_name, size = excluded.size, mtime = excluded.mtime,
                 side_mtime = excluded.side_mtime, taken = excluded.taken, make = excluded.make,
                 model = excluded.model, lens = excluded.lens, rating = excluded.rating, label = excluded.label,
                 flag = excluded.flag, manual = excluded.manual, edited = excluded.edited,
                 keywords = excluded.keywords, iso = excluded.iso, aperture = excluded.aperture,
                 focal = excluded.focal, shutter = excluded.shutter",
        )?;
        for r in rows {
            st.execute(params![
                r.path,
                root,
                r.folder,
                r.file_name,
                r.size as i64,
                r.mtime,
                r.side_mtime,
                r.taken,
                r.make,
                r.model,
                r.lens,
                r.meta.rating,
                label_str(r.meta.label),
                flag_str(r.meta.flag),
                r.meta.manual,
                r.edited,
                join_keywords(&r.keywords),
                r.iso,
                r.aperture,
                r.focal,
                r.shutter
            ])?;
        }
        Ok(())
    }

    /// Đọc lại vài ảnh cụ thể (sau khi đổi sao/nhãn/cờ hoặc lưu chỉnh sửa). Ảnh không có trong
    /// catalog thì bỏ qua.
    pub fn refresh(&mut self, paths: &[PathBuf]) -> Result<()> {
        let mut known: Vec<(PathBuf, String)> = Vec::new();
        {
            let mut st = self.conn.prepare("SELECT root FROM photos WHERE path = ?1")?;
            for p in paths {
                let key = p.to_string_lossy().into_owned();
                if let Ok(root) = st.query_row(params![key], |r| r.get::<_, String>(0)) {
                    known.push((p.clone(), root));
                }
            }
        }
        if known.is_empty() {
            return Ok(());
        }
        let rows: Vec<(String, Row)> = known
            .par_iter()
            .filter_map(|(p, root)| {
                let file = crate::vcopy::raw_file(p);
                let md = std::fs::metadata(&file).ok()?;
                Some((root.clone(), read_row(p, md.len(), mtime(&file))))
            })
            .collect();
        let tx = self.conn.transaction()?;
        for (root, row) in &rows {
            Self::upsert(&tx, root, std::slice::from_ref(row))?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Thêm file mới (vd. ảnh gộp HDR/panorama) vào cùng gốc với `sibling`. Không làm gì nếu
    /// `sibling` không thuộc catalog.
    pub fn add_beside(&mut self, new: &Path, sibling: &Path) -> Result<()> {
        let key = sibling.to_string_lossy().into_owned();
        let root: Option<String> =
            self.conn.query_row("SELECT root FROM photos WHERE path = ?1", params![key], |r| r.get(0)).ok();
        let Some(root) = root else { return Ok(()) };
        let md = std::fs::metadata(new)?;
        let row = read_row(new, md.len(), mtime(new));
        let tx = self.conn.transaction()?;
        Self::upsert(&tx, &root, std::slice::from_ref(&row))?;
        tx.commit()?;
        Ok(())
    }

    /// Ảnh trong catalog (`root`: chỉ một gốc), sắp theo thư mục rồi tên.
    pub fn photos(&self, root: Option<&str>) -> Result<Vec<CatalogPhoto>> {
        let sql = format!("SELECT {PHOTO_COLS} FROM photos WHERE (?1 IS NULL OR root = ?1) ORDER BY folder, file_name");
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params![root], photo_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Ảnh có trong catalog trong số `paths`.
    fn photos_by_path(&self, paths: &[String]) -> Result<HashMap<String, CatalogPhoto>> {
        let sql = format!("SELECT {PHOTO_COLS} FROM photos WHERE path = ?1");
        let mut st = self.conn.prepare(&sql)?;
        let mut out = HashMap::new();
        for p in paths {
            if let Ok(ph) = st.query_row(params![p], photo_row) {
                out.insert(p.clone(), ph);
            }
        }
        Ok(out)
    }

    // ---------- Bộ sưu tập ----------

    pub fn collections(&self) -> Result<Vec<CollectionInfo>> {
        let mut st = self.conn.prepare(
            "SELECT c.id, c.name, (SELECT COUNT(*) FROM collection_photos p WHERE p.collection = c.id)
             FROM collections c ORDER BY c.name COLLATE NOCASE",
        )?;
        let rows = st.query_map([], |r| {
            Ok(CollectionInfo { id: r.get(0)?, name: r.get(1)?, photo_count: r.get::<_, i64>(2)? as usize })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    fn clean_name(name: &str) -> Result<String> {
        let n: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
        if n.is_empty() {
            return Err(EngineError::Invalid("tên bộ sưu tập trống".into()));
        }
        Ok(n)
    }

    fn name_taken(&self, name: &str, except: i64) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM collections WHERE name = ?1 COLLATE NOCASE AND id != ?2",
            params![name, except],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn create_collection(&mut self, name: &str) -> Result<i64> {
        let name = Self::clean_name(name)?;
        if self.name_taken(&name, -1)? {
            return Err(EngineError::Invalid(format!("đã có bộ sưu tập \"{name}\"")));
        }
        self.conn.execute("INSERT INTO collections(name, created) VALUES (?1, ?2)", params![name, now()])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn rename_collection(&mut self, id: i64, name: &str) -> Result<()> {
        let name = Self::clean_name(name)?;
        if self.name_taken(&name, id)? {
            return Err(EngineError::Invalid(format!("đã có bộ sưu tập \"{name}\"")));
        }
        self.conn.execute("UPDATE collections SET name = ?1 WHERE id = ?2", params![name, id])?;
        Ok(())
    }

    pub fn delete_collection(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM collection_photos WHERE collection = ?1", params![id])?;
        tx.execute("DELETE FROM collections WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }

    /// Thêm ảnh vào bộ sưu tập; trả về số ảnh mới thêm.
    pub fn collection_add(&mut self, id: i64, paths: &[String]) -> Result<usize> {
        let exists: i64 =
            self.conn.query_row("SELECT COUNT(*) FROM collections WHERE id = ?1", params![id], |r| r.get(0))?;
        if exists == 0 {
            return Err(EngineError::Invalid("không có bộ sưu tập này".into()));
        }
        let tx = self.conn.transaction()?;
        let mut n = 0;
        {
            let mut st =
                tx.prepare("INSERT OR IGNORE INTO collection_photos(collection, path, added) VALUES (?1, ?2, ?3)")?;
            let t = now();
            for p in paths {
                n += st.execute(params![id, p, t])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    pub fn collection_remove(&mut self, id: i64, paths: &[String]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut st = tx.prepare("DELETE FROM collection_photos WHERE collection = ?1 AND path = ?2")?;
            for p in paths {
                st.execute(params![id, p])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn collection_paths(&self, id: i64) -> Result<Vec<String>> {
        let mut st =
            self.conn.prepare("SELECT path FROM collection_photos WHERE collection = ?1 ORDER BY added, path")?;
        let rows = st.query_map(params![id], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

const PHOTO_COLS: &str =
    "path, file_name, size, mtime, rating, label, flag, edited, folder, taken, make, model, lens, \
                          keywords, iso, aperture, focal, shutter";

fn photo_row(r: &rusqlite::Row) -> rusqlite::Result<CatalogPhoto> {
    let make: String = r.get(10)?;
    let model: String = r.get(11)?;
    let path: String = r.get(0)?;
    let file_name: String = r.get(1)?;
    let kw: String = r.get(13)?;
    Ok(CatalogPhoto {
        entry: PhotoEntry {
            virtual_copy: file_name.contains('#') && crate::vcopy::is_virtual(Path::new(&path)),
            path,
            file_name,
            size: r.get::<_, i64>(2)? as u64,
            modified: r.get(3)?,
            rating: r.get::<_, i64>(4)?.clamp(0, 5) as u8,
            label: label_from(r.get(5)?),
            flag: flag_from(r.get(6)?),
            edited: r.get(7)?,
            keywords: split_keywords(&kw),
        },
        folder: r.get(8)?,
        taken_at: r.get(9)?,
        camera: crate::library::camera_name(&make, &model),
        lens: r.get(12)?,
        iso: r.get::<_, f64>(14)? as f32,
        aperture: r.get::<_, f64>(15)? as f32,
        focal_mm: r.get::<_, f64>(16)? as f32,
        shutter_s: r.get::<_, f64>(17)? as f32,
    })
}

/// Ảnh của bộ sưu tập (theo thứ tự thêm). Ảnh có trong catalog lấy từ catalog, còn lại đọc từ
/// đĩa (ngoài khoá); ảnh không còn trên đĩa bị bỏ qua.
pub fn collection_photos(cat: &Mutex<Catalog>, id: i64) -> Result<Vec<CatalogPhoto>> {
    let lock = || cat.lock().map_err(|_| EngineError::Invalid("catalog bị khoá do lỗi trước đó".into()));
    let (paths, mut known) = {
        let c = lock()?;
        let paths = c.collection_paths(id)?;
        let known = c.photos_by_path(&paths)?;
        (paths, known)
    };
    let missing: Vec<&String> = paths.iter().filter(|p| !known.contains_key(*p)).collect();
    let read: Vec<CatalogPhoto> = missing
        .par_iter()
        .filter_map(|p| {
            let path = Path::new(p.as_str());
            let file = crate::vcopy::raw_file(path);
            let md = std::fs::metadata(&file).ok()?;
            Some(read_row(path, md.len(), mtime(&file)).photo())
        })
        .collect();
    for ph in read {
        known.insert(ph.entry.path.clone(), ph);
    }
    Ok(paths.iter().filter_map(|p| known.remove(p)).collect())
}

/// Quét lại một thư mục gốc. Phần đọc đĩa chạy ngoài khoá `cat`, song song; chỉ lúc đọc danh
/// sách đã biết và lúc ghi kết quả mới giữ khoá.
pub fn sync(cat: &Mutex<Catalog>, root: &str) -> Result<SyncStats> {
    let t0 = std::time::Instant::now();
    let lock = || cat.lock().map_err(|_| EngineError::Invalid("catalog bị khoá do lỗi trước đó".into()));
    let known = lock()?.known(root)?;
    let files = walk(Path::new(root));
    let found: HashSet<String> = files.iter().map(|(p, _, _)| p.to_string_lossy().into_owned()).collect();
    let changed: Vec<Row> = files
        .par_iter()
        .filter(|(p, size, mt)| {
            let key = p.to_string_lossy();
            known.get(key.as_ref()) != Some(&(*size, *mt, side_mtime(p)))
        })
        .map(|(p, size, mt)| read_row(p, *size, *mt))
        .collect();
    let missing: Vec<&String> = known.keys().filter(|k| !found.contains(*k)).collect();
    let mut c = lock()?;
    let tx = c.conn.transaction()?;
    Catalog::upsert(&tx, root, &changed)?;
    for k in &missing {
        tx.execute("DELETE FROM photos WHERE path = ?1", params![k])?;
    }
    tx.execute("UPDATE roots SET synced = ?1 WHERE path = ?2", params![now(), root])?;
    tx.commit()?;
    Ok(SyncStats { total: files.len(), updated: changed.len(), removed: missing.len(), ms: t0.elapsed().as_millis() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rawka-cat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn index_incrementally_and_merge_roots() {
        let d = tmpdir("a");
        std::fs::create_dir_all(d.join("sub/deeper")).unwrap();
        std::fs::create_dir_all(d.join(".hidden")).unwrap();
        for f in ["a.CR2", "sub/b.NEF", "sub/deeper/c.ARW", ".hidden/x.CR2", "note.txt"] {
            std::fs::write(d.join(f), b"not really raw").unwrap();
        }
        let cat = Mutex::new(Catalog::open_in_memory().unwrap());
        let sub = cat.lock().unwrap().add_root(&d.join("sub")).unwrap();
        let s = sync(&cat, &sub).unwrap();
        assert_eq!((s.total, s.updated), (2, 2));
        // Lần hai không có gì đổi.
        assert_eq!(sync(&cat, &sub).unwrap().updated, 0);
        // Thêm thư mục cha: gốc con được gộp vào.
        let root = cat.lock().unwrap().add_root(&d).unwrap();
        assert_eq!(cat.lock().unwrap().roots().unwrap().len(), 1);
        let s = sync(&cat, &root).unwrap();
        assert_eq!((s.total, s.updated), (3, 1));
        // Thêm thư mục con của gốc có sẵn: không tạo gốc mới.
        assert_eq!(cat.lock().unwrap().add_root(&d.join("sub")).unwrap(), root);
        // Đặt sao qua sidecar rồi refresh.
        let a = root.clone() + "/a.CR2";
        params::save_library_meta(
            Path::new(&a),
            LibraryMeta { rating: 4, flag: Some(Flag::Pick), manual: true, ..Default::default() },
        )
        .unwrap();
        cat.lock().unwrap().refresh(&[PathBuf::from(&a)]).unwrap();
        let photos = cat.lock().unwrap().photos(None).unwrap();
        let pa = photos.iter().find(|p| p.entry.path == a).unwrap();
        assert_eq!((pa.entry.rating, pa.entry.flag), (4, Some(Flag::Pick)));
        assert_eq!(photos.len(), 3);
        // Xoá file: lần quét sau bỏ khỏi catalog.
        std::fs::remove_file(d.join("sub/b.NEF")).unwrap();
        assert_eq!(sync(&cat, &root).unwrap().removed, 1);
        cat.lock().unwrap().remove_root(&root).unwrap();
        assert!(cat.lock().unwrap().photos(None).unwrap().is_empty());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn collections_and_keywords() {
        let d = tmpdir("col");
        for f in ["a.CR2", "b.NEF"] {
            std::fs::write(d.join(f), b"not really raw").unwrap();
        }
        let elsewhere = tmpdir("col-out");
        std::fs::write(elsewhere.join("c.ARW"), b"x").unwrap();
        let cat = Mutex::new(Catalog::open_in_memory().unwrap());
        let root = cat.lock().unwrap().add_root(&d).unwrap();
        sync(&cat, &root).unwrap();
        let a = format!("{root}/a.CR2");
        let c = elsewhere.join("c.ARW").to_string_lossy().into_owned();
        // Từ khoá qua sidecar, refresh vào catalog.
        crate::library::set_keywords(&[PathBuf::from(&a)], &["Phố".into(), "đêm".into()], &[], false);
        cat.lock().unwrap().refresh(&[PathBuf::from(&a)]).unwrap();
        let ph = cat.lock().unwrap().photos(None).unwrap();
        assert_eq!(ph.iter().find(|p| p.entry.path == a).unwrap().entry.keywords, vec!["Phố", "đêm"]);
        crate::library::set_keywords(&[PathBuf::from(&a)], &[], &["phố".into()], false);
        assert_eq!(params::load_listing(Path::new(&a)).unwrap().2, Some(vec!["đêm".to_string()]));

        let id = cat.lock().unwrap().create_collection("  Chọn  lọc ").unwrap();
        assert!(cat.lock().unwrap().create_collection("chọn lọc").is_err());
        assert_eq!(cat.lock().unwrap().collection_add(id, &[a.clone(), c.clone(), a.clone()]).unwrap(), 2);
        let cols = cat.lock().unwrap().collections().unwrap();
        assert_eq!((cols[0].name.as_str(), cols[0].photo_count), ("Chọn lọc", 2));
        // Ảnh ngoài catalog vẫn liệt kê được (đọc từ đĩa).
        let photos = collection_photos(&cat, id).unwrap();
        assert_eq!(photos.iter().map(|p| p.entry.path.clone()).collect::<Vec<_>>(), vec![a.clone(), c.clone()]);
        cat.lock().unwrap().collection_remove(id, &[a.clone()]).unwrap();
        assert_eq!(collection_photos(&cat, id).unwrap().len(), 1);
        cat.lock().unwrap().rename_collection(id, "Đẹp").unwrap();
        cat.lock().unwrap().delete_collection(id).unwrap();
        assert!(cat.lock().unwrap().collections().unwrap().is_empty());
        std::fs::remove_dir_all(&d).ok();
        std::fs::remove_dir_all(&elsewhere).ok();
    }

    #[test]
    fn migrates_v1_schema() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE roots(path TEXT PRIMARY KEY, added INTEGER NOT NULL, synced INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE photos(
                 path TEXT PRIMARY KEY, root TEXT NOT NULL, folder TEXT NOT NULL, file_name TEXT NOT NULL,
                 size INTEGER NOT NULL, mtime INTEGER NOT NULL, side_mtime INTEGER NOT NULL,
                 taken INTEGER NOT NULL, make TEXT NOT NULL, model TEXT NOT NULL, lens TEXT NOT NULL,
                 rating INTEGER NOT NULL, label TEXT, flag TEXT, manual INTEGER NOT NULL, edited INTEGER NOT NULL);
             INSERT INTO photos VALUES ('/x/a.CR2', '/x', '/x', 'a.CR2', 1, 1, 5, 0, '', '', '', 3, NULL, NULL, 0, 0);
             PRAGMA user_version = 1;",
        )
        .unwrap();
        let cat = Catalog::init(conn).unwrap();
        let ph = cat.photos(None).unwrap();
        assert_eq!((ph[0].entry.rating, ph[0].iso), (3, 0.0));
        assert_eq!(cat.known("/x").unwrap()["/x/a.CR2"].2, -1);
    }
}
