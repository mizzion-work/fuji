#!/bin/sh
# Builds the Linux release files for Fuji (x86_64).
#
#   sh tools/release-linux.sh     # into dist/<version>/
#
# Output in dist/<version>/, each with a .sha256 next to it:
#   Fuji-<version>-linux-<arch>.AppImage  one file, runs on most distributions;
#                                         updates itself in place. `--tui` as
#                                         the first argument runs yama
#   Fuji-<version>-linux-<arch>.tar.gz    fuji-<version>/ with fuji, yama,
#                                         a .desktop file and the icon; updates
#                                         the binaries in place
#   Fuji-<version>-linux-<arch>.deb       Debian/Ubuntu package (/usr/bin/fuji,
#                                         /usr/bin/yama); updated by
#                                         installing the next .deb
#   yama-<version>-linux-<arch>.tar.gz    the terminal app (yama binary)
#
# yama was called fuji-tui up to 1.2. For one more release the tar.gz also
# has a fuji-tui copy (a 1.2 updater only knows that name) and the .deb a
# /usr/bin/fuji-tui link, so existing launchers and scripts keep working.
#
# Needs: cargo, the GPUI build dependencies (see .github/workflows/ci.yml),
# dpkg-deb, and appimagetool on PATH or APPIMAGETOOL=/path/to/appimagetool
# (the AppImage is skipped without it).
#
# Build on the oldest distribution you support: the binary needs a glibc at
# least as new as the one it was built with (the release workflow uses
# Ubuntu 22.04, glibc 2.35).
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
cd "$here"

[ "$(uname -s)" = Linux ] || { echo "release-linux.sh runs on Linux" >&2; exit 1; }

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
case "$(uname -m)" in
  x86_64) arch=x86_64; deb_arch=amd64 ;;
  aarch64) arch=arm64; deb_arch=arm64 ;;
  *) echo "unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac

# FUJI_RELEASE turns on the in-app updater for this build.
FUJI_RELEASE=1 cargo build --release -p fuji
bin="$here/target/release/fuji"
strip "$bin" 2>/dev/null || true
cargo build --release -p yama
tui="$here/target/release/yama"
strip "$tui" 2>/dev/null || true

dist="$here/dist/$version"
mkdir -p "$dist"
icon="$here/crates/app/assets/icon/fuji-1024.png"
icon256=$(mktemp --suffix=.png)
if command -v convert >/dev/null 2>&1; then
  convert "$icon" -resize 256x256 "$icon256"
else
  cp "$icon" "$icon256"
fi
desktop="$here/tools/linux/fuji.desktop"
base="Fuji-$version-linux-$arch"
work=$(mktemp -d)
trap 'rm -rf "$work" "$icon256"' EXIT

# 1. tar.gz
folder="$work/fuji-$version"
mkdir -p "$folder"
install -m 755 "$bin" "$folder/fuji"
install -m 755 "$tui" "$folder/yama"
install -m 755 "$tui" "$folder/fuji-tui"  # old name, for one more release
install -m 644 "$desktop" "$folder/fuji.desktop"
install -m 644 "$icon256" "$folder/fuji.png"
cat > "$folder/README.txt" <<TXT
Fuji $version for Linux

Run ./fuji to start, or ./yama for Fuji in the terminal (./fuji-tui is its
old name and goes away in a later release). Fuji's Settings ▸ Install
Command Line Tools puts \`fuji\` and \`yama\` launchers in ~/.local/bin.
To find it in your app menu, copy fuji.desktop to ~/.local/share/applications/
(change Exec= to the full path of ./fuji) and fuji.png to
~/.local/share/icons/hicolor/256x256/apps/.

Fuji updates itself when this folder is writable by you.
Needs git, and a GPU driver with Vulkan (Mesa is fine).
TXT
tar -C "$work" -czf "$dist/$base.tar.gz" "fuji-$version"

# 2. .deb
pkg="$work/deb"
mkdir -p "$pkg/DEBIAN" "$pkg/usr/bin" "$pkg/usr/share/applications" \
  "$pkg/usr/share/icons/hicolor/256x256/apps"
install -m 755 "$bin" "$pkg/usr/bin/fuji"
install -m 755 "$tui" "$pkg/usr/bin/yama"
ln -s yama "$pkg/usr/bin/fuji-tui"  # old name, for one more release
install -m 644 "$desktop" "$pkg/usr/share/applications/fuji.desktop"
install -m 644 "$icon256" "$pkg/usr/share/icons/hicolor/256x256/apps/fuji.png"
size=$(du -sk "$pkg/usr" | cut -f1)
cat > "$pkg/DEBIAN/control" <<CTL
Package: fuji
Version: $version
Section: devel
Priority: optional
Architecture: $deb_arch
Installed-Size: $size
Depends: git, libc6 (>= 2.35), libxkbcommon0, libxkbcommon-x11-0, libxcb1, libwayland-client0, libvulkan1, libfontconfig1, libfreetype6
Recommends: mesa-vulkan-drivers, xdg-utils, gnome-keyring | kwalletmanager
Maintainer: mizzion-work
Homepage: https://github.com/mizzion-work/fuji
Description: Git client for worktrees, diffs and agents
 Fuji shows branches, worktrees and diffs side by side, with a built-in
 terminal for running coding agents.
CTL
dpkg-deb --root-owner-group --build "$pkg" "$dist/$base.deb"

# 3. AppImage
tool=${APPIMAGETOOL:-$(command -v appimagetool || true)}
if [ -n "$tool" ]; then
  appdir="$work/Fuji.AppDir"
  mkdir -p "$appdir/usr/bin"
  install -m 755 "$bin" "$appdir/usr/bin/fuji"
  install -m 755 "$tui" "$appdir/usr/bin/yama"
  install -m 644 "$desktop" "$appdir/fuji.desktop"
  install -m 644 "$icon256" "$appdir/fuji.png"
  ln -s fuji.png "$appdir/.DirIcon"
  cat > "$appdir/AppRun" <<'RUN'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
if [ "${1:-}" = --tui ]; then
  shift
  exec "$here/usr/bin/yama" "$@"
fi
exec "$here/usr/bin/fuji" "$@"
RUN
  chmod 755 "$appdir/AppRun"
  ARCH=$(uname -m) "$tool" --appimage-extract-and-run --no-appstream "$appdir" "$dist/$base.AppImage" \
    || ARCH=$(uname -m) "$tool" --no-appstream "$appdir" "$dist/$base.AppImage"
  chmod 755 "$dist/$base.AppImage"
else
  echo "appimagetool not found: skipping the AppImage" >&2
fi

# 4. yama, the terminal app
tui_tar="yama-$version-linux-$arch.tar.gz"
tar -C "$(dirname "$tui")" -czf "$dist/$tui_tar" yama

# 5. Checksums (the updater refuses a download without one).
cd "$dist"
for f in "$base".* "$tui_tar"; do
  case "$f" in *.sha256) continue ;; esac
  sha256sum "$f" > "$f.sha256"
done
echo "built $dist:"
ls -l "$dist"
