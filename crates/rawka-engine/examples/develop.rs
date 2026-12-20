//! Công cụ dòng lệnh để thử pipeline mà không cần giao diện:
//!
//!   cargo run --release -p rawka-engine --example develop -- ANH.CR3 ra.jpg [--ev 1.0] [--temp 20] [--tint 0]
//!       [--contrast 30] [--highlights N] [--shadows N] [--whites N] [--blacks N] [--lens]
//!       [--nr-luma 30] [--nr-chroma 25] [--angle 3] [--rot 1] [--flip]
//!       [--crop x,y,w,h] [--demosaic rcd|ahd|dht|dcb|aahd] [--no-hl] [--crop100 ra_100.png] [--cpu]
//!       [--tiff] [--space srgb|display_p3|adobe_rgb|pro_photo] [--long-edge 2048] [--quality 92]
//!       [--kelvin 5500] [--vibrance N] [--saturation N] [--hue-preserve 0..100] [--sharpen 0..150]
//!       [--sharpen-radius 0.5..3] [--sharpen-masking 0..100] [--out-sharpen low|standard|high]
//!       [--no-metadata] [--learn MAU.jpg | --learn-camera] [--params '{"clarity":40}' | thamso.json] [--upright auto|level|vertical|full] [--export-opts '{"watermark":{...}}']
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
    let mut opts = rawka_engine::export::ExportOptions::default();
    let mut kelvin: Option<f64> = None;
    let mut learn: Option<Option<PathBuf>> = None;
    let mut upright: Option<rawka_engine::upright::UprightMode> = None;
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
            "--tiff" => opts.format = rawka_engine::export::ExportFormat::Tiff16,
            "--space" => {
                let name = rest.get(i + 1).cloned().unwrap_or_default();
                opts.color_space = serde_json::from_value(serde_json::Value::String(name)).expect("không gian màu lạ");
                i += 1;
            }
            "--long-edge" => {
                opts.long_edge = rest.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(0);
                i += 1;
            }
            "--quality" => {
                opts.quality = rest.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(92);
                i += 1;
            }
            "--kelvin" => {
                kelvin = Some(num(i) as f64);
                i += 1;
            }
            "--vibrance" => {
                p.vibrance = num(i);
                i += 1;
            }
            "--saturation" => {
                p.saturation = num(i);
                i += 1;
            }
            "--hue-preserve" => {
                p.hue_preserve = num(i);
                i += 1;
            }
            "--sharpen" => {
                p.sharpen = num(i);
                i += 1;
            }
            "--sharpen-radius" => {
                p.sharpen_radius = num(i);
                i += 1;
            }
            "--sharpen-masking" => {
                p.sharpen_masking = num(i);
                i += 1;
            }
            "--out-sharpen" => {
                let name = rest.get(i + 1).cloned().unwrap_or_default();
                opts.output_sharpen = serde_json::from_value(serde_json::Value::String(name)).expect("mức làm nét lạ");
                i += 1;
            }
            "--no-metadata" => opts.metadata = false,
            "--learn" => {
                learn = Some(rest.get(i + 1).map(PathBuf::from));
                i += 1;
            }
            "--learn-camera" => learn = Some(None),
            "--cpu" => use_gpu = false,
            "--no-hl" => p.highlight_reconstruction = false,
            // Ghép một phần tham số dạng JSON (như preset), vd. --params '{"clarity":40}'.
            "--params" => {
                let text = rest.get(i + 1).cloned().unwrap_or_default();
                let text = std::fs::read_to_string(&text).unwrap_or(text);
                match serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&text) {
                    Ok(m) => p = rawka_engine::presets::merge(&p, &m),
                    Err(e) => eprintln!("--params không đọc được: {e}"),
                }
                i += 1;
            }
            "--export-opts" => {
                // JSON của ExportOptions (vd. watermark), gộp vào giá trị hiện có.
                if let Some(v) = rest.get(i + 1) {
                    let mut cur = serde_json::to_value(&opts).unwrap();
                    if let (Some(o), Ok(serde_json::Value::Object(n))) = (cur.as_object_mut(), serde_json::from_str(v))
                    {
                        o.extend(n);
                    }
                    opts = serde_json::from_value(cur).unwrap_or(opts);
                }
                i += 1;
            }
            "--upright" => {
                upright =
                    rest.get(i + 1).and_then(|m| serde_json::from_value(serde_json::Value::String(m.clone())).ok());
                i += 1;
            }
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
    println!("nhiệt độ lúc chụp: {:?} K", info.as_shot_kelvin);
    if let Some(mode) = upright {
        match engine.auto_upright(&p, mode) {
            Ok(q) => {
                println!(
                    "upright: góc {} · dọc {} · ngang {}",
                    q.geometry.angle, q.geometry.perspective.vertical, q.geometry.perspective.horizontal
                );
                p = q;
            }
            Err(e) => eprintln!("upright lỗi: {e}"),
        }
    }
    if let Some(k) = kelvin {
        match info.as_shot_kelvin {
            Some(a) => p.temperature = rawka_engine::pipeline::kelvin_to_temperature(a, k),
            None => eprintln!("không biết nhiệt độ lúc chụp: bỏ qua --kelvin"),
        }
    }
    if let Some(reference) = learn {
        let t = std::time::Instant::now();
        p = engine.learn_color(&p, reference.as_deref()).expect("học màu lỗi");
        println!(
            "học màu trong {} ms: nhiệt độ {} tint {} bão hoà {} | đường cong {:?} | R {:?} G {:?} B {:?} | HSL {:?}",
            t.elapsed().as_millis(),
            p.temperature,
            p.tint,
            p.saturation,
            p.curve.rgb,
            p.curve.red,
            p.curve.green,
            p.curve.blue,
            p.hsl
        );
    }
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
    engine.export(&p, &PathBuf::from(&output), &opts).expect("xuất lỗi");
    println!("đã xuất {output} trong {} ms", t.elapsed().as_millis());
}
