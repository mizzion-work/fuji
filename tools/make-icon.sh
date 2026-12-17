#!/bin/sh
# Render crates/app/assets/icon/fuji.svg into Fuji.icns (app bundle) and
# fuji-1024.png (Dock icon for `cargo run`). Needs resvg: `cargo install resvg`.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
dir="$here/crates/app/assets/icon"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for px in 16 32 64 128 256 512 1024; do
  resvg -w "$px" -h "$px" "$dir/fuji.svg" "$tmp/icon_$px.png"
done
python3 "$here/tools/icns.py" "$dir/Fuji.icns" "$tmp"
cp "$tmp/icon_1024.png" "$dir/fuji-1024.png"
echo "wrote $dir/Fuji.icns and $dir/fuji-1024.png"
