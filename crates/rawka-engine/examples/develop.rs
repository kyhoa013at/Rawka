//! Công cụ dòng lệnh để thử pipeline mà không cần giao diện:
//!
//!   cargo run --release -p rawka-engine --example develop -- ANH.CR3 ra.jpg [--ev 1.0] [--temp 20] [--tint 0] [--contrast 30] [--highlights N] [--shadows N] [--whites N] [--blacks N] [--lens] [--cpu]
use rawka_engine::{params::EditParams, Engine};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(input), Some(output)) = (args.next(), args.next()) else {
        eprintln!("cách dùng: develop <raw> <out.jpg> [--ev N] [--temp N] [--tint N] [--contrast N] [--highlights N] [--shadows N] [--whites N] [--blacks N] [--lens] [--cpu]");
        std::process::exit(2);
    };
    let mut p = EditParams::default();
    let mut use_gpu = true;
    let rest: Vec<String> = args.collect();
    let mut i = 0;
    while i < rest.len() {
        let num = |i: usize| rest.get(i + 1).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        match rest[i].as_str() {
            "--ev" => {
                p.exposure = num(i);
                i += 1;
            }
            "--temp" => {
                p.temperature = num(i);
                i += 1;
            }
            "--tint" => {
                p.tint = num(i);
                i += 1;
            }
            "--contrast" => {
                p.contrast = num(i);
                i += 1;
            }
            "--highlights" => {
                p.highlights = num(i);
                i += 1;
            }
            "--shadows" => {
                p.shadows = num(i);
                i += 1;
            }
            "--whites" => {
                p.whites = num(i);
                i += 1;
            }
            "--blacks" => {
                p.blacks = num(i);
                i += 1;
            }
            "--lens" => p.lens_correction = true,
            "--cpu" => use_gpu = false,
            other => eprintln!("bỏ qua tham số lạ: {other}"),
        }
        i += 1;
    }
    println!("lõi: {}", rawka_engine::core_version());
    let mut engine = Engine::new(use_gpu);
    println!("xem trước: {}", engine.backend_name());
    let info = engine.open(&PathBuf::from(&input)).unwrap_or_else(|e| {
        eprintln!("mở lỗi: {e}");
        std::process::exit(1)
    });
    println!(
        "{} {} | {} | {}x{} | giải mã {} ms",
        info.make, info.model, info.lens, info.width, info.height, info.decode_ms
    );
    let frame = engine.render_preview(&p).expect("xem trước lỗi");
    println!("ảnh xem trước {}x{}, ống kính: {:?}", frame.width, frame.height, engine.lens_status());
    let t = std::time::Instant::now();
    engine.export_jpeg(&p, &PathBuf::from(&output), 92).expect("xuất lỗi");
    println!("đã xuất {output} trong {} ms", t.elapsed().as_millis());
}
