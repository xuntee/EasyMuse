#!/usr/bin/env python3
# windivert-sys build.rs passes MSVC cl.exe flags and backslash paths
# unconditionally on Windows; translate/drop them for llvm-mingw clang.
# All other args pass through unchanged (ring/kcp/zstd use GNU flags).
import subprocess, sys
args = []
prev = ''
for a in sys.argv[1:]:
    # MSVC flags are single-component (/O1, /nologo, /EHsc...). Unix
    # paths (/home/.../out.o) contain more slashes -- never drop those
    # (dropping the -o output path made clang link an exe instead).
    if a.startswith('/') and '/' not in a[1:] and '\\' not in a:
        low = a.lower()
        if len(a) == 3 and low[1] == 'o' and low[2] in '0123s':  # /O1 /O2
            args.append('-' + a[1:])
        # drop other MSVC-only flags: /nologo /WX- /EHsc /GS- /TC ...
        prev = a
        continue
    if prev == '-o':
        # Keep output path literal: cc-rs looks for the object under
        # the exact backslash name in out/; converting to subdirs
        # breaks both the write (missing dir) and the ar lookup.
        args.append(a)
    else:
        args.append(a.replace('\\', '/'))
    prev = a
if any(a.endswith('windivert.c') for a in args):
    args = ['-include', 'stddef.h'] + args
sys.exit(subprocess.call(['x86_64-w64-mingw32-clang'] + args))
