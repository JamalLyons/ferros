#!/usr/bin/env sh
# Changelog fragments: one file per change under changelog.d/, merged into
# CHANGELOG.md when a version is released. See "Changelog" in CONTRIBUTING.md
# and the format in changelog.d/README.md.
#
# A fragment is changelog.d/<name>.<type>.md, <name> a PR or issue number or a
# slug ([A-Za-z0-9_-]), <type> one of
#   added changed deprecated removed fixed security internal
# It may start with a header between two "---" lines:
#   pr: 1124            the PR (default: found from git history at release)
#   closes: 1083, 1084  issues the change closes
#   part-of: 1052       issues it is one step of
# then one entry in Markdown, without a leading "- " and without links to its
# own PR or issues: the release appends those.
#
# changelog.d/_release.md describes the release: a header with "title:", then
# the summary (and usually a "### Highlights" list). `release` requires it.
#
# Usage:
#   sh scripts/changelog.sh check [DIR]          validate every fragment
#   sh scripts/changelog.sh require BASE HEAD    fail unless BASE..HEAD adds a fragment
#   sh scripts/changelog.sh preview [DIR]        print the pending release section
#   sh scripts/changelog.sh verify               compare each entry's PR with GitHub's (needs gh)
#   sh scripts/changelog.sh release VERSION [--date YYYY-MM-DD] [--repo-root DIR]
#                                                write that section into CHANGELOG.md, delete fragments
#   sh scripts/changelog.sh notes VERSION [FILE] print one version's section (release body)
#   sh scripts/changelog.sh title VERSION [FILE] print "VERSION - Title" (release name)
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
    sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//' >&2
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

# The fragment files in DIR, sorted, one per line (README.md, _release.md and dotfiles excluded).
fragments() {
    [ -d "$1" ] || return 0
    find "$1" -maxdepth 1 -type f ! -name 'README.md' ! -name '_release.md' ! -name '.*' | LC_ALL=C sort
}

# header FILE: the "key: value" lines between a leading pair of "---" lines.
header() {
    awk 'NR == 1 && $0 == "---" { on = 1; next } on && $0 == "---" { exit } on { print } NR == 1 { exit }' "$1"
}

# body FILE: the file without its header.
body() {
    awk '
        NR == 1 && $0 == "---" { skip = 1; next }
        skip && $0 == "---" { skip = 0; next }
        !skip { print }
    ' "$1"
}

# field FILE KEY: the value of KEY in FILE's header, or nothing.
field() {
    header "$1" | sed -n "s/^$2:[[:space:]]*//p" | head -n 1 | sed 's/[[:space:]]*$//'
}

# check_header FILE KEYS: every header line is "key: value" with a known key and numbers.
check_header() {
    f=$1 keys=$2
    if [ "$(head -n 1 "$f")" = "---" ] && [ "$(awk 'NR > 1 && $0 == "---" { print "y"; exit }' "$f")" != y ]; then
        echo "$f: header opened with --- is never closed" >&2
        return 1
    fi
    header "$f" | while IFS= read -r line; do
        [ -n "$line" ] || continue
        key=${line%%:*}
        value=${line#*:}
        if [ "$key" = "$line" ]; then
            echo "$f: header line is not 'key: value': $line" >&2
            return 1
        fi
        case " $keys " in
            *" $key "*) ;;
            *)
                echo "$f: unknown header key '$key' (one of: $keys)" >&2
                return 1
                ;;
        esac
        case $key in
            title) ;;
            *)
                if ! printf '%s\n' "$value" | grep -Eq '^[[:space:]]*[0-9]+([[:space:]]*,[[:space:]]*[0-9]+)*[[:space:]]*$'; then
                    echo "$f: '$key' takes numbers separated by commas: $value" >&2
                    return 1
                fi
                ;;
        esac
    done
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
    check_header "$1" "pr closes part-of" || return 1
    own_pr=$(field "$1" pr | sed 's/[[:space:]]//g')
    if [ -n "$own_pr" ] && is_issue_of "$1" "$own_pr"; then
        echo "$1: 'pr: $own_pr' is also listed as an issue; a number is one or the other" >&2
        return 1
    fi
    text=$(body "$1")
    if ! printf '%s\n' "$text" | grep -q '[^[:space:]]'; then
        echo "$1: empty" >&2
        return 1
    fi
    first=$(printf '%s\n' "$text" | grep -m 1 '[^[:space:]]')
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
    if printf '%s\n' "$text" | grep -Eq '\(\[#[0-9]+\]\([^)]*\)\)\.?[[:space:]]*$'; then
        echo "$1: drop the trailing ([#N](...)) link; put the numbers in the header (pr:, closes:, part-of:)" >&2
        return 1
    fi
    return 0
}

