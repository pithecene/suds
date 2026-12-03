#!/bin/sh
#
# Tests check-correction.sh against notes of its own: a correction that only
# removes the References section passes, and each other change fails.
#
# Usage: check-correction-test.sh
# Exit status: 0 when every case holds, 1 otherwise.

set -eu

script="$(dirname "$0")/check-correction.sh"
directory="$(mktemp -d)"
trap 'rm -rf "${directory}"' EXIT

# Writes the notes without a References section to the file that `$1` names.
plain() {
    cat > "${directory}/$1.md" <<'NOTES'
**A Release**

## Summary
Suds trims 001 caches.

**Full Changelog**: https://github.com/pithecene/suds/compare/v0.1.11...v0.1.12
NOTES
}

# Writes the tag's notes to the file `tagged`. Their References section holds
# two references, and then the line that `$1` names.
tag() {
    plain tagged
    awk -v extra="$1" '
        FNR == 6 {
            print "## References"
            print "- pithecene/suds#185"
            print "- pithecene/suds#187"
            if (extra != "") print extra
            print ""
        }
        { print }
    ' "${directory}/tagged.md" > "${directory}/changed.md"
    mv "${directory}/changed.md" "${directory}/tagged.md"
}

# Sed cannot write the file that it reads, so the changed text passes through a file of its own.
change() {
    sed "$2" "${directory}/$1.md" > "${directory}/changed.md"
    mv "${directory}/changed.md" "${directory}/$1.md"
}

failures=0

# Runs the check, and counts a failure where its outcome differs from `expected`.
expect() {
    expected="$1"
    name="$2"
    if sh "${script}" "${directory}/tagged.md" "${directory}/correction.md" 2> /dev/null; then
        outcome=pass
    else
        outcome=fail
    fi
    if [ "${outcome}" != "${expected}" ]; then
        echo "check-correction-test.sh: ${name}: expected ${expected}, got ${outcome}" >&2
        failures=$((failures + 1))
    fi
}

tag ""
plain correction
expect pass "the References section removed"

cp "${directory}/tagged.md" "${directory}/correction.md"
expect fail "the References section kept"

plain correction
change correction '5s|^$|- [#185](https://github.com/pithecene/suds/pull/185): record each run|'
expect fail "a linked reference in place of a blank line"

plain correction
change correction '5d'
expect fail "the blank line before the Full Changelog line removed"

plain correction
printf '%s\n' "- pithecene/suds#194" >> "${directory}/correction.md"
expect fail "a further line"

plain correction
change correction 's/001 caches/1 caches/'
expect fail "a changed line outside References"

# Both sides hold the same carriage return, so the lines agree and the rule against the character alone refuses.
tag ""
change tagged "s/^## Summary\$/## Summary$(printf '\r')## Upgrade Notes/"
plain correction
change correction "s/^## Summary\$/## Summary$(printf '\r')## Upgrade Notes/"
expect fail "a carriage return"

tag "- The archive of this release"
plain correction
expect fail "a References section that holds more than references"

# The lookalike line would end the section early, and the correction keeps every line from it on.
tag "**Full Changelog**: pending"
plain correction
change correction '5s|^$|\
**Full Changelog**: pending\
|'
expect fail "a line inside References that opens as the footer does"

tag ""
change tagged '$d'
plain correction
change correction '$d'
expect fail "notes that end at no Full Changelog line"

tag ""
change tagged 's/^Suds trims 001 caches.$/001/'
plain correction
change correction 's/^Suds trims 001 caches.$/1/'
expect fail "a line that reads as the same number"

plain tagged
plain correction
expect fail "notes without a References section"

tag "## References"
cp "${directory}/tagged.md" "${directory}/correction.md"
change correction '9,10d'
expect fail "a second References section, which alone leaves"

tag ""
change tagged 's|pithecene/suds/compare|pithecene/bosun/compare|'
plain correction
change correction 's|pithecene/suds/compare|pithecene/bosun/compare|'
expect fail "a footer that links another repository"

tag ""
change tagged 's|compare/v0.1.11...v0.1.12$|commits/v0.1.0|'
plain correction
change correction 's|compare/v0.1.11...v0.1.12$|commits/v0.1.0|'
expect pass "the footer of a first release"

tag ""
printf ' \t\n' >> "${directory}/tagged.md"
plain correction
printf ' \t\n' >> "${directory}/correction.md"
expect pass "a line of spaces after the footer, which stays"

plain correction
printf '\n' >> "${directory}/correction.md"
expect fail "a line of spaces after the footer, which the correction empties"

if [ "${failures}" -ne 0 ]; then
    exit 1
fi
echo "check-correction-test.sh: every case holds"
