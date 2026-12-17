#!/usr/bin/env python3
"""Render crates/app/assets/sun-glow.png: the icon's red sun (#D8432F) as a
soft glow whose centre sits at the image's top-right corner. The app draws
it over the window's top-right corner at low opacity (theme::sun_glow), so
the alpha here runs the full 0..255 range and is dithered to avoid bands.
Needs Pillow: `python3 -m pip install pillow`."""
import math
import random
import sys
from pathlib import Path

from PIL import Image

W, H = 320, 200
SUN = (0xD8, 0x43, 0x2F)
K = 2.6  # falloff; higher is tighter

out = Path(sys.argv[1]) if len(sys.argv) > 1 else (
    Path(__file__).resolve().parent.parent / "crates/app/assets/sun-glow.png")
rng = random.Random(7)
floor = math.exp(-K)
img = Image.new("RGBA", (W, H))
px = img.load()
for y in range(H):
    for x in range(W):
        dx = (W - 0.5 - x) / W
        dy = (y + 0.5) / H
        r2 = dx * dx + dy * dy
        a = max(0.0, (math.exp(-K * r2) - floor) / (1 - floor))
        a = min(255, max(0, int(a * 255 + rng.random())))
        px[x, y] = (*SUN, a)
img.save(out, optimize=True)
print(f"wrote {out}")
