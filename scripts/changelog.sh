#!/usr/bin/env sh
# Changelog fragments: one file per change under changelog.d/, merged into
# CHANGELOG.md when a version is released. See "Changelog" in CONTRIBUTING.md.
#
# A fragment is changelog.d/<name>.<type>.md. <name> is the PR or issue number
# or a short slug ([A-Za-z0-9_-]); <type> is one of
#   added changed deprecated removed fixed security internal
# Its text is one changelog entry in Markdown, without the leading "- ".
# Continuation lines are kept and indented under the bullet.
#
# Usage:
#   sh scripts/changelog.sh check [DIR]          validate every fragment
#   sh scripts/changelog.sh require BASE HEAD    fail unless BASE..HEAD adds a fragment
#   sh scripts/changelog.sh preview [DIR]        print the pending entries as Markdown
#   sh scripts/changelog.sh release VERSION [--date YYYY-MM-DD] [--repo-root DIR]
#                                                merge fragments into CHANGELOG.md, delete them
#   sh scripts/changelog.sh notes VERSION [FILE] print one version's section (release notes)
#
# DIR defaults to changelog.d, FILE to CHANGELOG.md, both relative to the
# repository root. Exit status: 0 ok, 1 check failed, 64 usage error.

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
root=$(CDPATH='' cd -- "$script_dir/.." && pwd -P)
repo_url="https://github.com/JamalLyons/ferros"

# Section order follows Keep a Changelog; Internal (contributors and embedders) comes last.
types="added changed deprecated removed fixed security internal"

usage() {
    sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 64
}

title_of() {
    case $1 in
        added) echo Added ;;
        changed) echo Changed ;;
        deprecated) echo Deprecated ;;
        removed) echo Removed ;;
        fixed) echo Fixed ;;
        security) echo Security ;;
        internal) echo Internal ;;
    esac
}

# The fragment files in DIR, sorted, one per line (README.md and dotfiles excluded).
fragments() {
    [ -d "$1" ] || return 0
    find "$1" -maxdepth 1 -type f ! -name 'README.md' ! -name '.*' | LC_ALL=C sort
}

# check_one FILE: print a problem with FILE and return 1, or return 0.
check_one() {
    base=$(basename -- "$1")
    name=${base%.md}
    if [ "$name" = "$base" ]; then
        echo "$1: must end in .md" >&2
        return 1
    fi
    type=${name##*.}
    stem=${name%.*}
    if [ "$stem" = "$name" ] || ! printf '%s\n' "$stem" | grep -Eq '^[A-Za-z0-9_-]+$'; then
        echo "$1: name must be <number-or-slug>.<type>.md" >&2
        return 1
    fi
    case " $types " in
        *" $type "*) ;;
        *)
            echo "$1: unknown type '$type' (one of: $types)" >&2
            return 1
            ;;
    esac
    if ! grep -q '[^[:space:]]' "$1"; then
        echo "$1: empty" >&2
        return 1
    fi
    first=$(grep -m 1 '[^[:space:]]' "$1")
    case $first in
        '#'*)
            echo "$1: no headings; the release adds them" >&2
            return 1
            ;;
        '- '* | '* '*)
            echo "$1: write the entry without a leading bullet" >&2
            return 1
            ;;
    esac
    return 0
}

cmd_check() {
    dir=${1:-$root/changelog.d}
    bad=0 n=0
    for f in $(fragments "$dir"); do
        n=$((n + 1))
        check_one "$f" || bad=1
    done
    [ "$bad" = 0 ] || exit 1
    echo "changelog: $n fragment(s) ok"
}

