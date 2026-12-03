#!/bin/sh
#
# Checks that a correction of a release's notes only removes the References
# section: the heading, each bare `- pithecene/suds#N` beneath it, and the
# blank lines up to the `**Full Changelog**:` line leave, and every other
# line stays.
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
    NR == FNR {
        # The section runs from its heading to the line before the Full Changelog line.
        if (!section && !closed && $0 == "## References") { section = 1; next }
        if (section && substr($0, 1, 19) == "**Full Changelog**:") { section = 0; closed = 1 }
        if (section) {
            if ($0 != "" && $0 !~ /^- pithecene\/suds#[0-9]+$/) {
                printf "check-correction.sh: the References section of the tag holds more than references: %s\n", $0
                failed = 1
            }
            next
        }
        expected[++expected_lines] = $0
        next
    }
    {
        corrected_lines = FNR
        # Awk compares two lines that read as numbers by their values, so each side becomes a string first.
        if (FNR <= expected_lines && ("" $0) == ("" expected[FNR])) next
        printf "check-correction.sh: line %d changes more than the removal of the References section: %s\n", FNR, $0
        failed = 1
    }
    END {
        if (section) {
            print "check-correction.sh: the References section of the tag ends at no Full Changelog line"
            failed = 1
        }
        if (corrected_lines != expected_lines) {
            printf "check-correction.sh: the correction holds %d lines, and the notes of the tag hold %d without their References section\n", corrected_lines, expected_lines
            failed = 1
        }
        exit failed
    }
' "${tagged}" "${correction}" >&2
