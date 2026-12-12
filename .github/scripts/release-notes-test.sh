#!/bin/sh
#
# Tests release-notes.sh against tags of its own: an annotated tag yields its
# notes without the trailing blank lines or a signature, and a tag that holds
# no notes, or a call with the wrong arguments, fails.
#
# Usage: release-notes-test.sh
# Exit status: 0 when every case holds, 1 otherwise.

set -eu

# An exported CDPATH would make cd print the directory, which the path would
# then hold twice.
script="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)/release-notes.sh"
directory="$(mktemp -d)"
trap 'rm -rf "${directory}"' EXIT

# The tags live in a repository of their own, which reads no configuration of
# the person's, so a setting such as tag.gpgSign cannot change a case.
GIT_CONFIG_GLOBAL=/dev/null
GIT_CONFIG_NOSYSTEM=1
GIT_COMMITTER_NAME="Release Notes Test"
GIT_COMMITTER_EMAIL="release-notes-test@example.invalid"
GIT_AUTHOR_NAME="${GIT_COMMITTER_NAME}"
GIT_AUTHOR_EMAIL="${GIT_COMMITTER_EMAIL}"
export GIT_CONFIG_GLOBAL GIT_CONFIG_NOSYSTEM GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL

# An inherited variable such as GIT_DIR would point every command, the
# script's included, at another repository, so none of them survives. The list
# comes from an assignment of its own, so a failed lookup stops the test before
# any write.
variables="$(git rev-parse --local-env-vars)"
for variable in ${variables}; do
    unset "${variable}"
done

# A template directory that the environment names could still bring a
# configuration into the repository, so the repository takes none.
repository="${directory}/repository"
git init -q --template= "${repository}"

# A tag needs an object to name, and the empty tree needs no commit.
tree="$(git -C "${repository}" hash-object -w -t tree /dev/null)"

# Creates the annotated tag `$1` whose message is the file that `$2` names,
# kept byte for byte.
annotate() {
    git -C "${repository}" tag -a --no-sign --cleanup=verbatim -F "$2" "$1" "${tree}"
}

failures=0

# The release workflow reads the script's exit status, so each case holds the
# exact status. The earlier output goes first, so a case passes only on what
# its own run wrote.
expect() {
    expected="$1"
    name="$2"
    shift 2
    rm -f "${directory}/written.md"
    status=0
    (cd "${repository}" && sh "${script}" "$@") 2> /dev/null || status=$?
    if [ "${status}" -ne "${expected}" ]; then
        echo "release-notes-test.sh: ${name}: expected status ${expected}, got ${status}" >&2
        failures=$((failures + 1))
    fi
}

# Counts a failure where the written notes differ from the file that `$2`
# names.
written() {
    name="$1"
    if ! cmp -s "${directory}/written.md" "$2"; then
        echo "release-notes-test.sh: ${name}: the written notes differ" >&2
        failures=$((failures + 1))
    fi
}

cat > "${directory}/notes.md" <<'NOTES'
**A Release**

## Summary
Suds trims 001 caches.

**Full Changelog**: https://github.com/pithecene/suds/compare/v0.1.11...v0.1.12
NOTES

{ cat "${directory}/notes.md"; printf '\n\n'; } > "${directory}/trailing.md"
annotate v0.0.1 "${directory}/trailing.md"
expect 0 "notes with trailing blank lines" v0.0.1 "${directory}/written.md"
written "notes with trailing blank lines" "${directory}/notes.md"

{
    cat "${directory}/notes.md"
    printf '\n'
    printf '%s\n' '-----BEGIN PGP SIGNATURE-----' 'iJEEABYKADkWIQRt' '-----END PGP SIGNATURE-----'
} > "${directory}/signed.md"
annotate v0.0.2 "${directory}/signed.md"
expect 0 "notes that a signature follows" v0.0.2 "${directory}/written.md"
written "notes that a signature follows" "${directory}/notes.md"

: > "${directory}/empty.md"
annotate v0.0.3 "${directory}/empty.md"
expect 1 "an annotated tag with an empty message" v0.0.3 "${directory}/written.md"

printf '\n\n\n' > "${directory}/blank.md"
annotate v0.0.4 "${directory}/blank.md"
expect 1 "an annotated tag whose message holds only blank lines" v0.0.4 "${directory}/written.md"

# A lightweight tag on a commit whose message is not empty would yield that
# message as notes, if the script read any tag.
commit="$(echo "A commit that no release names" | git -C "${repository}" commit-tree "${tree}")"
git -C "${repository}" tag v0.0.5 "${commit}"
expect 1 "a lightweight tag" v0.0.5 "${directory}/written.md"

expect 1 "a tag that does not exist" v9.9.9 "${directory}/written.md"

expect 2 "no arguments"
expect 2 "one argument" v0.0.1
expect 2 "three arguments" v0.0.1 "${directory}/written.md" extra

if [ "${failures}" -ne 0 ]; then
    exit 1
fi
echo "release-notes-test.sh: every case holds"
