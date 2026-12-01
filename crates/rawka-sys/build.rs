//! Build lõi C++ (thư mục `core/`) bằng CMake rồi khai báo thư viện cần link.
//!
//! - Linux/macOS: phụ thuộc được tìm bằng pkg-config.
//! - Windows (MSVC): phụ thuộc được tìm bằng vcpkg (đặt `VCPKG_ROOT`).

use std::env;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let core_dir = manifest.join("../../core").canonicalize().expect("không thấy thư mục core/");
    let with_lensfun = env::var_os("CARGO_FEATURE_LENSFUN").is_some();
    let target = env::var("TARGET").unwrap();
    let msvc = target.contains("msvc");

    println!("cargo:rerun-if-changed={}", core_dir.display());
    println!("cargo:rerun-if-env-changed=VCPKG_ROOT");

    let mut cfg = cmake::Config::new(&core_dir);
    cfg.define("RAWKA_WITH_LENSFUN", if with_lensfun { "ON" } else { "OFF" });
    // Luôn build Release: debug C++ của bộ giải mã rất chậm.
    cfg.profile("Release");
    if msvc {
        if let Ok(root) = env::var("VCPKG_ROOT") {
            let tc = PathBuf::from(&root).join("scripts/buildsystems/vcpkg.cmake");
            cfg.define("CMAKE_TOOLCHAIN_FILE", tc);
            // Cùng triplet mặc định của crate `vcpkg`: thư viện tĩnh, CRT động.
            cfg.define("VCPKG_TARGET_TRIPLET", "x64-windows-static-md");
        }
        // Rust luôn dùng CRT động (/MD) cho cả bản debug.
        cfg.define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreadedDLL");
    }
    let dst = cfg.build();
    println!("cargo:rustc-link-search=native={}", dst.join("lib").display());
    println!("cargo:rustc-link-lib=static=rawka_core");

    link_deps(msvc, with_lensfun);

    // Thư viện chuẩn C++.
    if target.contains("apple") {
        println!("cargo:rustc-link-lib=c++");
    } else if !msvc {
        println!("cargo:rustc-link-lib=stdc++");
    }
}

#[cfg(not(target_env = "msvc"))]
fn link_deps(_msvc: bool, with_lensfun: bool) {
    for lib in ["libraw", "lcms2"] {
        pkg_config::Config::new()
            .probe(lib)
            .unwrap_or_else(|e| panic!("pkg-config không tìm thấy {lib}: {e}\nXem README: cài đặt phụ thuộc."));
    }
    if with_lensfun {
        pkg_config::Config::new().probe("lensfun").unwrap_or_else(|e| {
            panic!("pkg-config không tìm thấy lensfun: {e}\nCài Lensfun hoặc build với --no-default-features.")
        });
    }
}

#[cfg(target_env = "msvc")]
fn link_deps(_msvc: bool, with_lensfun: bool) {
    let mut names = vec!["libraw", "lcms"];
    if with_lensfun {
        names.push("lensfun");
    }
    for name in names {
        vcpkg::Config::new()
            .emit_includes(false)
            .find_package(name)
            .unwrap_or_else(|e| panic!("vcpkg không tìm thấy {name}: {e}\nChạy: vcpkg install libraw lcms lensfun --triplet x64-windows-static-md"));
    }
}
