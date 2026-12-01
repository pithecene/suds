#!/bin/sh
#
# Runs the command that a release archive of Suds packs, as a person who
# downloads it runs it: unpacked into an empty directory, without the runner's
# environment, from an empty home. The program must state the release's
# version and print its help. A Linux archive must also hold the desktop
# application as an executable file.
#
# Usage: archive-smoke.sh <archive> <version>
# Exit status: 0 when the command runs, 1 when it does not, 2 for misuse.

set -eu

if [ "$#" -ne 2 ]; then
    echo "usage: archive-smoke.sh <archive> <version>" >&2
    exit 2
fi

archive="$1"
version="$2"
unpacked="$(mktemp -d)"
home="$(mktemp -d)"
tar -xzf "$archive" -C "$unpacked"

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
if [ "$(uname -s)" = Linux ] && { [ ! -f "$unpacked/bin/suds-desktop" ] || [ ! -x "$unpacked/bin/suds-desktop" ]; }; then
    echo "archive-smoke.sh: $archive holds no executable desktop application at bin/suds-desktop" >&2
    exit 1
fi
echo "$archive unpacks, and its command runs on $(uname -sm)"
