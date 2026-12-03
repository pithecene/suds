#!/bin/sh
#
# Checks that a correction of a release's notes only removes the References
# section: the heading, each bare `- pithecene/suds#N` beneath it, and the
# blank lines up to the Full Changelog line that ends the notes leave, and
# every other line stays. Notes without a References section take no
# correction.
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
    function fail(message) {
        print "check-correction.sh: " message
        failed = 1
    }
    FILENAME == ARGV[1] { tagged[++tagged_lines] = $0; next }
    { corrected[++corrected_lines] = $0 }
    END {
        # The section ends at the footer alone, which is the last line of the notes. An earlier line of the same
        # opening would otherwise end the section early and keep the lines after it.
        footer = tagged_lines
        while (footer > 0 && tagged[footer] == "") footer--
        release = "v[0-9]+\\.[0-9]+\\.[0-9]+"
        link = "https://github\\.com/pithecene/suds/(compare/" release "\\.\\.\\." release "|commits/" release ")"
        if (footer == 0 || tagged[footer] !~ ("^\\*\\*Full Changelog\\*\\*: " link "$")) {
            fail("the notes of the tag end at no Full Changelog line")
            exit 1
        }
        for (i = 1; i < footer; i++) {
            if (tagged[i] == "## References") { headings++; if (!heading) heading = i }
        }
        if (headings != 1) {
            fail("the notes of the tag hold " headings + 0 " References sections, and a correction removes exactly one")
            exit 1
        }
        for (i = heading + 1; i < footer; i++) {
            if (tagged[i] != "" && tagged[i] !~ /^- pithecene\/suds#[0-9]+$/) {
                fail("the References section of the tag holds more than references: " tagged[i])
            }
        }
        for (i = 1; i <= tagged_lines; i++) {
            if (i < heading || i >= footer) expected[++expected_lines] = tagged[i]
        }
        for (i = 1; i <= corrected_lines; i++) {
            # Awk compares two lines that read as numbers by their values, so each side becomes a string first.
            if (i > expected_lines || ("" corrected[i]) != ("" expected[i])) {
                fail("line " i " changes more than the removal of the References section: " corrected[i])
            }
        }
        if (corrected_lines != expected_lines) {
            fail("the correction holds " corrected_lines + 0 " lines, and the notes of the tag hold " expected_lines " without their References section")
        }
        exit failed
    }
' "${tagged}" "${correction}" >&2
