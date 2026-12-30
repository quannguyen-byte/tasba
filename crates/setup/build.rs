//! Nhúng icon, thông tin phiên bản từ `crates/app/pilune.res`, manifest `asInvoker`, và bật cờ
//! `pilune_bundle` khi có đủ hai biến môi trường `PILUNE_EXE` và `PILUNE_CLEAN_EXE`.

use std::path::Path;

fn main() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let app_res = Path::new(dir).join("../app/pilune.res");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=setup.manifest");
    println!("cargo:rerun-if-changed={}", app_res.display());
    println!("cargo:rerun-if-env-changed=PILUNE_EXE");
    println!("cargo:rerun-if-env-changed=PILUNE_CLEAN_EXE");
    println!("cargo:rustc-check-cfg=cfg(pilune_bundle)");

    if let (Ok(exe), Ok(clean)) = (std::env::var("PILUNE_EXE"), std::env::var("PILUNE_CLEAN_EXE"))
        && !exe.is_empty()
        && !clean.is_empty()
    {
        println!("cargo:rerun-if-changed={exe}");
        println!("cargo:rerun-if-changed={clean}");
        println!("cargo:rustc-cfg=pilune_bundle");
    }

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        gnu(dir, &app_res);
        return;
    }
    println!("cargo:rustc-link-arg-bins={}", app_res.display());
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}/setup.manifest");
}

/// Trình liên kết GNU không có `/MANIFESTINPUT` nên manifest đi qua `windres`.
fn gnu(dir: &str, app_res: &Path) {
    let out = std::env::var("OUT_DIR").unwrap();
    let (rc, obj) = (format!("{out}/manifest.rc"), format!("{out}/manifest.o"));
    std::fs::write(&rc, format!("1 24 \"{}/setup.manifest\"\n", dir.replace('\\', "/"))).unwrap();
    let ok = std::process::Command::new("windres").args([&rc, "-O", "coff", "-o", &obj]).status().is_ok_and(|s| s.success());
    assert!(ok, "windres is needed to build Tasba with a GNU toolchain");
    println!("cargo:rustc-link-arg-bins={obj}");
    println!("cargo:rustc-link-arg-bins={}", app_res.display());
}
