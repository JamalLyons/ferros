#!/usr/bin/env sh
# Tests for scripts/update-homebrew-formula.sh.

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_root=$(CDPATH='' cd -- "$script_dir/../.." && pwd -P)
updater="$repo_root/scripts/update-homebrew-formula.sh"
source_formula="$repo_root/packaging/homebrew/ferros.rb"

work=$(mktemp -d "${TMPDIR:-/tmp}/ferros-formula-test.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

# 1. Updates url and sha256 in a copy of packaging/homebrew/ferros.rb without altering other lines.
copy="$work/ferros.rb"
cp -- "$source_formula" "$copy"
new_url="https://github.com/JamalLyons/ferros/archive/refs/tags/0.2.0.tar.gz"
new_sha="aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"

sh "$updater" "$copy" "$new_url" "$new_sha"

grep -qxF "  url \"$new_url\"" "$copy" || fail "url was not updated"
grep -qxF "  sha256 \"$new_sha\"" "$copy" || fail "sha256 was not updated"
grep -qF "ferros clean" "$copy" || fail "caveats were lost"
grep -qxF "        ferros report" "$copy" || fail "ferros report caveat was lost"
grep -qF 'ENV["FERROS_GIT_COMMIT"]' "$copy" || fail "commit line was lost without a commit argument"

# 1b. With a commit, also rewrites the FERROS_GIT_COMMIT line and keeps the HEAD branch.
new_commit="bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
sh "$updater" "$copy" "$new_url" "$new_sha" "$new_commit"
grep -qxF "    ENV[\"FERROS_GIT_COMMIT\"] = build.head? ? Utils.git_head : \"$new_commit\"" "$copy" \
    || fail "commit was not updated"
grep -qxF "  url \"$new_url\"" "$copy" || fail "url changed when updating the commit"

# 1c. Rejects an invalid commit.
if sh "$updater" "$copy" "$new_url" "$new_sha" "abc123" 2>/dev/null; then
    fail "expected short commit to fail"
fi

# 2. Rejects invalid sha256.
if sh "$updater" "$copy" "$new_url" "not-a-sha" 2>/dev/null; then
    fail "expected invalid sha256 to fail"
fi

# 3. Rejects non-https url.
if sh "$updater" "$copy" "http://example.com/ferros.tar.gz" "$new_sha" 2>/dev/null; then
    fail "expected non-https url to fail"
fi

# 4. Rejects a formula missing the url/sha256 lines.
broken="$work/broken.rb"
printf 'class Ferros < Formula\nend\n' > "$broken"
if sh "$updater" "$broken" "$new_url" "$new_sha" 2>/dev/null; then
    fail "expected missing url/sha256 to fail"
fi

# 5. Rejects a commit when the formula has no FERROS_GIT_COMMIT line.
no_commit="$work/no-commit.rb"
printf 'class Ferros < Formula\n  url "https://example.com/a.tar.gz"\n  sha256 "%s"\nend\n' "$new_sha" > "$no_commit"
sh "$updater" "$no_commit" "$new_url" "$new_sha" || fail "expected url/sha256-only update to pass"
if sh "$updater" "$no_commit" "$new_url" "$new_sha" "$new_commit" 2>/dev/null; then
    fail "expected missing FERROS_GIT_COMMIT line to fail"
fi

echo "ok: update-homebrew-formula.sh"
