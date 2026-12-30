# Building

Windows 11 and a Rust toolchain that supports edition 2024 are required.

**MSVC toolchain**

    cargo build --release -p pilune

**GNU/LLVM toolchain (no Visual Studio)**

Install the `x86_64-pc-windows-gnullvm` Rust toolchain and [llvm-mingw](https://github.com/mstorsjo/llvm-mingw), put both `bin` folders on `PATH`, then:

    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = 'x86_64-w64-mingw32-clang'
    $env:CC_x86_64_pc_windows_gnullvm = 'x86_64-w64-mingw32-clang'
    $env:AR_x86_64_pc_windows_gnullvm = 'llvm-ar'
    cargo build --release -p pilune

The executable is `target\release\tasba.exe`.

**One-file installer:** `powershell -File tools\package.ps1` on Windows, or `tools/package.sh` on Linux with llvm-mingw and `windres` on `PATH` and the three variables above set. Both write `dist/Tasba-Setup.exe`.

Checks: `cargo test -p pilune-core -p pilune-platform -p pilune-ui -p pilune` and `cargo clippy` with the same packages. Some tests need an interactive desktop. The vendored `snow-stitch-images` tests are not runnable here, because their extra development dependencies are not included.