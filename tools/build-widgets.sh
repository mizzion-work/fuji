#!/bin/sh
# Builds Fuji's WidgetKit extension (crates/app/macos/widgets) into
# <Fuji.app>/Contents/PlugIns/FujiWidgets.appex, unsigned.
#   sh tools/build-widgets.sh target/release/Fuji.app <team id>
# tools/release.sh signs it (sandboxed, with the app group) before the app.
# Widgets need macOS 14; Fuji itself runs on 12 and older systems ignore
# the extension.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
app=${1:?usage: sh tools/build-widgets.sh <Fuji.app> <team id>}
team=${2:?usage: sh tools/build-widgets.sh <Fuji.app> <team id>}
[ "$(uname -s)" = Darwin ] || { echo "build-widgets.sh runs on macOS" >&2; exit 1; }

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/Cargo.toml" | head -n 1)
short_version=${version%%-*}
case "$(uname -m)" in arm64) arch=arm64 ;; *) arch=$(uname -m) ;; esac
sdk=$(xcrun --sdk macosx --show-sdk-path)
group="$team.com.mizzion-work.fuji"

appex="$app/Contents/PlugIns/FujiWidgets.appex"
rm -rf "$appex"
mkdir -p "$appex/Contents/MacOS"
# -e _NSExtensionMain: the entry point Xcode gives every app extension.
# Starting at Swift's `main` instead, ExtensionFoundation traps at launch
# (2.3.0: the widgets never showed in the gallery).
xcrun --sdk macosx swiftc \
  -target "$arch-apple-macos14.0" -sdk "$sdk" \
  -parse-as-library -application-extension -O \
  -Xlinker -e -Xlinker _NSExtensionMain \
  -module-name FujiWidgets \
  "$here"/crates/app/macos/widgets/*.swift \
  -o "$appex/Contents/MacOS/FujiWidgets"

cat > "$appex/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>Fuji</string>
  <key>CFBundleExecutable</key><string>FujiWidgets</string>
  <key>CFBundleIdentifier</key><string>com.mizzion-work.fuji.widgets</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>FujiWidgets</string>
  <key>CFBundlePackageType</key><string>XPC!</string>
  <key>CFBundleShortVersionString</key><string>$short_version</string>
  <key>CFBundleVersion</key><string>$short_version</string>
  <key>CFBundleSupportedPlatforms</key><array><string>MacOSX</string></array>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>FujiAppGroup</key><string>$group</string>
  <key>NSExtension</key>
  <dict>
    <key>NSExtensionPointIdentifier</key><string>com.apple.widgetkit-extension</string>
  </dict>
</dict>
</plist>
PLIST
plutil -lint "$appex/Contents/Info.plist"

# Entitlements for tools/release.sh: the extension is sandboxed and reads
# the app group; Fuji (not sandboxed) writes it.
ent="$here/target/widgets"
mkdir -p "$ent"
cat > "$ent/FujiWidgets.entitlements" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.app-sandbox</key><true/>
  <key>com.apple.security.application-groups</key>
  <array><string>$group</string></array>
</dict>
</plist>
PLIST
cat > "$ent/Fuji.entitlements" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.application-groups</key>
  <array><string>$group</string></array>
</dict>
</plist>
PLIST
plutil -lint "$ent/FujiWidgets.entitlements" "$ent/Fuji.entitlements"
echo "built $appex (app group $group)"
