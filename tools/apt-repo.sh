#!/bin/sh
# Builds the apt repository that https://gitfuji.dev/apt serves.
#
#   sh tools/apt-repo.sh <version> <dir with Fuji-<version>-linux-<arch>.deb> [out dir]
#
# The out dir (default site/public/apt, which Cloudflare Pages serves) gets only
# the index: dists/stable/{Release,InRelease,Release.gpg}, the Packages files and
# the public key (fuji.gpg, fuji.asc). The .deb files stay in GitHub Releases:
# each Packages entry points at pool/v<version>/<file>, and site/public/_redirects
# sends those paths to the release download, which apt follows.
#
# Signs with APT_SIGNING_KEY: an ASCII-armored private key with no passphrase
# (docs in packaging/README.md). It is imported into a throwaway GNUPGHOME.
set -eu

version=${1:?usage: apt-repo.sh <version> <deb dir> [out dir]}
debs=${2:?usage: apt-repo.sh <version> <deb dir> [out dir]}
root=$(cd "$(dirname "$0")/.." && pwd)
out=${3:-$root/site/public/apt}

case $version in
  *-*) echo "apt-repo.sh: $version is a pre-release; the apt repo only carries stable releases" >&2; exit 1 ;;
  [0-9]*.[0-9]*.[0-9]*) ;;
  *) echo "apt-repo.sh: '$version' doesn't look like a version" >&2; exit 1 ;;
esac
[ -n "${APT_SIGNING_KEY:-}" ] || { echo "apt-repo.sh: APT_SIGNING_KEY isn't set" >&2; exit 1; }

found=0
for deb in "$debs"/Fuji-"$version"-linux-*.deb; do [ -f "$deb" ] && found=1; done
[ $found = 1 ] || { echo "apt-repo.sh: no Fuji-$version-linux-*.deb in $debs" >&2; exit 1; }

gnupg=$(mktemp -d)
trap 'rm -rf "$gnupg"' EXIT
export GNUPGHOME="$gnupg"
chmod 700 "$gnupg"
printf '%s\n' "$APT_SIGNING_KEY" | gpg --batch --quiet --import
fpr=$(gpg --batch --with-colons --list-secret-keys | awk -F: '$1 == "fpr" { print $10; exit }')
[ -n "$fpr" ] || { echo "apt-repo.sh: APT_SIGNING_KEY holds no private key" >&2; exit 1; }

# Start the index over: it only lists this version.
rm -rf "$out/dists"
mkdir -p "$out/dists/stable/main"
archs=
for deb in "$debs"/Fuji-"$version"-linux-*.deb; do
  name=$(basename "$deb")
  arch=$(dpkg-deb -f "$deb" Architecture)
  pkgver=$(dpkg-deb -f "$deb" Version)
  [ "$pkgver" = "$version" ] || { echo "apt-repo.sh: $name says version $pkgver" >&2; exit 1; }
  dir="$out/dists/stable/main/binary-$arch"
  mkdir -p "$dir"
  {
    dpkg-deb -f "$deb"
    echo "Filename: pool/v$version/$name"
    echo "Size: $(wc -c < "$deb" | tr -d ' ')"
    echo "MD5sum: $(md5sum "$deb" | cut -d' ' -f1)"
    echo "SHA1: $(sha1sum "$deb" | cut -d' ' -f1)"
    echo "SHA256: $(sha256sum "$deb" | cut -d' ' -f1)"
    echo
  } >> "$dir/Packages"
  case " $archs " in *" $arch "*) ;; *) archs="${archs:+$archs }$arch" ;; esac
done
for dir in "$out"/dists/stable/main/binary-*; do
  gzip -9n < "$dir/Packages" > "$dir/Packages.gz"
done

release="$out/dists/stable/Release"
{
  echo "Origin: Fuji"
  echo "Label: Fuji"
  echo "Suite: stable"
  echo "Codename: stable"
  echo "Version: $version"
  echo "Date: $(LC_ALL=C date -u '+%a, %d %b %Y %H:%M:%S UTC')"
  echo "Architectures: $archs"
  echo "Components: main"
  echo "Description: Fuji, a Git client (https://gitfuji.dev)"
  echo "SHA256:"
  (cd "$out/dists/stable" && for f in main/binary-*/Packages main/binary-*/Packages.gz; do
    printf ' %s %s %s\n' "$(sha256sum "$f" | cut -d' ' -f1)" "$(wc -c < "$f" | tr -d ' ')" "$f"
  done)
} > "$release"

gpg --batch --yes --local-user "$fpr" --clearsign --output "$out/dists/stable/InRelease" "$release"
gpg --batch --yes --local-user "$fpr" --armor --detach-sign --output "$out/dists/stable/Release.gpg" "$release"
gpg --batch --yes --export "$fpr" > "$out/fuji.gpg"
gpg --batch --yes --armor --export "$fpr" > "$out/fuji.asc"

echo "apt repo in $out now carries Fuji $version ($archs), signed by $fpr"
