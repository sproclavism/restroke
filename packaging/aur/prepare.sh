#!/usr/bin/env bash
# Writes the AUR package for a release into <dir>: PKGBUILD (with pkgver,
# pkgrel and the source checksum filled in) and .SRCINFO. Used by the AUR
# workflow, and by hand to test a release locally.
# Usage: packaging/aur/prepare.sh <version> <dir> [pkgrel]   (version: 0.1.1 or v0.1.1)
set -euo pipefail

version="${1#v}"
dir="$2"
pkgrel="${3:-1}"
if [[ ! $version =~ ^[0-9]+(\.[0-9]+)*$ ]]; then
    echo "Invalid version for pkgver: $version (expected e.g. 0.1.1)" >&2
    exit 1
fi
template="$(cd "$(dirname "$0")" && pwd)/PKGBUILD"

mkdir -p "$dir"
sed -e "s/^pkgver=.*/pkgver=$version/" -e "s/^pkgrel=.*/pkgrel=$pkgrel/" \
    "$template" > "$dir/PKGBUILD"
grep -qx "pkgver=$version" "$dir/PKGBUILD"
grep -qx "pkgrel=$pkgrel" "$dir/PKGBUILD"

cd "$dir"
updpkgsums                          # downloads the source tarball and pins its sha256
makepkg --printsrcinfo > .SRCINFO
echo "$dir: restroke $version-$pkgrel"
