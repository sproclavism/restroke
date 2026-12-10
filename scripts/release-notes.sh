#!/usr/bin/env bash
# Prints the release notes for a version: its section of CHANGELOG.md plus
# installation instructions for the release archive.
set -euo pipefail
cd "$(dirname "$0")/.."
version="$1"
notes="$(awk -v v="$version" '/^## \[/ { p = index($0, "[" v "]") > 0; next } p' CHANGELOG.md)"
if [ -z "${notes//[[:space:]]/}" ]; then
    echo "CHANGELOG.md has no section for $version" >&2
    exit 1
fi
printf '%s\n' "$notes"
cat <<'MD'

## Installing this release

Download `restroke-*-x86_64-linux.tar.gz` below (built on Ubuntu 24.04: needs
glibc 2.39+ and, for the settings window, GTK 4.14+), then:

```sh
tar xzf restroke-*-x86_64-linux.tar.gz && cd restroke-*-linux
./install.sh                # to ~/.local/bin (PREFIX=/usr/local ./install.sh for elsewhere)
restroke doctor             # shows what's still needed (udev rules, ...)
```

See the README for setup, configuration and the settings window.
MD
