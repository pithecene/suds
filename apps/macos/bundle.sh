#!/bin/sh
#
# Assembles Suds.app from the macOS window's release executable: the executable, its
# Info.plist, the icon that the Linux window's SVG draws, and an ad-hoc signature.
#
# Usage: bundle.sh <version> <executable> <output-directory>
# Exit status: 0 when assembled, 1 for a failed step or an existing bundle, 2 for misuse.

set -eu

if [ "$#" -ne 3 ]; then
    echo "usage: bundle.sh <version> <executable> <output-directory>" >&2
    exit 2
fi

version="$1"
executable="$2"
output="$3"
here=$(dirname "$0")

# The version enters the Info.plist through sed, so it holds digits and dots alone.
if ! expr "X$version" : 'X[0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*$' > /dev/null; then
    echo "bundle.sh: $version is not a version of the form X.Y.Z" >&2
    exit 2
fi
app="$output/Suds.app"
if [ -e "$app" ] || [ -L "$app" ]; then
    echo "bundle.sh: $app exists, and the script replaces no bundle" >&2
    exit 1
fi

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
swiftc -O "$here/bundle/icon.swift" -o "$scratch/icon"
mkdir "$scratch/Suds.iconset"
"$scratch/icon" "$here/../desktop/assets/suds.svg" "$scratch/Suds.iconset"
iconutil --convert icns --output "$scratch/Suds.icns" "$scratch/Suds.iconset"

mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$executable" "$app/Contents/MacOS/Suds"
cp "$scratch/Suds.icns" "$app/Contents/Resources/Suds.icns"
sed "s/@VERSION@/$version/g" "$here/bundle/Info.plist" > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
# The project holds no signing identity. An ad-hoc signature seals the Info.plist and the
# icon with the executable, and Gatekeeper still refuses the bundle from a download.
codesign --force --sign - --identifier sh.pithecene.suds "$app"
