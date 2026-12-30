fn main() {
    println!("cargo:rerun-if-changed=tasba-clean.res");
    // Giới hạn DLL phụ thuộc ngay khi Windows nạp ảnh PE, trước cả main.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=tasba-clean=/DEPENDENTLOADFLAG:0x800");
        let dir = env!("CARGO_MANIFEST_DIR");
        println!("cargo:rustc-link-arg-bin=tasba-clean={dir}/tasba-clean.res");
        // Có manifest nhúng thì Windows không đọc file `.manifest` đặt cạnh, chỗ người khác có thể chèn DLL lạ.
        println!("cargo:rustc-link-arg-bin=tasba-clean=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin=tasba-clean=/MANIFESTINPUT:{dir}/../setup/setup.manifest");
    } else {
        gnu();
    }
}

/// Cùng ba lớp chặn như trên cho trình liên kết GNU: cờ nạp DLL, thông tin phiên bản, manifest nhúng.
fn gnu() {
    let dir = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
    let out = std::env::var("OUT_DIR").unwrap();
    let (rc, obj) = (format!("{out}/manifest.rc"), format!("{out}/manifest.o"));
    std::fs::write(&rc, format!("1 24 \"{dir}/../setup/setup.manifest\"\n")).unwrap();
    let ok = std::process::Command::new("windres").args([&rc, "-O", "coff", "-o", &obj]).status().is_ok_and(|s| s.success());
    assert!(ok, "windres is needed to build Tasba with a GNU toolchain");
    println!("cargo:rustc-link-arg-bin=tasba-clean={obj}");
    println!("cargo:rustc-link-arg-bin=tasba-clean={dir}/tasba-clean.res");
    println!("cargo:rustc-link-arg-bin=tasba-clean=-Wl,-Xlink=-dependentloadflag:0x800");
}
