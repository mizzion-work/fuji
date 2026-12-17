#!/bin/sh
# Render crates/app/assets/icon/fuji.svg into Fuji.icns (app bundle),
# fuji-1024.png (Dock icon for `cargo run`) and fuji.ico (Windows).
# Needs resvg: `cargo install resvg`.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
dir="$here/crates/app/assets/icon"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for px in 16 32 48 64 128 256 512 1024; do
  resvg -w "$px" -h "$px" "$dir/fuji.svg" "$tmp/icon_$px.png"
done
python3 "$here/tools/icns.py" "$dir/Fuji.icns" "$tmp"
python3 "$here/tools/ico.py" "$dir/fuji.ico" "$tmp"
cp "$tmp/icon_1024.png" "$dir/fuji-1024.png"
echo "wrote $dir/Fuji.icns, $dir/fuji-1024.png and $dir/fuji.ico"
