#!/usr/bin/env bash
# Builds the release binaries and packs a release archive:
#   dist/restroke-<version>-<arch>-linux.tar.gz (+ .sha256)
# Usage: scripts/package.sh [version]   (default: the version in Cargo.toml)
set -euo pipefail
cd "$(dirname "$0")/.."

version="${1:-$(cargo pkgid | sed 's/.*[#@]//')}"
name="restroke-$version-$(uname -m)-linux"
dir="dist/$name"

cargo build --release --locked --features gui

rm -rf "$dir" "dist/$name.tar.gz" "dist/$name.tar.gz.sha256"
mkdir -p "$dir/bin" "$dir/udev" "$dir/share"
cp target/release/restroke target/release/restroke-gui "$dir/bin/"
cp contrib/70-restroke.rules contrib/71-restroke-touchpad.rules "$dir/udev/"
cp contrib/restroke-gui.desktop contrib/restroke-gui.svg "$dir/share/"
cp README.md CHANGELOG.md packaging/install.sh "$dir/"
for f in LICENSE*; do [ -e "$f" ] && cp "$f" "$dir/"; done
mkdir -p "$dir/easystroke-export"
cp tools/easystroke-export/{export.cpp,Makefile,README.md} "$dir/easystroke-export/"

tar -C dist -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
echo "dist/$name.tar.gz"
