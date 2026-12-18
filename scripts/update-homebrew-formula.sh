#!/usr/bin/env sh
# Rewrite the `url` and `sha256` lines of a Homebrew formula file in place, and
# optionally the release commit on its `ENV["FERROS_GIT_COMMIT"]` line.
#
# Usage:
#   sh scripts/update-homebrew-formula.sh <formula-path> <url> <sha256> [<commit>]
#
# Exits non-zero if arguments are invalid, if either `url "..."` or `sha256 "..."`
# is missing from the formula, or if <commit> is given and the formula has no
# `ENV["FERROS_GIT_COMMIT"]` line ending in a 40-character commit.

set -eu

if [ "$#" -ne 3 ] && [ "$#" -ne 4 ]; then
    echo "usage: $0 <formula-path> <url> <sha256> [<commit>]" >&2
    exit 2
fi

formula=$1
new_url=$2
new_sha=$3
new_commit=${4:-}

if [ ! -f "$formula" ]; then
    echo "update-homebrew-formula: file not found: $formula" >&2
    exit 1
fi

case $new_url in
    https://*) ;;
    *)
        echo "update-homebrew-formula: url must start with https://: $new_url" >&2
        exit 1
        ;;
esac

# Validate 64 lowercase hex characters for sha256.
if ! printf '%s\n' "$new_sha" | grep -Eq '^[0-9a-f]{64}$'; then
    echo "update-homebrew-formula: invalid sha256: $new_sha" >&2
    exit 1
fi

# Validate a full 40-character lowercase hex commit when one is given.
if [ -n "$new_commit" ] && ! printf '%s\n' "$new_commit" | grep -Eq '^[0-9a-f]{40}$'; then
    echo "update-homebrew-formula: invalid commit: $new_commit" >&2
    exit 1
fi

tmp=$(mktemp "${TMPDIR:-/tmp}/ferros-formula.XXXXXX")
trap 'rm -f -- "$tmp"' EXIT

awk -v url="$new_url" -v sha="$new_sha" -v commit="$new_commit" '
    BEGIN { url_seen = 0; sha_seen = 0; commit_seen = 0 }
    /^  url ".*"$/ {
        print "  url \"" url "\""
        url_seen++
        next
    }
    /^  sha256 "[0-9a-f]+"$/ {
        print "  sha256 \"" sha "\""
        sha_seen++
        next
    }
    commit != "" && /^ +ENV\["FERROS_GIT_COMMIT"\] = .*"[0-9a-f]+"$/ {
        sub(/"[0-9a-f]+"$/, "\"" commit "\"")
        print
        commit_seen++
        next
    }
    { print }
    END {
        if (url_seen != 1 || sha_seen != 1) {
            printf("update-homebrew-formula: expected 1 url and 1 sha256 line, found %d and %d\n", url_seen, sha_seen) > "/dev/stderr"
            exit 1
        }
        if (commit != "" && commit_seen != 1) {
            printf("update-homebrew-formula: expected 1 FERROS_GIT_COMMIT line, found %d\n", commit_seen) > "/dev/stderr"
            exit 1
        }
    }
' "$formula" > "$tmp"

mv -- "$tmp" "$formula"
