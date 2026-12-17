#!/usr/bin/env python3
"""Pack PNGs into a macOS .icns without iconutil.

Usage: icns.py OUT.icns DIR   (DIR holds icon_<px>.png for 16..1024)
"""
import struct
import sys
from pathlib import Path

# OSType -> pixel size of the PNG it holds (PNG payloads, macOS 10.7+).
TYPES = [
    ("icp4", 16), ("icp5", 32), ("ic11", 32), ("ic12", 64),
    ("ic07", 128), ("ic13", 256), ("ic08", 256), ("ic14", 512),
    ("ic09", 512), ("ic10", 1024),
]


def main() -> None:
    out, src = Path(sys.argv[1]), Path(sys.argv[2])
    body = b""
    for ostype, px in TYPES:
        png = (src / f"icon_{px}.png").read_bytes()
        body += ostype.encode() + struct.pack(">I", 8 + len(png)) + png
    out.write_bytes(b"icns" + struct.pack(">I", 8 + len(body)) + body)


if __name__ == "__main__":
    main()
