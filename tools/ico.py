"""Pack PNGs into a Windows .ico (PNG entries). Usage: ico.py OUT.ico DIR

DIR holds icon_<px>.png files as written by tools/make-icon.sh.
"""
import struct
import sys

SIZES = [16, 32, 48, 64, 128, 256]


def main(out, src):
    blobs = [open(f"{src}/icon_{px}.png", "rb").read() for px in SIZES]
    head = struct.pack("<HHH", 0, 1, len(blobs))
    offset = 6 + 16 * len(blobs)
    entries = b""
    for px, blob in zip(SIZES, blobs):
        side = 0 if px >= 256 else px
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
    with open(out, "wb") as f:
        f.write(head + entries + b"".join(blobs))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
