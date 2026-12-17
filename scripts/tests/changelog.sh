#!/usr/bin/env sh
# Tests for scripts/changelog.sh. Each case works in a throwaway copy of a
# small repository; no network. Usage: just test-scripts

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_root=$(CDPATH='' cd -- "$script_dir/../.." && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/changelog-test.XXXXXX")
trap 'rm -rf -- "$work"' EXIT INT TERM

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

# new_repo NAME: a git repository holding a copy of the script, a CHANGELOG.md
# with one released version, and an empty changelog.d/.
new_repo() {
    dir="$work/$1"
    mkdir -p "$dir/scripts" "$dir/changelog.d"
    cp -- "$repo_root/scripts/changelog.sh" "$dir/scripts/changelog.sh"
    printf 'Fragments.\n' >"$dir/changelog.d/README.md"
    cat >"$dir/CHANGELOG.md" <<'EOF'
# Changelog

Intro.

## [Unreleased]

Pending entries live in `changelog.d/`.

## [0.1.0] - 2026-01-01

### Added

- First.

[Unreleased]: https://github.com/JamalLyons/ferros/compare/0.1.0...HEAD
[0.1.0]: https://github.com/JamalLyons/ferros/releases/tag/0.1.0
EOF
    cd "$dir"
    git init -q
    git config user.email test@example.invalid
    git config user.name test
    git add -A
    git commit -qm base
    base=$(git rev-parse HEAD)
}

cl() { sh "$dir/scripts/changelog.sh" "$@"; }

# 1. check accepts good fragments and rejects each malformed kind.
new_repo check
printf 'New `thing` ([#5](https://example.invalid/5)).\n' >changelog.d/5.added.md
printf 'Fixed a crash.\nSecond line.\n' >changelog.d/my-fix.fixed.md
cl check >/dev/null || fail "good fragments rejected"
for bad in "6.feature.md:x" "6.md:x" "6.added.txt:x" "6 x.added.md:x" "7.added.md:# Heading" "8.added.md:- bullet" "9.added.md:"; do
    name=${bad%%:*}
    printf '%s\n' "${bad#*:}" >"changelog.d/$name"
    if cl check 2>/dev/null; then fail "check accepted $name"; fi
    rm -f -- "changelog.d/$name"
done

# 2. require: passes when the range adds a fragment, fails otherwise; README does not count.
new_repo require
printf 'docs\n' >other.md
git add -A && git commit -qm none
if cl require "$base" HEAD 2>/dev/null; then fail "require passed with no fragment"; fi
printf 'Edited.\n' >>changelog.d/README.md
git add -A && git commit -qm readme
if cl require "$base" HEAD 2>/dev/null; then fail "require counted changelog.d/README.md"; fi
printf 'Entry.\n' >changelog.d/12.changed.md
git add -A && git commit -qm fragment
cl require "$base" HEAD >/dev/null || fail "require missed an added fragment"

# 3. preview: sections in Keep a Changelog order, entries sorted, continuation indented.
new_repo preview
printf 'Fix B.\n' >changelog.d/b.fixed.md
printf 'Add A.\nMore about A.\n' >changelog.d/a.added.md
printf 'Plumbing.\n' >changelog.d/c.internal.md
printf 'Add Z.\n' >changelog.d/z.added.md
expected='### Added

- Add A.
  More about A.
- Add Z.

### Fixed

- Fix B.

### Internal

- Plumbing.'
got=$(cl preview)
[ "$got" = "$expected" ] || fail "preview output:
$got"

# 4. release: new section under [Unreleased], links rewritten, fragments deleted, README kept.
cl release 0.2.0-beta.1 --date 2026-02-02 >/dev/null
grep -qxF '## [0.2.0-beta.1] - 2026-02-02' CHANGELOG.md || fail "no new section heading"
grep -qxF 'Pending entries live in `changelog.d/`.' CHANGELOG.md || fail "[Unreleased] text lost"
grep -qxF '[Unreleased]: https://github.com/JamalLyons/ferros/compare/0.2.0-beta.1...HEAD' CHANGELOG.md \
    || fail "[Unreleased] link not rewritten"
grep -qxF '[0.2.0-beta.1]: https://github.com/JamalLyons/ferros/compare/0.1.0...0.2.0-beta.1' CHANGELOG.md \
    || fail "no compare link for the new version"
grep -qxF '[0.1.0]: https://github.com/JamalLyons/ferros/releases/tag/0.1.0' CHANGELOG.md || fail "old link lost"
new_line=$(grep -n '^## \[0.2.0-beta.1\]' CHANGELOG.md | cut -d: -f1)
old_line=$(grep -n '^## \[0.1.0\]' CHANGELOG.md | cut -d: -f1)
unrel_line=$(grep -n '^## \[Unreleased\]' CHANGELOG.md | cut -d: -f1)
[ "$unrel_line" -lt "$new_line" ] && [ "$new_line" -lt "$old_line" ] || fail "sections out of order"
[ -f changelog.d/README.md ] || fail "README.md removed"
[ -z "$(find changelog.d -type f ! -name README.md)" ] || fail "fragments not removed"

# 5. notes: prints exactly the released section, for gh release --notes-file.
got=$(cl notes 0.2.0-beta.1)
[ "$got" = "$expected" ] || fail "notes output:
$got"
got=$(cl notes 0.1.0)
[ "$got" = '### Added

- First.' ] || fail "notes for the last section:
$got"
if cl notes 9.9.9 2>/dev/null; then fail "notes accepted a missing version"; fi

# 5b. notes points repository-relative links at the tag; URLs and anchors stay.
printf '## [1.0.0] - 2026-03-03\n\n- See [guide](docs/guide/a.md), [site](https://x.invalid/a) and [here](#top).\n' >"$work/links.md"
got=$(cl notes 1.0.0 "$work/links.md")
[ "$got" = '- See [guide](https://github.com/JamalLyons/ferros/blob/1.0.0/docs/guide/a.md), [site](https://x.invalid/a) and [here](#top).' ] \
    || fail "notes link rewrite:
$got"

# 6. release refuses: no fragments, a duplicate version, a v-prefixed version.
if cl release 0.3.0 2>/dev/null; then fail "release with no fragments"; fi
printf 'x\n' >changelog.d/1.added.md
if cl release 0.2.0-beta.1 2>/dev/null; then fail "release reused a version"; fi
if cl release v0.3.0 2>/dev/null; then fail "release accepted a v prefix"; fi
[ -f changelog.d/1.added.md ] || fail "refused release removed a fragment"

echo "ok: changelog.sh"
