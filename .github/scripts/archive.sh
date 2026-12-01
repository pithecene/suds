#!/bin/sh
#
# Builds the archive of one platform's release of Suds, as the release and its
# rehearsal pack it: the command-line program, the license and the readme, and
# on Linux the desktop application with its installer, desktop entry, and icon.
# The program must state the version, so a manifest that names another version
# fails before anything packs. The archive and its SHA-256 land in the output
# directory.
#
# Usage: archive.sh <version> <platform> <output-directory>
# Exit status: 0 when packed, 1 for a failed build or another version, 2 for misuse.

set -eu

if [ "$#" -ne 3 ]; then
    echo "usage: archive.sh <version> <platform> <output-directory>" >&2
    exit 2
fi

version="$1"
platform="$2"
output="$3"

cargo build --release --locked --package suds
# The program states the version of its manifest, which the release must name.
stated="$(target/release/suds -V)"
if [ "$stated" != "suds $version" ]; then
    echo "archive.sh: the program states '$stated', and the release names $version" >&2
    exit 1
fi

root="$(mktemp -d)"
mkdir -p "$root/bin" "$output"
cp target/release/suds "$root/bin/suds"
cp LICENSE README.md "$root/"
# The desktop application runs on Linux. The archive holds its installer with
# the desktop entry and the icon that it places.
if [ "$(uname -s)" = Linux ]; then
    cargo build --release --locked --package suds-desktop
    cp target/release/suds-desktop "$root/bin/suds-desktop"
    mkdir -p "$root/share/suds/desktop/assets"
    cp apps/desktop/install.sh "$root/share/suds/desktop/"
    cp apps/desktop/assets/suds.desktop apps/desktop/assets/suds.svg "$root/share/suds/desktop/assets/"
fi

name="suds-$version-$platform.tar.gz"
tar -czf "$output/$name" -C "$root" .
# GNU systems ship sha256sum, and macOS ships shasum.
cd "$output"
if command -v sha256sum > /dev/null; then sha256sum "$name"; else shasum -a 256 "$name"; fi > "$name.sha256"
