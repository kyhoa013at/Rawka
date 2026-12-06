//! Công cụ dòng lệnh để thử pipeline mà không cần giao diện:
//!
//!   cargo run --release -p rawka-engine --example develop -- ANH.CR3 ra.jpg [--ev 1.0] [--temp 20] [--tint 0]
//!       [--contrast 30] [--highlights N] [--shadows N] [--whites N] [--blacks N] [--lens]
//!       [--nr-luma 30] [--nr-chroma 25] [--angle 3] [--rot 1] [--flip]
//!       [--crop x,y,w,h] [--demosaic rcd|ahd|dht|dcb|aahd] [--no-hl] [--crop100 ra_100.png] [--cpu]
use rawka_engine::{
    params::{CropRect, DemosaicMethod, EditParams},
    Engine,
};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(input), Some(output)) = (args.next(), args.next()) else {
        eprintln!(
            "cách dùng: develop <raw> <out.jpg> [--ev N] [--temp N] [--tint N] [--contrast N] [--lens] [--cpu] ..."
        );
        std::process::exit(2);
    };
    let mut p = EditParams::default();
    let mut use_gpu = true;
    let mut crop100: Option<String> = None;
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
            "--nr-luma" => {
                p.nr_luma = num(i);
                i += 1;
            }
            "--nr-chroma" => {
                p.nr_chroma = num(i);
                i += 1;
            }
            "--angle" => {
                p.geometry.angle = num(i);
                i += 1;
            }
            "--rot" => {
                p.geometry.rotate90 = num(i) as u8;
                i += 1;
            }
            "--flip" => p.geometry.flip_h = true,
            "--crop" => {
                let v: Vec<f32> =
                    rest.get(i + 1).map(|s| s.split(',').filter_map(|t| t.parse().ok()).collect()).unwrap_or_default();
                if let [x, y, w, h] = v[..] {
                    p.geometry.crop = CropRect { x, y, w, h };
                }
                i += 1;
            }
            "--demosaic" => {
                let name = rest.get(i + 1).cloned().unwrap_or_default();
                p.demosaic = serde_json::from_value(serde_json::Value::String(name)).unwrap_or(DemosaicMethod::Rcd);
                i += 1;
            }
            "--crop100" => {
                crop100 = rest.get(i + 1).cloned();
                i += 1;
            }
            "--lens" => p.lens_correction = true,
            "--cpu" => use_gpu = false,
            "--no-hl" => p.highlight_reconstruction = false,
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
    println!("hồ sơ ống kính: {:?} ({:?})", info.lens_profile, info.lens_status);
    let t = std::time::Instant::now();
    let frame = engine.render_preview(&p).expect("xem trước lỗi");
    println!("ảnh xem trước {}x{} trong {} ms", frame.width, frame.height, t.elapsed().as_millis());
    if let Some(path) = crop100 {
        // Vùng 1200×800 ở giữa ảnh đầu ra, 100%.
        let (ow, oh) = engine.output_dims(&p).unwrap();
        let (w, h) = (1200.min(ow), 800.min(oh));
        let t = std::time::Instant::now();
        let f =
            engine.render_region(&p, ((ow - w) / 2) as f64, ((oh - h) / 2) as f64, w, h, 1.0).expect("vùng 100% lỗi");
        println!("vùng 100% {}x{} trong {} ms", f.width, f.height, t.elapsed().as_millis());
        image::save_buffer(&path, f.rgba(), f.width, f.height, image::ColorType::Rgba8).expect("ghi PNG lỗi");
    }
    let t = std::time::Instant::now();
    engine.export_jpeg(&p, &PathBuf::from(&output), 92).expect("xuất lỗi");
    println!("đã xuất {output} trong {} ms", t.elapsed().as_millis());
}
