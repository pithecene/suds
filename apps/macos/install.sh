#!/bin/sh
#
# Copies Suds.app into a directory that a person names, such as ~/Applications, or moves it
# from there to the Trash. Without an app, the script installs the one beside it in the
# release archive. The script touches no setting, journal, registry, reading, or schedule.
#
# Usage: install.sh [--replace] <directory> [app]
#        install.sh --remove <directory>
# Exit status: 0 when done, 1 for a refusal or a failed step, 2 for misuse.

set -eu

usage() {
    echo "usage: install.sh [--replace] <directory> [app]" >&2
    echo "       install.sh --remove <directory>" >&2
    exit 2
}

mode=install
case "${1:-}" in
--replace) mode=replace; shift ;;
--remove) mode=remove; shift ;;
esac
if [ "$#" -lt 1 ] || [ "$#" -gt 2 ] || { [ "$mode" = remove ] && [ "$#" -ne 1 ]; }; then
    usage
fi
here=$(dirname "$0")
directory="$1"
source="${2:-$here/Suds.app}"
target="$directory/Suds.app"

identifier_of() {
    plutil -extract CFBundleIdentifier raw -o - "$1/Contents/Info.plist" 2> /dev/null || true
}

version_of() {
    plutil -extract CFBundleShortVersionString raw -o - "$1/Contents/Info.plist" 2> /dev/null || true
}

# A replaced or removed bundle goes to the Trash, so a person can take it back.
to_trash() {
    if [ ! -x /usr/bin/trash ]; then
        echo "install.sh: this macOS has no /usr/bin/trash. Move $1 to the Trash, then run the script again." >&2
        exit 1
    fi
    /usr/bin/trash "$1"
}

# The script acts on a Suds bundle alone, and it follows no symbolic link.
if [ -L "$target" ]; then
    echo "install.sh: $target is a symbolic link, and the script follows none" >&2
    exit 1
fi
if [ -e "$target" ] && [ "$(identifier_of "$target")" != sh.pithecene.suds ]; then
    echo "install.sh: $target is not Suds, and the script leaves it" >&2
    exit 1
fi

if [ "$mode" = remove ]; then
    if [ ! -e "$target" ]; then
        echo "install.sh: $directory holds no Suds.app" >&2
        exit 1
    fi
    to_trash "$target"
    echo "moved $target to the Trash"
    exit 0
fi

if [ "$(identifier_of "$source")" != sh.pithecene.suds ]; then
    echo "install.sh: $source is not Suds. Name the app to install." >&2
    exit 1
fi
if [ -e "$target" ] && [ "$mode" != replace ]; then
    echo "install.sh: $target holds Suds $(version_of "$target"). Pass --replace to move it to the Trash and install $(version_of "$source")." >&2
    exit 1
fi

# The copy completes under a hidden name first, so a failed copy leaves the installed app whole.
mkdir -p "$directory"
staged="$directory/.Suds.app.installing"
if [ -e "$staged" ] || [ -L "$staged" ]; then
    echo "install.sh: $staged remains from an earlier run. Remove it, then run the script again." >&2
    exit 1
fi
ditto "$source" "$staged"
if [ -e "$target" ]; then
    to_trash "$target"
fi
mv "$staged" "$target"
echo "installed Suds $(version_of "$target") at $target"
