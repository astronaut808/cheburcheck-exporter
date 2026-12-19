#!/usr/bin/env python3
"""Use rustc's bundled static PIE startup objects on aarch64 Linux musl."""

import os
import sys
from pathlib import Path

# Rust 1.100 selects static-nopic-exe on ARM64. Mirror static-pic-exe,
# failing closed if rustc changes the driver arguments or CRT layout.
args = sys.argv[1:]
for old, new in [("-static", "-static-pie"), ("-no-pie", None)]:
    if args.count(old) != 1:
        sys.exit(f"Unexpected rustc link arguments: expected one {old}")
    args.remove(old)
    if new:
        args.append(new)

for old, new in [("crt1.o", "rcrt1.o"), ("crtbegin.o", "crtbeginS.o"), ("crtend.o", "crtendS.o")]:
    matches = [i for i, arg in enumerate(args) if arg.endswith("/self-contained/" + old)]
    if len(matches) != 1:
        sys.exit(f"Unexpected rustc startup objects: expected one {old}")
    index = matches[0]
    args[index] = str(Path(args[index]).with_name(new))

os.execvp("cc", ["cc", *args])
