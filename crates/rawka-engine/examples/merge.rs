//! Gộp ảnh từ dòng lệnh: `merge hdr|pano|info <out.dng> <ảnh>...`
use rawka_engine::merge::{self, HdrOptions, PanoOptions, Progress, Projection};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let files: Vec<PathBuf> = a[3..].iter().map(PathBuf::from).collect();
    if a[1] == "info" {
        for f in a[2..].iter() {
            let m = rawka_sys::read_info(f).unwrap();
            println!("{f}: {} {}×{} ISO {} 1/{:.0}s f/{} {}mm t={}", m.model, m.width, m.height, m.iso, 1.0 / m.shutter_s, m.aperture, m.focal_mm, m.timestamp);
        }
        return;
    }
    let cancel = AtomicBool::new(false);
    let report = |m: &str, f: f32| eprintln!("  {:>3.0}% {m}", f * 100.0);
    let prog = Progress { cancel: &cancel, report: &report };
    let out = PathBuf::from(&a[2]);
    let r = match a[1].as_str() {
        "hdr" => merge::merge_hdr(&files, HdrOptions::default(), &out, &prog),
        "pano" | "pano-sph" | "pano-persp" => {
            let projection = match a[1].as_str() {
                "pano-sph" => Projection::Spherical,
                "pano-persp" => Projection::Perspective,
                _ => Projection::Cylindrical,
            };
            merge::merge_panorama(&files, PanoOptions { projection, ..Default::default() }, &out, &prog)
        }
        _ => panic!("chế độ?"),
    };
    println!("{:?}", r);
}
