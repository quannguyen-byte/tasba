#!/bin/sh
# Build dist/Tasba-Setup.exe on Linux with the x86_64-pc-windows-gnullvm target and llvm-mingw. See BUILDING.md.
set -eu
cd "$(dirname "$0")/.."
target=x86_64-pc-windows-gnullvm
out="${CARGO_TARGET_DIR:-$PWD/target}/$target/release"
cargo build --release --target $target -p pilune -p pilune-clean
PILUNE_EXE="$out/tasba.exe" PILUNE_CLEAN_EXE="$out/tasba-clean.exe" cargo build --release --target $target -p pilune-setup
mkdir -p dist
cp "$out/tasba-setup.exe" dist/Tasba-Setup.exe
sha256sum dist/Tasba-Setup.exe
