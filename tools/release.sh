#!/bin/sh
# Builds a signed, notarized Fuji.app and the files a GitHub Release needs.
#
#   sh tools/release.sh            # build, sign, notarize, staple into dist/<version>/
#   sh tools/release.sh --upload   # same, then create release v<version> with gh
#
# The version is the one in Cargo.toml ([workspace.package] version). A
# version with a pre-release part (0.3.0-beta.1) becomes a GitHub
# pre-release, which only the Beta channel offers.
#
# Output in dist/<version>/:
#   Fuji-<version>-macos-<arch>.zip         the app, for the in-app updater
#   Fuji-<version>-macos-<arch>.zip.sha256  its checksum (the updater requires it)
#   Fuji-<version>.dmg                      for installing by hand
#   yama-<version>-macos-<arch>.tar.gz      the terminal app on its own (the
#                                           yama inside Fuji.app), + .sha256
#
# Environment (see docs/releasing.md):
#   SIGN_IDENTITY   Developer ID Application certificate name,
#                   e.g. "Developer ID Application: Your Name (ABCDE12345)"
#   TEAM_ID         Apple team ID (ABCDE12345). Baked into the app: it only
#                   installs updates signed by this team.
#   KEYCHAIN        keychain holding the certificate (optional; CI sets it)
#   Notarization, one of:
#     NOTARY_KEY_PATH, NOTARY_KEY_ID, NOTARY_ISSUER   App Store Connect API key (.p8)
#     APPLE_ID, APPLE_APP_PASSWORD                    Apple ID + app-specific password
#     NOTARY_PROFILE                                  `xcrun notarytool store-credentials` profile
#   BUNDLE_ARGS     extra arguments for tools/bundle.sh (e.g. --features runtime_shaders)
#   GH_TOKEN        for --upload outside GitHub Actions if `gh auth` isn't set up
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
cd "$here"

upload=0
case "${1:-}" in
  --upload) upload=1 ;;
  "") ;;
  *) echo "usage: sh tools/release.sh [--upload]" >&2; exit 2 ;;
esac

[ "$(uname -s)" = Darwin ] || { echo "release.sh runs on macOS" >&2; exit 1; }
: "${SIGN_IDENTITY:?set SIGN_IDENTITY to your Developer ID Application certificate name}"
: "${TEAM_ID:?set TEAM_ID to your Apple team ID}"

notary() {
  if [ -n "${NOTARY_KEY_PATH:-}" ]; then
    xcrun notarytool "$@" --key "$NOTARY_KEY_PATH" --key-id "${NOTARY_KEY_ID:?}" --issuer "${NOTARY_ISSUER:?}"
  elif [ -n "${APPLE_ID:-}" ]; then
    xcrun notarytool "$@" --apple-id "$APPLE_ID" --password "${APPLE_APP_PASSWORD:?}" --team-id "$TEAM_ID"
  elif [ -n "${NOTARY_PROFILE:-}" ]; then
    xcrun notarytool "$@" --keychain-profile "$NOTARY_PROFILE"
  else
    echo "no notarization credentials (NOTARY_KEY_PATH, APPLE_ID or NOTARY_PROFILE)" >&2
    return 1
  fi
}

# Submits $1 and waits; fails with the notary log unless Apple accepts it.
notarize() {
  out=$(notary submit "$1" --wait --output-format json) || true
  echo "$out"
  case "$out" in
    *'"status":"Accepted"'*) ;;
    *)
      id=$(printf '%s' "$out" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
      [ -n "$id" ] && notary log "$id" || true
      echo "notarization of $1 failed" >&2
      exit 1
      ;;
  esac
}

