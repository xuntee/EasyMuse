#!/bin/sh
# Cross-compile EasyMuse.exe (Windows x86_64, GUI subsystem) from Linux.
# Needs: rustup target x86_64-pc-windows-gnu + llvm-mingw toolchain at
# ~/workspace/tools/.toolchain/llvm-mingw-*/ (linker, llvm-rc for icon/
# version resources, libunwind static so no libunwind.dll dependency)
# and protoc at ~/workspace/tools/.toolchain/protoc/bin/protoc
# (easytier-proto codegen; v0.6.0 links EasyTier in-process).
# windivert-sys build.rs passes MSVC cl.exe flags/backslash paths;
# tools/clang-msvc-shim.py translates them for llvm-mingw clang.
# assets/wintun.dll.xz must exist (tools/pack-assets.py).
set -e
cd "$(dirname "$0")/.."
TC=$(ls -d "$HOME"/workspace/tools/.toolchain/llvm-mingw-*/ | head -1)
export PATH="$HOME/.cargo/bin:${TC}bin:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-clang
export CC_x86_64_pc_windows_gnu="$PWD/tools/clang-msvc-shim.py"
export AR_x86_64_pc_windows_gnu=llvm-ar
export RUSTFLAGS="-C link-arg=-Wl,-Bstatic -C link-arg=-lunwind -C link-arg=-Wl,-Bdynamic"
export PROTOC="$HOME/workspace/tools/.toolchain/protoc/bin/protoc"
cargo build --release --target x86_64-pc-windows-gnu
mkdir -p dist
cp target/x86_64-pc-windows-gnu/release/easymuse.exe dist/EasyMuse.exe
ls -l dist/EasyMuse.exe