cmd_require() {
    [ $# -eq 2 ] || usage
    added=$(git -C "$root" diff --name-only --diff-filter=AR "$1" "$2" -- changelog.d \
        | grep -v '/README\.md$' || true)
    if [ -z "$added" ]; then
        echo "changelog: no fragment added under changelog.d/ in $1..$2." >&2
        echo "Add changelog.d/<PR-or-issue>.<type>.md (see CONTRIBUTING.md, Changelog)," >&2
        echo "or label the PR no-changelog if no user, embedder or contributor would notice it." >&2
        exit 1
    fi
    echo "changelog: fragment added: $(printf '%s' "$added" | tr '\n' ' ')"
}

# Print the entries as Markdown sections (### Added ...), nothing if none.
render() {
    dir=$1
    first_section=1
    for t in $types; do
        files=$(fragments "$dir" | grep -E "\.$t\.md$" || true)
        [ -n "$files" ] || continue
        [ "$first_section" = 1 ] || echo
        first_section=0
        echo "### $(title_of "$t")"
        echo
        for f in $files; do
            # Trim blank lines at both ends; bullet the first line, indent the rest.
            awk '
                NF { last = NR }
                { lines[NR] = $0 }
                END {
                    started = 0
                    for (i = 1; i <= last; i++) {
                        if (!started && lines[i] !~ /[^[:space:]]/) continue
                        if (!started) { print "- " lines[i]; started = 1 }
                        else if (lines[i] ~ /[^[:space:]]/) print "  " lines[i]
                        else print ""
                    }
                }' "$f"
        done
    done
}

validate_all() {
    bad=0
    for f in $(fragments "$1"); do
        check_one "$f" || bad=1
    done
    [ "$bad" = 0 ] || exit 1
}

cmd_preview() {
    dir=${1:-$root/changelog.d}
    validate_all "$dir"
    out=$(render "$dir")
    if [ -z "$out" ]; then
        echo "changelog: no pending fragments" >&2
        return 0
    fi
    printf '%s\n' "$out"
}

cmd_release() {
    [ $# -ge 1 ] || usage
    version=$1
    shift
    date=$(date +%Y-%m-%d)
    while [ $# -gt 0 ]; do
        case $1 in
            --date) date=${2:?}; shift 2 ;;
            --repo-root) root=${2:?}; shift 2 ;;
            *) usage ;;
        esac
    done
    if ! printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'; then
        echo "changelog: version must be semver without a v, such as 0.1.0-beta.2: $version" >&2
        exit 64
    fi
    dir="$root/changelog.d"
    file="$root/CHANGELOG.md"
    validate_all "$dir"
    if grep -q "^## \[$version\]" "$file"; then
        echo "changelog: CHANGELOG.md already has a [$version] section" >&2
        exit 1
    fi
    grep -q '^## \[Unreleased\]' "$file" || { echo "changelog: no ## [Unreleased] heading in CHANGELOG.md" >&2; exit 1; }
    grep -q '^\[Unreleased\]: ' "$file" || { echo "changelog: no [Unreleased]: link in CHANGELOG.md" >&2; exit 1; }
    body=$(render "$dir")
    if [ -z "$body" ]; then
        echo "changelog: no fragments in changelog.d/ to release" >&2
        exit 1
    fi
    prev=$(sed -n 's/^\[Unreleased\]: .*\/compare\/\(.*\)\.\.\.HEAD$/\1/p' "$file")
    [ -n "$prev" ] || { echo "changelog: cannot read the previous version from the [Unreleased]: link" >&2; exit 1; }

    tmp=$(mktemp "${TMPDIR:-/tmp}/changelog.XXXXXX")
    section=$(mktemp "${TMPDIR:-/tmp}/changelog-section.XXXXXX")
    trap 'rm -f -- "$tmp" "$section"' EXIT
    printf '%s\n' "$body" >"$section"
    # Keep [Unreleased] and its text; insert the new section before the next "## [" heading.
    # Rewrite the [Unreleased] link and add the new version's link after it.
    awk -v version="$version" -v date="$date" -v prev="$prev" -v url="$repo_url" -v section="$section" '
        /^## \[Unreleased\]/ { in_unreleased = 1; print; next }
        in_unreleased && /^## \[/ {
            print "## [" version "] - " date
            print ""
            while ((getline line < section) > 0) print line
            print ""
            in_unreleased = 0; inserted = 1
        }
        /^\[Unreleased\]: / {
            print "[Unreleased]: " url "/compare/" version "...HEAD"
            print "[" version "]: " url "/compare/" prev "..." version
            next
        }
        { print }
        END { if (!inserted) exit 1 }
    ' "$file" >"$tmp" || { echo "changelog: no released version below [Unreleased] to insert before" >&2; exit 1; }
    cat "$tmp" >"$file"
    for f in $(fragments "$dir"); do rm -f -- "$f"; done
    echo "changelog: released $version ($date) into CHANGELOG.md; fragments removed"
}

cmd_notes() {
    [ $# -ge 1 ] || usage
    version=$1
    file=${2:-$root/CHANGELOG.md}
    out=$(awk -v version="$version" '
        index($0, "## [" version "]") == 1 { on = 1; next }
        on && (/^## \[/ || /^\[[^]]+\]: /) { exit }
        on { print }
    ' "$file" | awk 'NF { seen = 1 } seen' | awk '{ lines[NR] = $0; if (NF) last = NR } END { for (i = 1; i <= last; i++) print lines[i] }')
    if [ -z "$out" ]; then
        echo "changelog: no [$version] section in $file" >&2
        exit 1
    fi
    # Release pages and Discord cannot resolve repository-relative links such as
    # (docs/guide/x.md): point them at the tagged tree. URLs and #anchors stay.
    printf '%s\n' "$out" | sed "s#](\([^)#:][^):]*\))#]($repo_url/blob/$version/\1)#g"
}

[ $# -ge 1 ] || usage
sub=$1
shift
case $sub in
    check) cmd_check "$@" ;;
    require) cmd_require "$@" ;;
    preview) cmd_preview "$@" ;;
    release) cmd_release "$@" ;;
    notes) cmd_notes "$@" ;;
    -h | --help) usage ;;
    *) echo "changelog: unknown command: $sub" >&2; usage ;;
esac
