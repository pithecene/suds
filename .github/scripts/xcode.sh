#!/bin/sh
#
# Selects Xcode 26.6 for the later steps of a macOS job. That release fixes the SDK and the
# Swift compiler together, so a new runner image changes neither, and the script fails on an
# Xcode that holds another SDK, or with `compiler`, another compiler.
#
# Usage: xcode.sh [compiler]
# Exit status: 0 when selected, 1 for another SDK or compiler, 2 for misuse.

set -eu

if [ "$#" -gt 1 ] || { [ "$#" -eq 1 ] && [ "$1" != compiler ]; }; then
    echo "usage: xcode.sh [compiler]" >&2
    exit 2
fi

DEVELOPER_DIR=/Applications/Xcode_26.6.app/Contents/Developer
export DEVELOPER_DIR
echo "DEVELOPER_DIR=$DEVELOPER_DIR" >> "$GITHUB_ENV"
xcodebuild -version
sdk="$(xcrun --show-sdk-version)"
if [ "$sdk" != 26.5 ]; then
    echo "xcode.sh: Xcode 26.6 holds the SDK $sdk, not 26.5" >&2
    exit 1
fi
if [ "${1:-}" = compiler ]; then
    swift --version
    swift --version 2>&1 | grep -F 'Swift version 6.3.3 ' > /dev/null
fi
