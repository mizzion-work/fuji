#!/bin/sh
# Render the phone app's icon (mobile/assets/icon/*.svg) into the PNGs that
# mobile/nsh.json "icon" points at: icon.png for iOS, and the three layers of
# Android's adaptive icon. Needs resvg: `cargo install resvg`.
set -eu
dir="$(cd "$(dirname "$0")/.." && pwd)/mobile/assets/icon"
for name in icon android-foreground android-background android-monochrome; do
  resvg -w 1024 -h 1024 "$dir/$name.svg" "$dir/$name.png"
done
echo "wrote $dir/*.png"
