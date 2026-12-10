#!/bin/sh
#
# Unpacks a release archive of Suds and runs its program without the runner's
# environment. With `desktop` it checks the desktop application too, and with
# `app` it checks Suds.app: its version, its commit, its libraries, and its seal.
#
# Usage: archive-smoke.sh <archive> <version> [desktop | app]
# Exit status: 0 when the command runs, 1 when it does not, 2 for misuse.

set -eu

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ] || { [ "$#" -eq 3 ] && [ "$3" != desktop ] && [ "$3" != app ]; }; then
    echo "usage: archive-smoke.sh <archive> <version> [desktop | app]" >&2
    exit 2
fi

archive="$1"
version="$2"
part="${3:-}"
# The unpacked tree and the empty home go when the script ends.
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
unpacked="$scratch/unpacked"
home="$scratch/home"
mkdir "$unpacked" "$home"
tar -xzf "$archive" -C "$unpacked"

# The archive's root keeps an installation's usual mode, so every account reaches what it unpacks. The name-only
# listing finds the root member by its exact name, and the verbose listing, in the same order, gives its mode.
root_line="$(tar -tzf "$archive" | awk '$0 == "." || $0 == "./" { print NR; exit }')"
root_mode="$(tar -tvzf "$archive" | awk -v line="${root_line:-0}" 'NR == line { print $1; exit }')"
if [ "$root_mode" != drwxr-xr-x ]; then
    echo "archive-smoke.sh: $archive packs its root with the mode $root_mode, not drwxr-xr-x" >&2
    exit 1
fi

# A file without the execute permission installs a command that no person can run.
if [ ! -f "$unpacked/bin/suds" ] || [ ! -x "$unpacked/bin/suds" ]; then
    echo "archive-smoke.sh: $archive holds no executable file at bin/suds" >&2
    exit 1
fi
stated="$(env -i HOME="$home" PATH=/usr/bin:/bin "$unpacked/bin/suds" -V)"
if [ "$stated" != "suds $version" ]; then
    echo "archive-smoke.sh: the archive's program states '$stated', and the release names $version" >&2
    exit 1
fi
env -i HOME="$home" PATH=/usr/bin:/bin "$unpacked/bin/suds" --help > /dev/null
if [ "$part" = desktop ] && { [ ! -f "$unpacked/bin/suds-desktop" ] || [ ! -x "$unpacked/bin/suds-desktop" ]; }; then
    echo "archive-smoke.sh: $archive holds no executable desktop application at bin/suds-desktop" >&2
    exit 1
fi
if [ "$part" = app ]; then
    app="$unpacked/share/suds/macos/Suds.app"
    executable="$app/Contents/MacOS/Suds"
    if [ ! -f "$executable" ] || [ ! -x "$executable" ] || [ ! -f "$app/Contents/Resources/Suds.icns" ] \
        || [ ! -f "$unpacked/share/suds/macos/install.sh" ]; then
        echo "archive-smoke.sh: $archive holds no Suds.app with its executable and its icon, or no install.sh beside it" >&2
        exit 1
    fi
    for pair in CFBundleIdentifier=sh.pithecene.suds CFBundleExecutable=Suds CFBundleIconFile=Suds \
        CFBundleShortVersionString="$version" CFBundleVersion="$version" LSMinimumSystemVersion=14.0; do
        key="${pair%%=*}"
        stated="$(plutil -extract "$key" raw -o - "$app/Contents/Info.plist" 2> /dev/null || true)"
        if [ "$stated" != "${pair#*=}" ]; then
            echo "archive-smoke.sh: Suds.app states $key '$stated', not '${pair#*=}'" >&2
            exit 1
        fi
    done
    if [ "$(lipo -archs "$executable")" != arm64 ]; then
        echo "archive-smoke.sh: Suds.app holds $(lipo -archs "$executable"), not arm64 alone" >&2
        exit 1
    fi
    least="$(otool -l "$executable" | awk '$1 == "cmd" { build = ($2 == "LC_BUILD_VERSION") } build && $1 == "minos" { print $2; exit }')"
    if [ "$least" != 14.0 ]; then
        echo "archive-smoke.sh: Suds.app runs from macOS $least, not 14.0" >&2
        exit 1
    fi
    # A library outside the system's would need a checkout, a toolchain, or another installation.
    foreign="$(otool -L "$executable" | awk 'NR > 1 && $1 !~ "^/usr/lib/" && $1 !~ "^/System/Library/" { print $1 }')"
    if [ -n "$foreign" ]; then
        echo "archive-smoke.sh: Suds.app loads libraries outside the system: $foreign" >&2
        exit 1
    fi
    # The command and the window come from one commit, which each of them states.
    commit="$(env -i HOME="$home" PATH=/usr/bin:/bin "$unpacked/bin/suds" --version | sed -n 's/^Commit \([^,]*\).*/\1/p')"
    if [ -z "$commit" ] || ! grep -q -a -F "$commit" "$executable"; then
        echo "archive-smoke.sh: Suds.app does not state the command's commit '$commit'" >&2
        exit 1
    fi
    moved="$scratch/moved place"
    mkdir "$moved"
    ditto "$app" "$moved/Suds.app"
    codesign --verify --strict "$app"
    codesign --verify --strict "$moved/Suds.app"
fi
echo "$archive unpacks, and its command runs on $(uname -sm)"
