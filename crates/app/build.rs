//! Bản canh chừng dùng chung file chạy với thanh nhưng không vẽ gì. Nạp trễ các DLL đồ hoạ để nó chỉ tốn
//! vài MB RAM: DLL nào chưa gọi tới thì chưa nằm trong bộ nhớ.

const LAZY: [&str; 12] = [
    "d2d1", "d3d11", "dwrite", "dxgi", "dcomp", "dwmapi", "imm32", "winmm", "mmdevapi", "wlanapi", "iphlpapi", "secur32",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=pilune.res");
    println!("cargo:rerun-if-changed=pilune.manifest");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        gnu();
        return;
    }
    // Icon và tên hiện trong Alt+Tab, Task Manager. Tạo bằng `node tools/mockup-capture.mjs --logo`.
    println!("cargo:rustc-link-arg-bins={}/pilune.res", env!("CARGO_MANIFEST_DIR"));
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}/pilune.manifest", env!("CARGO_MANIFEST_DIR"));
    println!("cargo:rustc-link-lib=delayimp");
    for dll in LAZY {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}.dll");
    }
    // Không báo khi một DLL trong danh sách không được dùng tới.
    println!("cargo:rustc-link-arg-bins=/IGNORE:4199");
}

/// Trình liên kết GNU không có `/MANIFESTINPUT` nên manifest đi qua `windres`.
fn gnu() {
    let here = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
    let out = std::env::var("OUT_DIR").unwrap();
    let (rc, obj) = (format!("{out}/manifest.rc"), format!("{out}/manifest.o"));
    std::fs::write(&rc, format!("1 24 \"{here}/pilune.manifest\"\n")).unwrap();
    let ok = std::process::Command::new("windres").args([&rc, "-O", "coff", "-o", &obj]).status().is_ok_and(|s| s.success());
    assert!(ok, "windres is needed to build Tasba with a GNU toolchain");
    println!("cargo:rustc-link-arg-bins={obj}");
    println!("cargo:rustc-link-arg-bins={here}/pilune.res");
    println!("cargo:rustc-link-arg-bins=-ldelayimp");
    for dll in LAZY {
        println!("cargo:rustc-link-arg-bins=-Wl,--delayload={dll}.dll");
    }
}
