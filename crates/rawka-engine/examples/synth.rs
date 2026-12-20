//! Tạo bộ ảnh thử (DNG) từ một file RAW: `synth hdr|pano <raw> <thư mục>`.
use rawka_engine::dng::{rec2020_to_camera, write_linear_dng, DngMeta};
use rawka_sys::{decode_file, DecodeOptions};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let half = a[1] == "hdr";
    let (img, m) = decode_file(&a[2], DecodeOptions { half_size: half, demosaic: Default::default(), reconstruct_highlights: false }).unwrap();
    let mut cam = img.data.clone();
    rec2020_to_camera(&mut cam, &m.cam_to_rec2020, &m.wb_as_shot);
    let (w, h) = (img.width as usize, img.height as usize);
    let dm = |shutter: f32| DngMeta { make: m.make.clone(), model: m.model.clone(), lens: String::new(), iso: m.iso, shutter_s: shutter,
        aperture: m.aperture, focal_mm: m.focal_mm, datetime: None, xyz_to_cam: m.xyz_to_cam, wb_as_shot: m.wb_as_shot, baseline_ev: 0.0 };
    let top = rawka_engine::dng::white_scale(&cam, &m.wb_as_shot, 0.999);
    let dir = Path::new(&a[3]);
    std::fs::create_dir_all(dir).unwrap();
    if half {
        // Khung: (EV, dx, dy, có vật chuyển động)
        let frames = [(-2.0f32, 7i32, -4i32, false), (0.0, 0, 0, true), (2.0, -5, 9, false)];
        let (ow, oh) = (w - 40, h - 40);
        let mut seed = 1u32;
        for (k, (ev, dx, dy, ghost)) in frames.iter().enumerate() {
            let gain = 2f32.powf(*ev);
            let mut out = vec![0f32; ow * oh * 3];
            for y in 0..oh {
                for x in 0..ow {
                    let (sx, sy) = ((x as i32 + 20 + dx) as usize, (y as i32 + 20 + dy) as usize);
                    for c in 0..3 {
                        let mut v = cam[(sy * w + sx) * 3 + c] * gain;
                        if *ghost && x > ow / 3 && x < ow / 3 + 200 && y > oh / 2 && y < oh / 2 + 200 { v = top * 0.3 * [1.0, 0.2, 0.1][c]; }
                        seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5;
                        let noise = ((seed & 0xffff) as f32 / 65535.0 - 0.5) * 0.004 * top;
                        out[(y * ow + x) * 3 + c] = (v + noise).clamp(0.0, top);
                    }
                }
            }
            let p = dir.join(format!("hdr{k}.dng"));
            write_linear_dng(&p, ow as u32, oh as u32, &out, top, &dm(m.shutter_s * gain)).unwrap();
            println!("{}", p.display());
        }
    } else {
        // Máy xoay quanh tâm: tiêu cự theo cảm biến APS-C 23,5 mm.
        let f = w.max(h) as f64 * m.focal_mm as f64 / 23.5;
        let (vw, vh) = (2400usize, 3000usize);
        let views = [(-18.0f64, 1.0f64, -1.5f64), (0.0, -0.5, 0.0), (17.0, 0.8, 1.2)];
        for (k, (yaw, pitch, roll)) in views.iter().enumerate() {
            let (cy, sy) = yaw.to_radians().sin_cos(); let (sy, cy) = (cy, sy);
            let (sp, cp) = pitch.to_radians().sin_cos();
            let (sr, cr) = roll.to_radians().sin_cos();
            let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
            let rx = [[1.0, 0.0, 0.0], [0.0, cp, -sp], [0.0, sp, cp]];
            let rz = [[cr, -sr, 0.0], [sr, cr, 0.0], [0.0, 0.0, 1.0]];
            let mm = |a: [[f64; 3]; 3], b: [[f64; 3]; 3]| -> [[f64; 3]; 3] { std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|t| a[i][t] * b[t][j]).sum())) };
            let r = mm(ry, mm(rx, rz)); // view -> source rays
            let mut out = vec![0f32; vw * vh * 3];
            for y in 0..vh {
                for x in 0..vw {
                    let d = [(x as f64 + 0.5 - vw as f64 / 2.0) / f, (y as f64 + 0.5 - vh as f64 / 2.0) / f, 1.0];
                    let s: [f64; 3] = std::array::from_fn(|i| r[i][0] * d[0] + r[i][1] * d[1] + r[i][2] * d[2]);
                    let (u, v) = (f * s[0] / s[2] + w as f64 / 2.0 - 0.5, f * s[1] / s[2] + h as f64 / 2.0 - 0.5);
                    if u < 0.0 || v < 0.0 || u >= (w - 1) as f64 || v >= (h - 1) as f64 { continue; }
                    let (x0, y0) = (u as usize, v as usize);
                    let (fx, fy) = ((u - x0 as f64) as f32, (v - y0 as f64) as f32);
                    // Mỗi khung phơi sáng hơi khác (thử bù sáng).
                    let g = [1.0f32, 1.25, 0.85][k];
                    for c in 0..3 {
                        let p = |xx: usize, yy: usize| cam[(yy * w + xx) * 3 + c];
                        let t = p(x0, y0) + (p(x0 + 1, y0) - p(x0, y0)) * fx;
                        let b = p(x0, y0 + 1) + (p(x0 + 1, y0 + 1) - p(x0, y0 + 1)) * fx;
                        out[(y * vw + x) * 3 + c] = (t + (b - t) * fy) * g;
                    }
                }
            }
            let p = dir.join(format!("pano{k}.dng"));
            write_linear_dng(&p, vw as u32, vh as u32, &out, top * 1.3, &dm(m.shutter_s)).unwrap();
            println!("{} (f = {f:.0} px)", p.display());
        }
    }
}