check_release_file() {
    f=$1
    check_header "$f" "title" || return 1
    if [ -z "$(field "$f" title)" ]; then
        echo "$f: needs a 'title:' header" >&2
        return 1
    fi
    if ! body "$f" | grep -q '[^[:space:]]'; then
        echo "$f: needs a summary of the release's biggest changes" >&2
        return 1
    fi
}

cmd_check() {
    dir=${1:-$root/changelog.d}
    bad=0 n=0
    for f in $(fragments "$dir"); do
        n=$((n + 1))
        check_one "$f" || bad=1
    done
    if [ -f "$dir/_release.md" ]; then
        check_release_file "$dir/_release.md" || bad=1
    fi
    [ "$bad" = 0 ] || exit 1
    echo "changelog: $n fragment(s) ok"
}

cmd_require() {
    [ $# -eq 2 ] || usage
    added=$(git -C "$root" diff --name-only --diff-filter=AR "$1" "$2" -- changelog.d \
        | grep -v '/README\.md$' || true)
    if [ -z "$added" ]; then
        echo "changelog: no fragment added under changelog.d/ in $1..$2." >&2
        echo "Add changelog.d/<PR-or-issue>.<type>.md (see changelog.d/README.md)," >&2
        echo "or label the PR no-changelog if no user, embedder or contributor would notice it." >&2
        exit 1
    fi
    echo "changelog: fragment added: $(printf '%s' "$added" | tr '\n' ' ')"
}

# pr_of FILE: the PR number from the header, else the PR that merged the commit
# adding FILE (a "Merge pull request #N" merge or a squash subject ending "(#N)"). Nothing
# when git shows none: never an issue number that a commit subject names, since GitHub
# numbers issues and PRs in one sequence and the header says which are issues.
pr_of() {
    n=$(field "$1" pr)
    if [ -n "$n" ]; then
        echo "$n"
        return
    fi
    git -C "$root" rev-parse --git-dir >/dev/null 2>&1 || return 0
    rel=${1#"$root"/}
    c=$(git -C "$root" log --diff-filter=A --format=%H -1 -- "$rel" 2>/dev/null || true)
    [ -n "$c" ] || return 0
    # A commit on HEAD's first-parent line landed by itself (a squash, or a direct commit): its
    # own subject counts, not a later merge. Any other came with the oldest merge on that line
    # that contains it. `git log` cannot answer that in one call: --first-parent stops
    # --ancestry-path from following the branch.
    merge=""
    if ! git -C "$root" rev-list --first-parent HEAD | grep -Fxq -e "$c"; then
        mainline=$(git -C "$root" rev-list --first-parent --merges "$c..HEAD" 2>/dev/null || true)
        [ -z "$mainline" ] || merge=$(git -C "$root" rev-list --topo-order --merges --ancestry-path "$c..HEAD" \
            | grep -Fx -e "$mainline" | tail -n 1 || true)
    fi
    subject=$(git -C "$root" log -1 --format=%s "${merge:-$c}")
    n=$(printf '%s\n' "$subject" | sed -n -e 's/^Merge pull request #\([0-9][0-9]*\).*/\1/p' -e 's/.*(#\([0-9][0-9]*\))$/\1/p' | head -n 1)
    is_issue_of "$1" "$n" || echo "$n"
}

# is_issue_of FILE N: whether FILE's header lists N as an issue.
is_issue_of() {
    printf '%s,%s\n' "$(field "$1" closes)" "$(field "$1" part-of)" | tr ',' '\n' | sed 's/[[:space:]]//g' | grep -Fxq -e "$2"
}

# links KIND LIST: "closes [#1](...), [#2](...)" for a comma-separated LIST.
links() {
    printf '%s\n' "$2" | tr ',' '\n' | sed 's/[[:space:]]//g' | grep . \
        | awk -v kind="$1" -v url="$repo_url" '
            { out = out (NR > 1 ? ", " : "") "[#" $0 "](" url "/issues/" $0 ")" }
            END { if (out != "") printf "%s %s", kind, out }'
}

# refs FILE: " ([#PR](...), closes [#N](...), part of [#M](...))", or nothing.
refs() {
    pr=$(pr_of "$1")
    parts=""
    [ -z "$pr" ] || parts="[#$pr]($repo_url/pull/$pr)"
    c=$(links closes "$(field "$1" closes)")
    [ -z "$c" ] || parts="${parts:+$parts, }$c"
    p=$(links "part of" "$(field "$1" part-of)")
    [ -z "$p" ] || parts="${parts:+$parts, }$p"
    [ -z "$parts" ] || printf ' (%s)' "$parts"
}

# Print the entries as Markdown sections (### Added ...), nothing if none.
render_entries() {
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
            # Trim blank lines at both ends; bullet the first line, indent the
            # rest, and append the references to the last line.
            body "$f" | awk -v refs="$(refs "$f")" '
                NF { last = NR }
                { lines[NR] = $0 }
                END {
                    started = 0
                    for (i = 1; i <= last; i++) {
                        line = lines[i]
                        if (i == last) {
                            sub(/[[:space:]]+$/, "", line)
                            if (refs != "" && line ~ /\.$/) line = substr(line, 1, length(line) - 1) refs "."
                            else line = line refs
                        }
                        if (!started && line !~ /[^[:space:]]/) continue
                        if (!started) { print "- " line; started = 1 }
                        else if (line ~ /[^[:space:]]/) print "  " line
                        else print ""
                    }
                }'
        done
    done
}

# render_section DIR VERSION DATE PREV: the whole release section, heading first.
render_section() {
    dir=$1 version=$2 date=$3 prev=$4
    rel="$dir/_release.md"
    if [ -f "$rel" ]; then
        echo "## [$version] - $date - $(field "$rel" title)"
        echo
        body "$rel" | awk 'NF { seen = 1 } seen' | awk '{ l[NR] = $0; if (NF) last = NR } END { for (i = 1; i <= last; i++) print l[i] }'
    else
        echo "## [$version] - $date"
    fi
    entries=$(render_entries "$dir")
    if [ -n "$entries" ]; then
        echo
        printf '%s\n' "$entries"
    fi
    if [ -n "$prev" ]; then
        echo
        echo "**Full diff:** [$prev...$version]($repo_url/compare/$prev...$version)"
    fi
}

validate_all() {
    bad=0
    for f in $(fragments "$1"); do
        check_one "$f" || bad=1
    done
    if [ -f "$1/_release.md" ]; then
        check_release_file "$1/_release.md" || bad=1
    fi
    [ "$bad" = 0 ] || exit 1
}

# The version the [Unreleased] compare link starts from.
previous_version() {
    sed -n 's/^\[Unreleased\]: .*\/compare\/\(.*\)\.\.\.HEAD$/\1/p' "$1"
}

cmd_preview() {
    dir=${1:-$root/changelog.d}
    validate_all "$dir"
    if [ -z "$(fragments "$dir")" ] && [ ! -f "$dir/_release.md" ]; then
        echo "changelog: no pending fragments" >&2
        return 0
    fi
    prev=""
    [ ! -f "$root/CHANGELOG.md" ] || prev=$(previous_version "$root/CHANGELOG.md")
    [ -f "$dir/_release.md" ] || echo "changelog: no changelog.d/_release.md yet; release needs its title and summary" >&2
    render_section "$dir" NEXT "$(date +%Y-%m-%d)" "$prev"
}

# verify: fail unless the PR each entry will link is the merged one GitHub has for the commit
# that added its fragment. Run it before `release`, which deletes the fragments. An entry with
# a `pr:` header is the author's choice and is not compared.
cmd_verify() {
    [ $# -eq 0 ] || usage
    command -v gh >/dev/null 2>&1 || { echo "changelog: verify needs the GitHub CLI (brew install gh)" >&2; exit 1; }
    dir="$root/changelog.d"
    validate_all "$dir"
    bad=0 count=0
    for f in $(fragments "$dir"); do
        [ -z "$(field "$f" pr)" ] || continue
        rel=${f#"$root"/}
        count=$((count + 1))
        c=$(git -C "$root" log --diff-filter=A --format=%H -1 -- "$rel")
        [ -n "$c" ] || { echo "changelog: $rel is not committed" >&2; bad=1; continue; }
        known=$(gh api "repos/${repo_url#https://github.com/}/commits/$c/pulls" --jq '.[] | select(.merged_at != null) | .number') \
            || { echo "changelog: cannot ask GitHub about $rel ($c)" >&2; bad=1; continue; }
        n=$(pr_of "$f")
        if [ -z "$n" ] || ! printf '%s\n' "$known" | grep -Fxq -e "$n"; then
            echo "changelog: $rel links PR '${n:-none}', GitHub has '$(echo $known)'; fix it with a 'pr:' header" >&2
            bad=1
        fi
    done
    [ "$bad" -eq 0 ] || exit 1
    echo "changelog: $count entries link the PR GitHub has for them"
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
    if [ ! -f "$dir/_release.md" ]; then
        echo "changelog: write changelog.d/_release.md first (title and summary; see changelog.d/README.md)" >&2
        exit 1
    fi
    if grep -q "^## \[$version\]" "$file"; then
        echo "changelog: CHANGELOG.md already has a [$version] section" >&2
        exit 1
    fi
    grep -q '^## \[Unreleased\]' "$file" || { echo "changelog: no ## [Unreleased] heading in CHANGELOG.md" >&2; exit 1; }
    if [ -z "$(fragments "$dir")" ]; then
        echo "changelog: no fragments in changelog.d/ to release" >&2
        exit 1
    fi
    prev=$(previous_version "$file")
    [ -n "$prev" ] || { echo "changelog: cannot read the previous version from the [Unreleased]: link" >&2; exit 1; }

    tmp=$(mktemp "${TMPDIR:-/tmp}/changelog.XXXXXX")
    section=$(mktemp "${TMPDIR:-/tmp}/changelog-section.XXXXXX")
    trap 'rm -f -- "$tmp" "$section"' EXIT
    render_section "$dir" "$version" "$date" "$prev" >"$section"
    for f in $(fragments "$dir"); do
        [ -n "$(pr_of "$f")" ] || echo "changelog: no pull request found for ${f#"$root"/}; its entry has no PR link (add 'pr: N' to its header to set one)" >&2
    done
    # Keep [Unreleased] and its text; insert the new section before the next "## [" heading.
    # Rewrite the [Unreleased] link and add the new version's link after it.
    awk -v version="$version" -v prev="$prev" -v url="$repo_url" -v section="$section" '
        /^## \[Unreleased\]/ { in_unreleased = 1; print; next }
        in_unreleased && /^## \[/ {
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
    rm -f -- "$dir/_release.md"
    echo "changelog: released $version ($date) into CHANGELOG.md; fragments removed"
}

# The heading line of VERSION in FILE.
heading_of() {
    grep -m 1 -F "## [$1]" "$2" || true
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

cmd_title() {
    [ $# -ge 1 ] || usage
    version=$1
    file=${2:-$root/CHANGELOG.md}
    line=$(heading_of "$version" "$file")
    if [ -z "$line" ]; then
        echo "changelog: no [$version] section in $file" >&2
        exit 1
    fi
    # "## [V] - DATE - Title" gives "V - Title"; a heading without a title gives "V".
    title=$(printf '%s\n' "$line" | sed -n 's/^## \[[^]]*\] - [0-9-]* - //p')
    printf '%s%s\n' "$version" "${title:+ - $title}"
}

[ $# -ge 1 ] || usage
sub=$1
shift
case $sub in
    check) cmd_check "$@" ;;
    require) cmd_require "$@" ;;
    preview) cmd_preview "$@" ;;
    verify) cmd_verify "$@" ;;
    release) cmd_release "$@" ;;
    notes) cmd_notes "$@" ;;
    title) cmd_title "$@" ;;
    -h | --help) usage ;;
    *) echo "changelog: unknown command: $sub" >&2; usage ;;
esac
