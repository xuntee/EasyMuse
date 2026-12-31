#!/bin/sh
# Cross-compile muse-sync.exe (Windows x86_64, GUI subsystem) from Linux.
# Needs: rustup target x86_64-pc-windows-gnu + llvm-mingw toolchain at
# ~/workspace/tools/.toolchain/llvm-mingw-*/ (linker, llvm-rc for icon/
# version resources, libunwind static so no libunwind.dll dependency).
# Embedded easytier-mini must be packed first: python3 tools/pack-assets.py
set -e
cd "$(dirname "$0")/.."
TC=$(ls -d "$HOME"/workspace/tools/.toolchain/llvm-mingw-*/ | head -1)
export PATH="$HOME/.cargo/bin:${TC}bin:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-clang
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-clang
export AR_x86_64_pc_windows_gnu=llvm-ar
export RUSTFLAGS="-C link-arg=-Wl,-Bstatic -C link-arg=-lunwind -C link-arg=-Wl,-Bdynamic"
cargo build --release --target x86_64-pc-windows-gnu
cp target/x86_64-pc-windows-gnu/release/muse-sync.exe dist/muse-sync.exe
ls -l dist/muse-sync.exe
