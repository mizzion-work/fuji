#!/bin/sh
# Points the package manifests at a release: the Homebrew cask (Casks/fuji.rb),
# the winget manifests (packaging/winget) and the AUR package
# (packaging/aur/fuji-bin: PKGBUILD + .SRCINFO).
#
#   sh tools/update-packaging.sh 1.3.0            # reads the .sha256 files of release v1.3.0
#   sh tools/update-packaging.sh 1.3.0 dist/1.3.0 # reads them from a folder instead
#
# The release workflow runs it after publishing a stable release and commits
# the result to main. Pre-releases (a version with "-") are refused: package
# managers only get stable versions.
set -eu

version=${1:?usage: sh tools/update-packaging.sh <version> [folder with .sha256 files]}
dir=${2:-}
case "$version" in
  *-*) echo "$version is a pre-release: package manifests only track stable releases" >&2; exit 1 ;;
  *[!0-9.]*|'') echo "not a version: $version" >&2; exit 1 ;;
esac

root=$(cd "$(dirname "$0")/.." && pwd)
base="https://github.com/mizzion-work/fuji/releases/download/v$version"

# sha <file name>: the SHA-256 from <file name>.sha256 (lower case).
sha() {
  if [ -n "$dir" ]; then
    line=$(cat "$dir/$1.sha256")
  else
    line=$(curl -fsSL "$base/$1.sha256")
  fi
  hash=$(printf '%s\n' "$line" | awk 'NR == 1 { print tolower($1) }')
  if printf '%s\n' "$hash" | grep -Eq '^[0-9a-f]{64}$'; then
    printf '%s\n' "$hash"
    return
  fi
  echo "no SHA-256 in $1.sha256" >&2
  exit 1
}

mac=$(sha "Fuji-$version-macos-arm64.zip")
win=$(sha "Fuji-$version-windows-x86_64-setup.exe")
linux=$(sha "Fuji-$version-linux-x86_64.tar.gz")
win_upper=$(printf '%s' "$win" | tr 'a-f' 'A-F')

# edit <file> <sed script>: in-place sed that works with GNU and BSD sed.
edit() {
  sed "$2" "$1" > "$1.tmp" && mv "$1.tmp" "$1"
}

edit "$root/Casks/fuji.rb" "
  s/^  version \".*\"/  version \"$version\"/
  s/^  sha256 \".*\"/  sha256 \"$mac\"/"

w="$root/packaging/winget"
for f in "$w"/mizzion-work.Fuji.yaml "$w"/mizzion-work.Fuji.installer.yaml "$w"/mizzion-work.Fuji.locale.en-US.yaml; do
  edit "$f" "s/^PackageVersion: .*/PackageVersion: $version/"
done
edit "$w/mizzion-work.Fuji.installer.yaml" "
  s#^    InstallerUrl: .*#    InstallerUrl: $base/Fuji-$version-windows-x86_64-setup.exe#
  s/^    InstallerSha256: .*/    InstallerSha256: $win_upper/"
edit "$w/mizzion-work.Fuji.locale.en-US.yaml" \
  "s#^ReleaseNotesUrl: .*#ReleaseNotesUrl: https://github.com/mizzion-work/fuji/releases/tag/v$version#"

a="$root/packaging/aur/fuji-bin"
edit "$a/PKGBUILD" "
  s/^pkgver=.*/pkgver=$version/
  s/^pkgrel=.*/pkgrel=1/
  s/^sha256sums=.*/sha256sums=('$linux')/"
edit "$a/.SRCINFO" "
  s/^	pkgver = .*/	pkgver = $version/
  s/^	pkgrel = .*/	pkgrel = 1/
  s#^	source = .*#	source = fuji-bin-$version.tar.gz::$base/Fuji-$version-linux-x86_64.tar.gz#
  s/^	sha256sums = .*/	sha256sums = $linux/"

# yama: the terminal app, called fuji-tui up to 1.2. Releases after 1.2 ship
# yama, plus fuji-tui under its old name for one more release, so the
# manifests list both. Only adds what's missing, so running it again changes
# nothing. (Drop the fuji-tui lines once a release no longer ships it.)
# before <file> <pattern> <line>: unless <line> is in <file>, puts it before
# the first line matching <pattern>.
before() {
  grep -qxF "$3" "$1" && return 0
  awk -v pat="$2" -v add="$3" '!done && $0 ~ pat { print add; done = 1 } { print }' "$1" > "$1.tmp"
  mv "$1.tmp" "$1"
  grep -qxF "$3" "$1" || { echo "couldn't add yama to $1" >&2; exit 1; }
}
cask="$root/Casks/fuji.rb"
before "$cask" '^  binary .*/MacOS/fuji-tui"$' '  binary "#{appdir}/Fuji.app/Contents/MacOS/yama"'
edit "$cask" 's/`fuji-tui` is the terminal app\.$/`yama` is the terminal app (old name `fuji-tui`)./'
before "$a/PKGBUILD" 'install -Dm755 fuji-tui ' '  install -Dm755 yama "$pkgdir/usr/bin/yama"'
edit "$a/PKGBUILD" "
  s/^provides=(\"\$_pkgname\" 'fuji-tui')\$/provides=(\"\$_pkgname\" 'yama' 'fuji-tui')/
  s/^conflicts=(\"\$_pkgname\" 'fuji-tui')\$/conflicts=(\"\$_pkgname\" 'yama' 'fuji-tui')/"
before "$a/.SRCINFO" '^	provides = fuji-tui$' '	provides = yama'
before "$a/.SRCINFO" '^	conflicts = fuji-tui$' '	conflicts = yama'
before "$w/mizzion-work.Fuji.installer.yaml" '^  - fuji-tui$' '  - yama'
edit "$w/mizzion-work.Fuji.installer.yaml" 's/^  # fuji-tui on PATH/  # yama (and fuji-tui, its old name) on PATH/'
edit "$w/mizzion-work.Fuji.locale.en-US.yaml" 's/It also ships fuji-tui, the same client in the terminal\./It also ships yama, the same client in the terminal./'

echo "packaging now points at Fuji $version"
