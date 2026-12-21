//! Thử cài gói chạy: `aiinstall cpu|directml|cuda` (thư mục theo RAWKA_MODELS_DIR).
use rawka_engine::ai;
fn main() {
    let id = std::env::args().nth(1).unwrap();
    let pack = match id.as_str() {
        "cpu" => &ai::PACK_CPU_LINUX,
        "directml" => &ai::PACK_DIRECTML_WINDOWS,
        "cuda" => &ai::PACK_CUDA_LINUX,
        _ => panic!(),
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let t = std::time::Instant::now();
    ai::install_pack(pack, &cancel, &|d, t| if d == t { eprintln!("{d}/{t}") }).unwrap();
    println!("ok {} s, ready = {}", t.elapsed().as_secs(), ai::pack_ready(pack));
    let dir = ai::models_dir().unwrap().join(format!("runtime-{id}"));
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        println!("  {} {}", e.file_name().to_string_lossy(), e.metadata().unwrap().len());
    }
}
