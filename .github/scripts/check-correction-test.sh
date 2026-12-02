#!/bin/sh
#
# Tests check-correction.sh against notes of its own: a correction that only
# links each reference passes, and each other change fails.
#
# Usage: check-correction-test.sh
# Exit status: 0 when every case holds, 1 otherwise.

set -eu

script="$(dirname "$0")/check-correction.sh"
directory="$(mktemp -d)"
trap 'rm -rf "${directory}"' EXIT

cat > "${directory}/tagged.md" <<'NOTES'
**A Release**

## Summary
Suds trims 001 caches.

## References
- pithecene/suds#185
- pithecene/suds#187

**Full Changelog**: https://github.com/pithecene/suds/compare/v0.1.11...v0.1.12
NOTES

linked='- [#185](https://github.com/pithecene/suds/pull/185): record each run'
second='- [#187](https://github.com/pithecene/suds/pull/187): order the runs'
failures=0

# Writes the tag's notes with line 7 and line 8 replaced, and with the text
# that `after` names appended after line 8, to the file `correction`.
write() {
    awk -v seventh="$1" -v eighth="$2" -v after="$3" '
        FNR == 7 { print seventh; next }
        FNR == 8 { print eighth; if (after != "") print after; next }
        { print }
    ' "${directory}/tagged.md" > "${directory}/correction.md"
}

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

write "${linked}" "${second}" ""
expect pass "linked references"

write "- pithecene/suds#185" "${second}" ""
expect pass "one reference left bare"

write "- [#185](https://github.com/pithecene/suds/pull/187): record each run" "${second}" ""
expect fail "a link to another pull request"

write "${linked}" "${second}" "## References"
expect fail "a further line"

write "${linked}" "- [#187](https://github.com/pithecene/suds/pull/187): 	order" ""
expect fail "a description that begins with a tab"

write "${linked}" "- [#187](https://github.com/pithecene/suds/pull/187): $(printf '\342\200\257')order" ""
expect fail "a description that begins with a narrow no-break space"

write "${linked}" "- [#187](https://github.com/pithecene/suds/pull/187): " ""
expect fail "an empty description"

write "${linked}" "${second}$(printf '\r')## Upgrade Notes" ""
expect fail "a carriage return"

write "${linked}" "${second}" ""
sed 's/001 caches/1 caches/' "${directory}/correction.md" > "${directory}/changed.md"
mv "${directory}/changed.md" "${directory}/correction.md"
expect fail "a changed line outside References"

sed 's/^Suds trims 001 caches.$/001/' "${directory}/tagged.md" > "${directory}/numeric.md"
mv "${directory}/numeric.md" "${directory}/tagged.md"
write "${linked}" "${second}" ""
sed 's/^001$/1/' "${directory}/correction.md" > "${directory}/changed.md"
mv "${directory}/changed.md" "${directory}/correction.md"
expect fail "a line that reads as the same number"

if [ "${failures}" -ne 0 ]; then
    exit 1
fi
echo "check-correction-test.sh: every case holds"
