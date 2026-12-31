#!/usr/bin/env python3
"""Compress embedded EasyTier binaries to assets/*.xz (full core for TCP hole punching).

Run after replacing assets/easytier-core.exe / easytier-core-linux / wintun.dll with a new
official release, then update ET_CORE_RAW_LEN / ET_WINTUN_RAW_LEN / ET_CLI_RAW_LEN / ET_PACKET_RAW_LEN in
src/main.rs to the raw sizes printed here. The .xz files are gitignored
like the raw binaries; EasyMuse decompresses them on first EasyTier start
(lzma-rs, pure Rust). XZ preset 9e: core.exe 23.7MB -> 6.8MB (linux core is UPX-packed, xz ~raw).
"""
import hashlib
import lzma
import pathlib
import sys

root = pathlib.Path(__file__).resolve().parent.parent
for name in ("easytier-core.exe", "easytier-core-linux", "wintun.dll",
             "easytier-cli.exe", "easytier-cli-linux", "packet.dll"):
    src = root / "assets" / name
    if not src.exists():
        sys.exit(f"missing {src} (download from official EasyTier release)")
    data = src.read_bytes()
    packed = lzma.compress(data, format=lzma.FORMAT_XZ,
                           preset=9 | lzma.PRESET_EXTREME)
    assert lzma.decompress(packed) == data
    (root / "assets" / f"{name}.xz").write_bytes(packed)
    print(f"{name}: raw {len(data)} -> xz {len(packed)} "
          f"sha256 {hashlib.sha256(data).hexdigest()}")
