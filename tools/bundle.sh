#!/bin/sh
# Build target/release/Fuji.app with the Fuji icon. yama (Fuji in the
# terminal) goes in Contents/MacOS next to fuji; Settings ▸ Install Command
# Line Tools points a `yama` launcher at it. A copy named fuji-tui (yama's
# name up to 1.2) stays there one more release for launchers and the Homebrew
# link that point at it.
#   sh tools/bundle.sh                       # needs full Xcode (xcrun metal)
#   sh tools/bundle.sh --features runtime_shaders
# Then: open target/release/Fuji.app, or copy it to /Applications.
# FUJI_TEAM_ID=<Apple team ID> bakes the team the updater accepts updates
# from (tools/release.sh sets it).
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
cd "$here"
cargo build --release -p fuji "$@"
cargo build --release -p yama

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
# macOS wants plain numbers here: 0.3.0-beta.1 -> 0.3.0.
short_version=${version%%-*}
app="$here/target/release/Fuji.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/fuji "$app/Contents/MacOS/fuji"
cp target/release/yama "$app/Contents/MacOS/yama"
cp target/release/yama "$app/Contents/MacOS/fuji-tui"
cp crates/app/assets/icon/Fuji.icns "$app/Contents/Resources/Fuji.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Fuji</string>
  <key>CFBundleDisplayName</key><string>Fuji</string>
  <key>CFBundleExecutable</key><string>fuji</string>
  <key>CFBundleIdentifier</key><string>com.mizzion-work.fuji</string>
  <key>CFBundleIconFile</key><string>Fuji</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$short_version</string>
  <key>CFBundleVersion</key><string>$short_version</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
# Make Finder and the Dock pick up a changed icon.
touch "$app"
echo "built $app"