# sign <path> [extra codesign arguments]
sign() {
  file=$1
  shift
  if [ -n "${KEYCHAIN:-}" ]; then
    set -- --keychain "$KEYCHAIN" "$@"
  fi
  codesign --force --options runtime --timestamp "$@" --sign "$SIGN_IDENTITY" "$file"
}

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
tag="v$version"
case "$version" in *-*) prerelease=1 ;; *) prerelease=0 ;; esac
case "$(uname -m)" in arm64) arch=arm64 ;; *) arch=$(uname -m) ;; esac
if [ "$upload" = 1 ] && [ -n "${GITHUB_REF_TYPE:-}" ] && [ "${GITHUB_REF_TYPE}" = tag ] \
   && [ "${GITHUB_REF_NAME:-}" != "$tag" ]; then
  echo "tag ${GITHUB_REF_NAME} doesn't match Cargo.toml version $version (expected $tag)" >&2
  exit 1
fi

# 1. Build Fuji.app with the team baked in.
# shellcheck disable=SC2086
FUJI_TEAM_ID="$TEAM_ID" sh tools/bundle.sh ${BUNDLE_ARGS:-}
app="$here/target/release/Fuji.app"

# 2. Sign with the hardened runtime (required for notarization). Nested
#    code first: signing the app seals yama's signature into it.
sign "$app/Contents/MacOS/yama" --identifier com.mizzion-work.yama
# The widget extension: sandboxed, reads the app group Fuji writes.
appex="$app/Contents/PlugIns/FujiWidgets.appex"
[ -d "$appex" ] || { echo "no widget extension in $app" >&2; exit 1; }
sign "$appex" --entitlements "$here/target/widgets/FujiWidgets.entitlements"
sign "$app" --entitlements "$here/target/widgets/Fuji.entitlements"
codesign --verify --deep --strict --verbose=2 "$app"
signed_team=$(codesign -dv --verbose=2 "$app" 2>&1 | sed -n 's/^TeamIdentifier=//p')
[ "$signed_team" = "$TEAM_ID" ] || { echo "signed by team '$signed_team', not $TEAM_ID" >&2; exit 1; }

# 3. Notarize and staple.
dist="$here/dist/$version"
rm -rf "$dist"
mkdir -p "$dist"
ditto -c -k --keepParent "$app" "$dist/notarize.zip"
notarize "$dist/notarize.zip"
rm "$dist/notarize.zip"
xcrun stapler staple "$app"
xcrun stapler validate "$app"
spctl --assess --type execute --verbose "$app"

# 4. The updater's zip and checksum.
zip="Fuji-$version-macos-$arch.zip"
ditto -c -k --keepParent "$app" "$dist/$zip"
(cd "$dist" && shasum -a 256 "$zip" > "$zip.sha256")

# 5. A disk image for installing by hand.
stage=$(mktemp -d)
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
dmg="$dist/Fuji-$version.dmg"
hdiutil create -volname Fuji -srcfolder "$stage" -ov -format UDZO "$dmg"
rm -rf "$stage"
sign "$dmg"
notarize "$dmg"
xcrun stapler staple "$dmg"

# 6. yama on its own: the copy from Fuji.app, signed and notarized with it.
#    A bare binary can't be stapled (Gatekeeper checks its ticket online).
tui="$app/Contents/MacOS/yama"
codesign --verify --strict --verbose=2 "$tui"
tui_team=$(codesign -dv --verbose=2 "$tui" 2>&1 | sed -n 's/^TeamIdentifier=//p')
[ "$tui_team" = "$TEAM_ID" ] || { echo "yama signed by team '$tui_team', not $TEAM_ID" >&2; exit 1; }
tui_tar="yama-$version-macos-$arch.tar.gz"
COPYFILE_DISABLE=1 tar -C "$(dirname "$tui")" -czf "$dist/$tui_tar" yama
(cd "$dist" && shasum -a 256 "$tui_tar" > "$tui_tar.sha256")

echo "built $dist:"
ls -l "$dist"

# 7. GitHub Release.
if [ "$upload" = 1 ]; then
  set -- "$tag" "$dist/$zip" "$dist/$zip.sha256" "$dmg" "$dist/$tui_tar" "$dist/$tui_tar.sha256" \
    --title "Fuji $version" --generate-notes --target "$(git rev-parse HEAD)"
  if [ "$prerelease" = 1 ]; then
    set -- "$@" --prerelease
  fi
  gh release create "$@"
  echo "released $tag"
fi
