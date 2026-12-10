#!/bin/sh
#
# Unpacks a release archive of Suds and runs its program without the runner's
# environment. With `desktop` it checks the desktop application too, and with
# `app` it checks Suds.app and its installer against the release's commit.
#
# Usage: archive-smoke.sh <archive> <version> [desktop | app <commit>]
# Exit status: 0 when the command runs, 1 when it does not, 2 for misuse.

set -eu

usage() {
    echo "usage: archive-smoke.sh <archive> <version> [desktop | app <commit>]" >&2
    exit 2
}

case "$#:${3:-}" in
2:) ;;
3:desktop) ;;
4:app) ;;
*) usage ;;
esac

archive="$1"
version="$2"
part="${3:-}"
expected="${4:-}"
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

# A native program of the archive runs on Apple silicon from macOS 14, and it loads only the system's
# libraries: any other would need a checkout, a toolchain, or another installation.
native() {
    if [ ! -f "$1" ] || [ ! -x "$1" ]; then
        echo "archive-smoke.sh: $archive holds no executable file at ${1#"$unpacked"/}" >&2
        exit 1
    fi
    if [ "$(lipo -archs "$1")" != arm64 ]; then
        echo "archive-smoke.sh: ${1#"$unpacked"/} holds $(lipo -archs "$1"), not arm64 alone" >&2
        exit 1
    fi
    least="$(otool -l "$1" | awk '$1 == "cmd" { build = ($2 == "LC_BUILD_VERSION") } build && $1 == "minos" { print $2; exit }')"
    if [ "$least" != 14.0 ]; then
        echo "archive-smoke.sh: ${1#"$unpacked"/} runs from macOS $least, not 14.0" >&2
        exit 1
    fi
    foreign="$(otool -L "$1" | awk 'NR > 1 && $1 !~ "^/usr/lib/" && $1 !~ "^/System/Library/" { print $1 }')"
    if [ -n "$foreign" ]; then
        echo "archive-smoke.sh: ${1#"$unpacked"/} loads libraries outside the system: $foreign" >&2
        exit 1
    fi
}

if [ "$part" = app ]; then
    app="$unpacked/share/suds/macos/Suds.app"
    installer="$unpacked/share/suds/macos/install"
    if [ ! -f "$app/Contents/Resources/Suds.icns" ]; then
        echo "archive-smoke.sh: $archive holds no Suds.app with its icon at share/suds/macos" >&2
        exit 1
    fi
    native "$app/Contents/MacOS/Suds"
    native "$installer"
    for pair in CFBundleIdentifier=sh.pithecene.suds CFBundleExecutable=Suds CFBundleIconFile=Suds \
        CFBundleShortVersionString="$version" CFBundleVersion="$version" LSMinimumSystemVersion=14.0; do
        key="${pair%%=*}"
        stated="$(plutil -extract "$key" raw -o - "$app/Contents/Info.plist")"
        if [ "$stated" != "${pair#*=}" ]; then
            echo "archive-smoke.sh: Suds.app states $key '$stated', not '${pair#*=}'" >&2
            exit 1
        fi
    done
    # The command and the window state the commit that the caller names, which the archive cannot vouch for itself.
    commit="$(env -i HOME="$home" PATH=/usr/bin:/bin "$unpacked/bin/suds" --version | sed -n 's/^Commit \([^,]*\).*/\1/p')"
    # The build states 12 characters of its commit, and a shorter text could match by chance.
    case "$expected" in
    "$commit"*) ;;
    *) commit="" ;;
    esac
    if [ "${#commit}" -lt 12 ]; then
        echo "archive-smoke.sh: the archive's program states no commit of 12 or more characters that begins $expected" >&2
        exit 1
    fi
    if ! grep -q -a -F "$commit" "$app/Contents/MacOS/Suds"; then
        echo "archive-smoke.sh: Suds.app does not state the commit '$commit'" >&2
        exit 1
    fi
    codesign --verify --strict "$app"
    # The archive's installer copies the app to a path with spaces and verifies its seal there, and a second
    # install leaves that copy. The run replaces and removes nothing, so it reaches no Trash.
    apps="$scratch/apps place"
    env -i HOME="$home" PATH=/usr/bin:/bin "$installer" "$apps" > /dev/null
    codesign --verify --strict "$apps/Suds.app"
    if env -i HOME="$home" PATH=/usr/bin:/bin "$installer" "$apps" 2> /dev/null; then
        echo "archive-smoke.sh: the archive's installer replaced an installed app without --replace" >&2
        exit 1
    fi
fi
echo "$archive unpacks, and its command runs on $(uname -sm)"
