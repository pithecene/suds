#!/bin/sh
#
# Writes the release notes that `bosun release` wrote into an annotated tag.
# The release workflow checks this output and publishes the same output, so
# the published notes are the checked notes.
#
# Usage: release-notes.sh <tag> <output-file>
# Exit status: 0 when written, 1 for a tag with no message, 2 for misuse.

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

# An annotated tag with an empty message still holds no notes.
if [ ! -s "${output}" ]; then
    echo "release-notes.sh: ${tag} holds an empty message" >&2
    exit 1
fi
