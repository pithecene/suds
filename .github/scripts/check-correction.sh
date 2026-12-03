#!/bin/sh
#
# Checks that a correction of a release's notes only links each reference:
# line for line, a bare `- pithecene/suds#N` may become
# `- [#N](https://github.com/pithecene/suds/pull/N): ` and a description
# that begins with a visible ASCII character, and every other line stays.
#
# Usage: check-correction.sh <tagged-notes> <correction>
# Exit status: 0 when the correction holds, 1 when it changes more, 2 for misuse.

set -eu

if [ "$#" -ne 2 ]; then
    echo "usage: check-correction.sh <tagged-notes> <correction>" >&2
    exit 2
fi

tagged="$1"
correction="$2"

# Markdown also ends a line at a bare carriage return, which awk reads as
# text, so a correction holds none.
if LC_ALL=C grep -q "$(printf '\r')" "${correction}"; then
    echo "check-correction.sh: ${correction} holds a carriage return" >&2
    exit 1
fi

awk '
    NR == FNR { tagged[FNR] = $0; tagged_lines = FNR; next }
    {
        corrected_lines = FNR
        # Awk compares two lines that read as numbers by their values, so each side becomes a string first.
        if (FNR <= tagged_lines && ("" $0) == ("" tagged[FNR])) next
        if (FNR <= tagged_lines && tagged[FNR] ~ /^- pithecene\/suds#[0-9]+$/) {
            number = substr(tagged[FNR], length("- pithecene/suds#") + 1)
            link = "- [#" number "](https://github.com/pithecene/suds/pull/" number "): "
            description = substr($0, length(link) + 1)
            if (substr($0, 1, length(link)) == link && description ~ /^[!-~]/) next
        }
        printf "check-correction.sh: line %d changes more than the form of a reference: %s\n", FNR, $0
        failed = 1
    }
    END {
        if (corrected_lines != tagged_lines) {
            printf "check-correction.sh: the correction holds %d lines, and the notes of the tag hold %d\n", corrected_lines, tagged_lines
            failed = 1
        }
        exit failed
    }
' "${tagged}" "${correction}" >&2
