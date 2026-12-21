#!/bin/sh
# Build target/release/Fuji.app with the Fuji icon. yama (Fuji in the
# terminal) goes in Contents/MacOS next to fuji; Settings ▸ Install Command
# Line Tools points a `yama` launcher at it.
#   sh tools/bundle.sh                       # needs full Xcode (xcrun metal)
#   sh tools/bundle.sh --features runtime_shaders
# Then: open target/release/Fuji.app, or copy it to /Applications.
# FUJI_TEAM_ID=<Apple team ID> bakes the team the updater accepts updates
# from and builds the widgets for it (tools/release.sh sets it).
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
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key><string>com.mizzion-work.fuji</string>
      <key>CFBundleURLSchemes</key><array><string>fuji</string></array>
    </dict>
  </array>
</dict>
</plist>
PLIST
# Widgets (macOS 14+) read what Fuji writes into an app group named after
# the team, so they come with a team: release builds, or FUJI_TEAM_ID set
# by hand (they only load once signed by that team).
if [ -n "${FUJI_TEAM_ID:-}" ]; then
  sh "$here/tools/build-widgets.sh" "$app" "$FUJI_TEAM_ID"
fi
# Make Finder and the Dock pick up a changed icon.
touch "$app"
echo "built $app"
