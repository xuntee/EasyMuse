#!/usr/bin/env python3
"""Compress embedded EasyTier binaries to assets/*.xz (v0.2.2 slimming).

Run after replacing assets/easytier-mini.exe / assets/wintun.dll with a new
official release, then update ET_CORE_RAW_LEN / ET_WINTUN_RAW_LEN in
src/main.rs to the raw sizes printed here. The .xz files are gitignored
like the raw binaries; muse-sync decompresses them on first EasyTier start
(lzma-rs, pure Rust). XZ preset 9e: mini 5.6MB -> 2.0MB.
"""
import hashlib
import lzma
import pathlib
import sys

root = pathlib.Path(__file__).resolve().parent.parent
for name in ("easytier-mini.exe", "wintun.dll"):
    src = root / "assets" / name
    if not src.exists():
        sys.exit(f"missing {src} (download from official easytier-mini release)")
    data = src.read_bytes()
    packed = lzma.compress(data, format=lzma.FORMAT_XZ,
                           preset=9 | lzma.PRESET_EXTREME)
    assert lzma.decompress(packed) == data
    (root / "assets" / f"{name}.xz").write_bytes(packed)
    print(f"{name}: raw {len(data)} -> xz {len(packed)} "
          f"sha256 {hashlib.sha256(data).hexdigest()}")
