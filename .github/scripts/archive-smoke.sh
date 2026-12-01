#!/bin/sh
#
# Unpacks a release archive of Suds and runs its program without the runner's
# environment: it must state the version and print its help. With `desktop`,
# the archive must hold an executable desktop application too.
#
# Usage: archive-smoke.sh <archive> <version> [desktop]
# Exit status: 0 when the command runs, 1 when it does not, 2 for misuse.

set -eu

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ] || { [ "$#" -eq 3 ] && [ "$3" != desktop ]; }; then
    echo "usage: archive-smoke.sh <archive> <version> [desktop]" >&2
    exit 2
fi

archive="$1"
version="$2"
desktop="${3:-}"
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
if [ "$desktop" = desktop ] && { [ ! -f "$unpacked/bin/suds-desktop" ] || [ ! -x "$unpacked/bin/suds-desktop" ]; }; then
    echo "archive-smoke.sh: $archive holds no executable desktop application at bin/suds-desktop" >&2
    exit 1
fi
echo "$archive unpacks, and its command runs on $(uname -sm)"
