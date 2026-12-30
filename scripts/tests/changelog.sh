#!/usr/bin/env sh
# Tests for scripts/changelog.sh. Each case works in a throwaway git repository
# holding a copy of the script; no network. Usage: just test-scripts

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_root=$(CDPATH='' cd -- "$script_dir/../.." && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/changelog-test.XXXXXX")
trap 'rm -rf -- "$work"' EXIT INT TERM

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

U=https://github.com/JamalLyons/ferros

# new_repo NAME: a git repository holding a copy of the script, a CHANGELOG.md
# with one released version, and an empty changelog.d/.
new_repo() {
    dir="$work/$1"
    mkdir -p "$dir/scripts" "$dir/changelog.d"
    cp -- "$repo_root/scripts/changelog.sh" "$dir/scripts/changelog.sh"
    printf 'Fragments.\n' >"$dir/changelog.d/README.md"
    cat >"$dir/CHANGELOG.md" <<EOF
# Changelog

Intro.

## [Unreleased]

Pending entries live in \`changelog.d/\`.

## [0.1.0] - 2026-01-01 - First

### Added

- First.

[Unreleased]: $U/compare/0.1.0...HEAD
[0.1.0]: $U/releases/tag/0.1.0
EOF
    cd "$dir"
    git init -q -b trunk
    git config user.email test@example.invalid
    git config user.name test
    git add -A
    git commit -qm base
    base=$(git rev-parse HEAD)
}

cl() { sh "$dir/scripts/changelog.sh" "$@"; }

# frag FILE HEADER-LINES... -- TEXT: write a fragment.
frag() {
    f=$1
    shift
    {
        if [ "$1" != -- ]; then
            echo ---
            while [ "$1" != -- ]; do echo "$1"; shift; done
            echo ---
        fi
        shift
        printf '%s\n' "$@"
    } >"changelog.d/$f"
}

release_file() {
    printf -- '---\ntitle: %s\n---\n%s\n\n### Highlights\n\n- One thing.\n' "$1" "$2" >changelog.d/_release.md
}

# 1. check accepts good fragments and rejects each malformed kind.
new_repo check
frag 5.added.md 'pr: 5' 'closes: 3, 4' -- 'New `thing`.'
frag my-fix.fixed.md -- 'Fixed a crash.' 'Second line.'
[ "$(cl check)" = "changelog: 2 fragment(s) ok" ] || fail "good fragments: $(cl check 2>&1)"
for bad in "6.feature.md:x" "6.md:x" "6.added.txt:x" "6 x.added.md:x" "7.added.md:# Heading" "8.added.md:- bullet" "9.added.md:" \
    "10.added.md:Old style ([#10]($U/issues/10))." "11.added.md:Old style ([#11](x))"; do
    name=${bad%%:*}
    printf '%s\n' "${bad#*:}" >"changelog.d/$name"
    if cl check 2>/dev/null; then fail "check accepted $name"; fi
    rm -f -- "changelog.d/$name"
done
for hdr in 'issue: 3' 'closes: abc' 'pr 5' 'part-of: 1,'; do
    frag 12.added.md "$hdr" -- 'Text.'
    if cl check 2>/dev/null; then fail "check accepted header '$hdr'"; fi
done
printf -- '---\npr: 5\nText.\n' >changelog.d/12.added.md
if cl check 2>/dev/null; then fail "check accepted an unclosed header"; fi
rm -f changelog.d/12.added.md
printf -- '---\ntitle: T\n---\n' >changelog.d/_release.md
if cl check 2>/dev/null; then fail "check accepted a release file with no summary"; fi
printf -- 'Summary.\n' >changelog.d/_release.md
if cl check 2>/dev/null; then fail "check accepted a release file with no title"; fi
release_file T 'Summary.'
cl check >/dev/null || fail "good release file rejected"

# 2. require: passes when the range adds a fragment, fails otherwise; README does not count.
new_repo require
printf 'docs\n' >other.md
git add -A && git commit -qm none
if cl require "$base" HEAD 2>/dev/null; then fail "require passed with no fragment"; fi
printf 'Edited.\n' >>changelog.d/README.md
git add -A && git commit -qm readme
if cl require "$base" HEAD 2>/dev/null; then fail "require counted changelog.d/README.md"; fi
frag 12.changed.md -- 'Entry.'
git add -A && git commit -qm fragment
cl require "$base" HEAD >/dev/null || fail "require missed an added fragment"

# 3. PR numbers come from the header, a "Merge pull request #N" merge, or a squash "(#N)" subject.
new_repo prs
git switch -q -c feature
frag a.added.md 'closes: 7' -- 'Merged feature.'
# The subject names the issue, and the branch goes on after the fragment's commit.
git add -A && git commit -qm 'feat: a (#7)'
git commit -q --allow-empty -m 'test: more for a (#7)'
git switch -q trunk
git merge -q --no-ff -m 'Merge pull request #42 from someone/feature' feature
frag b.fixed.md 'part-of: 8, 9' -- 'Squashed fix.'
git add -A && git commit -qm 'fix: b (#43)'
frag c.internal.md 'pr: 44' -- 'Header wins.'
frag d.changed.md -- 'No refs'
git add -A && git commit -qm 'chore: c (#99)'
# A later merge does not take over the entries that landed before it.
git switch -q -c later
git commit -q --allow-empty -m 'docs: later'
git switch -q trunk
git merge -q --no-ff -m 'Merge pull request #60 from someone/later' later
release_file 'Async, first look' 'The biggest change.'
expected="## [NEXT] - DATE - Async, first look

The biggest change.

### Highlights

- One thing.

### Added

- Merged feature ([#42]($U/pull/42), closes [#7]($U/issues/7)).

### Changed

- No refs ([#99]($U/pull/99))

### Fixed

- Squashed fix ([#43]($U/pull/43), part of [#8]($U/issues/8), [#9]($U/issues/9)).

### Internal

- Header wins ([#44]($U/pull/44)).

**Full diff:** [0.1.0...NEXT]($U/compare/0.1.0...NEXT)"
got=$(cl preview | sed '1s/ - [0-9-]* - / - DATE - /')
[ "$got" = "$expected" ] || fail "preview output:
$got"

# 3b. An issue number is never linked as the PR: not from a commit subject that names the
# issue (here with no merge to find), nor from a header listing it as both. release says so.
new_repo issue_as_pr
frag 7.added.md 'closes: 7' -- 'Direct commit.'
git add -A && git commit -qm 'feat: direct (#7)'
release_file T 'S.'
cl preview | grep -qxF -e "- Direct commit (closes [#7]($U/issues/7))." || fail "issue linked as a PR:
$(cl preview)"
frag 8.added.md 'pr: 8' 'part-of: 6, 8' -- 'Both.'
if cl check 2>/dev/null; then fail "check accepted a number as both PR and issue"; fi
rm -f changelog.d/8.added.md
cl release 0.2.0 --date 2026-02-02 2>"$work/warn" >/dev/null
grep -q 'no pull request found for changelog.d/7.added.md' "$work/warn" || fail "release did not name the entry without a PR"

# 3c. verify compares each PR with GitHub's (a stub `gh` here): it passes when they agree and
# fails when GitHub has another PR or cannot answer.
new_repo verify
frag a.added.md -- 'Squashed.'
git add -A && git commit -qm 'feat: a (#50)'
frag b.added.md 'pr: 51' -- 'By header.'
git add -A && git commit -qm 'feat: b'
mkdir -p "$work/bin"
stub_gh() { printf '#!/bin/sh\n%s\n' "$1" >"$work/bin/gh" && chmod +x "$work/bin/gh"; }
verify() { PATH="$work/bin:$PATH" sh "$dir/scripts/changelog.sh" verify; }
stub_gh 'echo 50'
verify | grep -q '^changelog: 1 entries' || fail "verify refused a matching PR"
stub_gh 'echo 49'
if verify 2>/dev/null; then fail "verify accepted another PR"; fi
stub_gh 'exit 1'
if verify 2>/dev/null; then fail "verify passed without an answer from GitHub"; fi

# 4. Continuation lines are indented; an uncommitted fragment gets no PR.
new_repo layout
frag a.added.md 'closes: 1' -- 'Add A.' 'More about A.'
frag z.added.md -- 'Add Z.'
release_file T 'S.'
got=$(cl preview | sed -n '/^### Added/,$p')
[ "$got" = "### Added

- Add A.
  More about A (closes [#1]($U/issues/1)).
- Add Z.

**Full diff:** [0.1.0...NEXT]($U/compare/0.1.0...NEXT)" ] || fail "layout:
$got"

# 5. release: titled section under [Unreleased], links rewritten, fragments and release file deleted.
cl release 0.2.0-beta.1 --date 2026-02-02 >/dev/null
grep -qxF '## [0.2.0-beta.1] - 2026-02-02 - T' CHANGELOG.md || fail "no titled section heading"
grep -qxF 'Pending entries live in `changelog.d/`.' CHANGELOG.md || fail "[Unreleased] text lost"
grep -qxF "[Unreleased]: $U/compare/0.2.0-beta.1...HEAD" CHANGELOG.md || fail "[Unreleased] link not rewritten"
grep -qxF "[0.2.0-beta.1]: $U/compare/0.1.0...0.2.0-beta.1" CHANGELOG.md || fail "no compare link for the new version"
grep -qxF "**Full diff:** [0.1.0...0.2.0-beta.1]($U/compare/0.1.0...0.2.0-beta.1)" CHANGELOG.md || fail "no full diff line"
grep -qxF "[0.1.0]: $U/releases/tag/0.1.0" CHANGELOG.md || fail "old link lost"
new_line=$(grep -n '^## \[0.2.0-beta.1\]' CHANGELOG.md | cut -d: -f1)
old_line=$(grep -n '^## \[0.1.0\]' CHANGELOG.md | cut -d: -f1)
unrel_line=$(grep -n '^## \[Unreleased\]' CHANGELOG.md | cut -d: -f1)
[ "$unrel_line" -lt "$new_line" ] && [ "$new_line" -lt "$old_line" ] || fail "sections out of order"
[ -f changelog.d/README.md ] || fail "README.md removed"
[ -z "$(find changelog.d -type f ! -name README.md)" ] || fail "fragments or _release.md not removed"

# 6. notes and title: the section body and the release name.
got=$(cl notes 0.2.0-beta.1 | head -n 1)
[ "$got" = "S." ] || fail "notes first line: $got"
cl notes 0.2.0-beta.1 | grep -qxF -e '- Add Z.' || fail "notes missing an entry"
[ "$(cl title 0.2.0-beta.1)" = "0.2.0-beta.1 - T" ] || fail "title: $(cl title 0.2.0-beta.1)"
[ "$(cl title 0.1.0)" = "0.1.0 - First" ] || fail "title of old section"
if cl notes 9.9.9 2>/dev/null; then fail "notes accepted a missing version"; fi
if cl title 9.9.9 2>/dev/null; then fail "title accepted a missing version"; fi

# 6b. notes points repository-relative links at the tag; URLs and anchors stay.
printf '## [1.0.0] - 2026-03-03\n\n- See [guide](docs/guide/a.md), [site](https://x.invalid/a) and [here](#top).\n' >"$work/links.md"
got=$(cl notes 1.0.0 "$work/links.md")
[ "$got" = "- See [guide]($U/blob/1.0.0/docs/guide/a.md), [site](https://x.invalid/a) and [here](#top)." ] \
    || fail "notes link rewrite:
$got"
[ "$(cl title 1.0.0 "$work/links.md")" = "1.0.0" ] || fail "title without a title"

# 7. release refuses: no release file, no fragments, a duplicate version, a v prefix.
frag 1.added.md -- 'x'
if cl release 0.3.0 2>/dev/null; then fail "release without _release.md"; fi
rm -f changelog.d/1.added.md
release_file T2 'S2.'
if cl release 0.3.0 2>/dev/null; then fail "release with no fragments"; fi
frag 1.added.md -- 'x'
if cl release 0.2.0-beta.1 2>/dev/null; then fail "release reused a version"; fi
if cl release v0.3.0 2>/dev/null; then fail "release accepted a v prefix"; fi
[ -f changelog.d/1.added.md ] && [ -f changelog.d/_release.md ] || fail "refused release removed a file"

echo "ok: changelog.sh"
