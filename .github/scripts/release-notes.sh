#!/bin/sh
#
# Writes the release notes that the message of an annotated tag holds.
#
# `bosun release X.Y.Z --notes notes.md` writes the notes into the tag's
# message. The release workflow checks the notes with this script's output
# before it builds anything, and publishes the same output as the release's
# body, so the checked text and the published text are one text.
#
# Usage: release-notes.sh <tag> <output-file>
#
# Exit status: 0 when the notes are written, 1 when the tag is missing or
# holds no message, and 2 for a usage error.

set -eu

if [ "$#" -ne 2 ]; then
    echo "usage: release-notes.sh <tag> <output-file>" >&2
    exit 2
fi

tag="$1"
output="$2"

# A lightweight tag holds no message, so it holds no notes.
if [ "$(git cat-file -t "refs/tags/${tag}" 2>/dev/null)" != "tag" ]; then
    echo "release-notes.sh: ${tag} is not an annotated tag" >&2
    exit 1
fi

# The contents field keeps every line break of the message. A signed tag
# appends its signature, so the notes end where the signature begins, and the
# trailing blank lines go.
git for-each-ref --format='%(contents)' "refs/tags/${tag}" |
    awk '
        /^-----BEGIN [A-Z ]*SIGNATURE-----$/ { exit }
        { lines[count++] = $0 }
        END {
            while (count > 0 && lines[count - 1] == "") count--
            for (i = 0; i < count; i++) print lines[i]
        }
    ' > "${output}"
