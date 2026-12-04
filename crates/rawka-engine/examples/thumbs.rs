//! Thử thư viện ảnh không cần giao diện: quét thư mục, tạo thumbnail cho mọi file RAW.
//!
//!   cargo run --release -p rawka-engine --example thumbs -- THU_MUC_ANH THU_MUC_RA
use rawka_engine::library::{self, ThumbCache, THUMB_EDGE};
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(dir), Some(out)) = (args.next(), args.next()) else {
        eprintln!("cách dùng: thumbs <thư mục ảnh> <thư mục ra>");
        std::process::exit(2);
    };
    let out = PathBuf::from(out);
    std::fs::create_dir_all(&out).expect("không tạo được thư mục ra");
    let t = Instant::now();
    let listing = library::scan_folder(&PathBuf::from(&dir)).expect("không đọc được thư mục");
    println!("{} ảnh, {} thư mục con ({} ms)", listing.photos.len(), listing.folders.len(), t.elapsed().as_millis());
    let cache = ThumbCache::new(out.join("cache"));
    for p in &listing.photos {
        let t = Instant::now();
        match cache.get(&PathBuf::from(&p.path), THUMB_EDGE) {
            Ok(th) => {
                let dst = out.join(format!("{}.jpg", p.file_name));
                std::fs::write(&dst, &th.jpeg).unwrap();
                println!(
                    "{}: {} {} · {}×{} · {} ms",
                    p.file_name,
                    th.info.make,
                    th.info.model,
                    th.info.width,
                    th.info.height,
                    t.elapsed().as_millis()
                );
            }
            Err(e) => println!("{}: lỗi {e}", p.file_name),
        }
    }
}
