#!/bin/sh
# Score a pull request against the rubric in .agents/skills/score-pr/rubric.md.
# Each rule gets pass, fail, na (does not apply) or review (needs a reviewer's
# judgment), with evidence. The verdict is only the roll-up: any fail is fail,
# else any review is review, else pass. Writes nothing to the repository.
#
# Usage:
#   just score-pr 370
#   sh scripts/score-pr.sh --pr 370 [--json] [--run-checks] [--mutants]
#   sh scripts/score-pr.sh --base REV --head REV --body FILE \
#       [--issue FILE] [--checks FILE] [--labels LIST] [--repo DIR] [--json]
#       [--run-checks] [--mutants]
#
# --pr N        Read base, head, body, CI checks and the linked issue with gh;
#               fetches the PR head, so merged PRs work too.
# --body FILE   PR description. --issue FILE: linked issue body (for owned paths).
# --checks FILE gh `statusCheckRollup` JSON for the head commit. An entry may carry
#               `job`, its job object from the Actions API (--pr adds it).
# --labels LIST Comma-separated PR labels (read with gh under --pr).
# --run-checks  Run `just check-boundary` and `just check` (HEAD must be --head, clean).
# --mutants     Run `just mutants BASE` for fail-then-pass evidence (slow; HEAD
#               must be --head, clean).
# --json        Print JSON instead of a table.
#
# Exit status: 0 pass, 1 fail, 2 review, 64 usage error.

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repo="$script_dir/.."
pr="" base="" head="" body_file="" issue_file="" checks_file="" labels=""
json=0 run_checks=0 mutants=0

usage() {
    sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 64
}

while [ $# -gt 0 ]; do
    case "$1" in
        --pr) pr=${2:?}; shift 2 ;;
        --base) base=${2:?}; shift 2 ;;
        --head) head=${2:?}; shift 2 ;;
        --body) body_file=${2:?}; shift 2 ;;
        --issue) issue_file=${2:?}; shift 2 ;;
        --checks) checks_file=${2:?}; shift 2 ;;
        --labels) labels=${2?}; shift 2 ;;
        --repo) repo=${2:?}; shift 2 ;;
        --json) json=1; shift ;;
        --run-checks) run_checks=1; shift ;;
        --mutants) mutants=1; shift ;;
        -h|--help) usage ;;
        *) echo "score-pr: unknown argument: $1" >&2; usage ;;
    esac
done

command -v jq >/dev/null 2>&1 || { echo "score-pr: jq not found: brew install jq" >&2; exit 64; }
cd "$repo"

work=$(mktemp -d "${TMPDIR:-/tmp}/score-pr.XXXXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM

# --- Inputs ------------------------------------------------------------------

if [ -n "$pr" ]; then
    command -v gh >/dev/null 2>&1 || { echo "score-pr: gh not found: brew install gh" >&2; exit 64; }
    gh pr view "$pr" --json baseRefName,baseRefOid,headRefOid,body,statusCheckRollup,labels >"$work/pr.json"
    base_ref=$(jq -r .baseRefName "$work/pr.json")
    head=$(jq -r .headRefOid "$work/pr.json")
    remote=$(git remote | head -n 1)
    git fetch -q "$remote" "$base_ref" "pull/$pr/head"
    base=$(jq -r .baseRefOid "$work/pr.json")
    git cat-file -e "$base^{commit}" 2>/dev/null || base="$remote/$base_ref"
    jq -r .body "$work/pr.json" >"$work/body.md"
    body_file="$work/body.md"
    # The rollup reports a job that never got a runner as CANCELLED, like one
    # stopped halfway. Only the job's steps tell them apart, so read the job of
    # every check that did not succeed. One that cannot be read stays without `job`.
    jq '.statusCheckRollup // []' "$work/pr.json" >"$work/rollup.json"
    jq -r '.[] | select((.conclusion // "") | IN("", "SUCCESS", "SKIPPED", "NEUTRAL") | not)
        | (.detailsUrl // "") | capture("^https://github.com/(?<repo>[^/]+/[^/]+)/actions/runs/[0-9]+/job/(?<id>[0-9]+)")
        | "\(.repo)/actions/jobs/\(.id)"' "$work/rollup.json" >"$work/job-paths"
    : >"$work/jobs"
    while read -r path; do
        if gh api "repos/$path" </dev/null >"$work/job.json" 2>/dev/null; then cat "$work/job.json" >>"$work/jobs"; fi
    done <"$work/job-paths"
    jq --slurpfile jobs "$work/jobs" 'map((.detailsUrl // "") as $url
        | ([$jobs[] | .id as $id | select($id != null and ($url | endswith("/job/\($id)")))] | first) as $job
        | if $job then . + {job: $job} else . end)' "$work/rollup.json" >"$work/checks.json"
    checks_file="$work/checks.json"
    labels=$(jq -r '[.labels[]?.name] | join(",")' "$work/pr.json")
fi

[ -n "$base" ] && [ -n "$head" ] && [ -n "$body_file" ] || usage
base=$(git rev-parse --verify "$base^{commit}")
head=$(git rev-parse --verify "$head^{commit}")
mb=$(git merge-base "$base" "$head")

# Drop HTML comments and the PR template's own checklist wording, so template
# text is never read as evidence. A comment may span lines.
awk '
    {
        line = $0; out = ""
        while (1) {
            if (in_comment) {
                i = index(line, "-->")
                if (!i) { line = ""; break }
                line = substr(line, i + 3); in_comment = 0
            }
            i = index(line, "<!--")
            if (!i) { out = out line; break }
            out = out substr(line, 1, i - 1); line = substr(line, i + 4); in_comment = 1
        }
        print out
    }
' "$body_file" | sed '/An engine change has an integration test/d' >"$work/body"
body="$work/body"

issue_num=$(grep -ioE '(close[sd]?|fix(e[sd])?|resolve[sd]?) #[0-9]+' "$body" | head -n 1 | grep -oE '[0-9]+' || true)
[ -n "$issue_num" ] || issue_num=$(grep -ioE 'part of #[0-9]+' "$body" | head -n 1 | grep -oE '[0-9]+' || true)
if [ -n "$pr" ] && [ -z "$issue_file" ] && [ -n "$issue_num" ]; then
    gh issue view "$issue_num" --json body -q .body >"$work/issue.md" 2>/dev/null && issue_file="$work/issue.md" || true
fi

git diff --name-only "$mb" "$head" >"$work/files"
git diff -U0 "$mb" "$head" -- '*.rs' >"$work/rs.diff"

# The functions of each changed Rust file and Swift test file at the merge base
# and at the head, as "KIND<TAB>FILE<TAB>LANG:NAME" (scripts/list-tests.pl). R3,
# R5 and R6 compare these lists: a diff does not say which #[test] belongs to
# which fn, because git may keep a neighbour's #[test] line as context (#1558).
git -c core.quotePath=false diff --name-only --no-renames "$mb" "$head" -- '*.rs' 'tools/ferros-dev/Tests/*.swift' >"$work/sources"
# If a list cannot be made, all are left empty and $unlisted says why: an empty
# list then means "not known", never "no tests".
unlisted=""
for side in base head; do
    rev=$mb
    [ "$side" = base ] || rev=$head
    perl "$script_dir/list-tests.pl" "$rev" <"$work/sources" >"$work/fns.raw" 2>"$work/fns.err" \
        || unlisted="could not list the tests at $(printf %.7s "$rev"): scripts/list-tests.pl failed: $(tail -n 1 "$work/fns.err")"
    sort "$work/fns.raw" >"$work/fns.$side"
done
for side in base head; do
    [ -z "$unlisted" ] || : >"$work/fns.$side"
    grep '^test' "$work/fns.$side" >"$work/tests.$side" || true
    cut -f 3 "$work/tests.$side" | sort >"$work/names.$side"
done
comm -13 "$work/tests.base" "$work/tests.head" | cut -f 2,3 >"$work/tests.added"   # FILE<TAB>LANG:NAME
comm -23 "$work/tests.base" "$work/tests.head" | cut -f 3 | sort -u >"$work/names.removed"
comm -23 "$work/names.base" "$work/names.head" | sort -u >"$work/names.lost"       # fewer at the head, in all changed files together
comm -13 "$work/names.base" "$work/names.head" | sort -u >"$work/names.new"

has() { grep -qE "$1" "$work/files"; }
results="$work/results"
: >"$results"
emit() {
    jq -cn --arg id "$1" --arg name "$2" --arg status "$3" --arg ev "$4" \
        '{id: $id, name: $name, status: $status, evidence: ($ev | split("\n") | map(select(length > 0)))}' >>"$results"
}

short=$(printf %.7s "$head")
# Evidence of a local `just check` on this exact head: the same sentence names
# `just check` (not `just check-boundary`) and this head's short or full SHA.
# Backticks are ignored, so "`just check` passed on e6281c87" counts. A SHA in
# a later sentence does not.
local_check=0
tr '[:upper:]' '[:lower:]' <"$body" | tr -d '`' >"$work/body.lc"
if awk -v short="$(printf '%s' "$short" | tr '[:upper:]' '[:lower:]')" \
    -v full="$(printf '%s' "$head" | tr '[:upper:]' '[:lower:]')" '
    function cites(s,    rest, p, c) {
        rest = s
        while (1) {
            p = index(rest, "just check")
            if (!p) return 0
            c = substr(rest, p + 10, 1)
            if (c == "" || c !~ /[-a-z_.]/) return index(s, short) || index(s, full)
            rest = substr(rest, p + 10)
        }
    }
    {
        n = split($0, parts, ".")
        for (i = 1; i <= n; i++) if (cites(parts[i])) found = 1
    }
    END { exit found ? 0 : 1 }
' "$work/body.lc"; then local_check=1; fi

# CI conclusion of one job on the head: SUCCESS, FAILURE, PENDING or empty.
ci() {
    [ -n "$checks_file" ] || return 0
    jq -r --arg n "$1" '
        [.[] | select(.name == $n)] | first // empty
        | if (.status // "COMPLETED") != "COMPLETED" then "PENDING" else (.conclusion // .state // "") end' "$checks_file"
}
ci_url() {
    [ -n "$checks_file" ] || return 0
    jq -r --arg n "$1" '[.[] | select(.name == $n)] | first // empty | .detailsUrl // .targetUrl // empty' "$checks_file"
}
# Every check run (or commit status) on the head, one per line: "STATE<TAB>name<TAB>url",
# STATE one of SUCCESS, PENDING, FAILED, SKIPPED, NOSTEPS (ended without running
# a step: no runner took the job) or UNREAD (cancelled, steps not known).
ci_all() {
    [ -n "$checks_file" ] || return 0
    jq -r '.[]
        | (.name // .context // "?") as $n
        | (.job.steps // null) as $steps
        | (if (.status // "COMPLETED") != "COMPLETED" then "PENDING"
           else ((.conclusion // .state // "") | ascii_upcase
                 | if . == "SUCCESS" then "SUCCESS"
                   elif . == "PENDING" or . == "EXPECTED" then "PENDING"
                   elif . == "" or . == "SKIPPED" or . == "NEUTRAL" then "SKIPPED"
                   elif $steps == [] then "NOSTEPS"
                   elif . == "CANCELLED" and $steps == null then "UNREAD"
                   else "FAILED" end) end) as $s
        | "\($s)\t\($n)\t\(.detailsUrl // .targetUrl // "")"' "$checks_file"
}

# --run-checks and --mutants run code from the worktree: it must be the head, clean.
need_head_checkout() {
    [ "$(git rev-parse HEAD)" = "$head" ] || { echo "score-pr: $1 needs HEAD at $head" >&2; exit 64; }
    [ -z "$(git status --porcelain)" ] || { echo "score-pr: $1 needs a clean worktree" >&2; exit 64; }
}
[ "$run_checks" = 0 ] || need_head_checkout --run-checks
[ "$mutants" = 0 ] || need_head_checkout --mutants

# --- R1 Boundary ---------------------------------------------------------------

if ! has '\.rs$|Cargo\.(toml|lock)$'; then
    emit R1 "Platform boundary" na "no Rust or Cargo change"
elif [ "$run_checks" = 1 ]; then
    if just check-boundary >"$work/r1.log" 2>&1; then
        emit R1 "Platform boundary" pass "just check-boundary: exit 0 at $short"
    else
        emit R1 "Platform boundary" fail "just check-boundary: exit nonzero at $short
$(tail -n 5 "$work/r1.log")"
    fi
elif [ "$local_check" = 1 ]; then
    emit R1 "Platform boundary" pass "PR body cites just check at $short"
elif [ "$(ci build-linux)" = SUCCESS ]; then
    emit R1 "Platform boundary" pass "CI job that runs check-boundary passed at $short: build-linux $(ci_url build-linux)"
elif [ "$(ci macos)" = SUCCESS ]; then
    emit R1 "Platform boundary" pass "CI job that runs check-boundary passed at $short: macos $(ci_url macos)"
else
    emit R1 "Platform boundary" review "no evidence at $short: cite CI or a local run, or pass --run-checks"
fi

# --- R2 Checks pass on the exact head ------------------------------------------

# A failing CI job on the head fails the rule whatever the PR body claims. A job
# that ran no step says nothing about the code: it does not fail the rule, but a
# reviewer decides, also when the body cites a local run (#1524).
ci_all >"$work/ci"
ci_failed=$(awk -F '\t' '$1 == "FAILED" { print $2 ": " $3 }' "$work/ci")
ci_pending=$(awk -F '\t' '$1 == "PENDING" { printf " %s", $2 }' "$work/ci")
ci_no_result=$(awk -F '\t' '
    $1 == "NOSTEPS" { print "no result, ran no step (no runner): " $2 ": " $3 }
    $1 == "UNREAD" { print "no result, cancelled and its steps could not be read: " $2 ": " $3 }
' "$work/ci")
if [ -n "$ci_failed" ]; then
    emit R2 "Checks pass on head" fail "CI failed at $short:
$ci_failed
$ci_no_result"
elif [ "$run_checks" = 1 ]; then
    if just check >"$work/r2.log" 2>&1; then
        emit R2 "Checks pass on head" pass "just check: exit 0 at $short
$ci_no_result"
    else
        emit R2 "Checks pass on head" fail "just check: exit nonzero at $short
$(tail -n 5 "$work/r2.log")"
    fi
elif [ -n "$ci_no_result" ]; then
    if [ "$local_check" = 1 ]; then cited="PR body cites just check at $short; confirm it"
    else cited="no local run cited at $short: run just check there, or rerun the jobs"; fi
    emit R2 "Checks pass on head" review "$ci_no_result
$cited"
elif [ "$local_check" = 1 ]; then
    emit R2 "Checks pass on head" pass "PR body cites just check at $short"
else
    if ! has '\.rs$|Cargo\.(toml|lock)$|^scripts/|^\.cargo/|^\.config/|^tools/|^[Jj]ust[Ff]ile$|^rust-toolchain\.toml$'; then
        emit R2 "Checks pass on head" na "no change the checks cover"
    elif [ -n "$ci_pending" ]; then
        emit R2 "Checks pass on head" review "CI still running at $short:$ci_pending"
    elif [ "$(ci integration-macos)" = SUCCESS ] && [ "$(ci macos)" = SUCCESS ]; then
        emit R2 "Checks pass on head" pass "CI passed at $short:$(awk -F '\t' '$1 == "SUCCESS" { printf " %s", $2 }' "$work/ci")
$(ci_url integration-macos)"
    else
        emit R2 "Checks pass on head" review "no evidence at $short: cite 'just check' with the head SHA, CI, or pass --run-checks"
    fi
fi

# --- R3 Engine change has an integration test -----------------------------------

engine=$(grep -E '^crates/ferros-(core|controller|macos)/src/' "$work/files" || true)
if [ -z "$engine" ]; then
    emit R3 "Engine change has an integration test" na "no change under crates/ferros-core/src, crates/ferros-controller/src or crates/ferros-macos/src"
elif has '^crates/ferros-tests/.*\.rs$'; then
    # Name the tests the PR adds, so a reviewer sees which one covers the
    # engine change; a test file with no new #[test] fn is listed as edited.
    awk -F '\t' -v OFS='\t' '$1 ~ /^crates\/ferros-tests\// { sub(/^[a-z]*:/, "", $2); print $1, $2 }' \
        "$work/tests.added" >"$work/r3.added"
    : >"$work/r3"
    if [ -n "$unlisted" ]; then
        printf '%s\nchanged test files:\n' "$unlisted" >>"$work/r3"
    elif [ -s "$work/r3.added" ]; then
        echo "new tests:" >>"$work/r3"
        awk -F '\t' '{ print "  " $1 ": " $2 }' "$work/r3.added" >>"$work/r3"
    fi
    grep -E '^crates/ferros-tests/.*\.rs$' "$work/files" | while read -r f; do
        awk -F '\t' -v f="$f" '$1 == f { found = 1 } END { exit !found }' "$work/r3.added" \
            || if [ -n "$unlisted" ]; then echo "  $f"; else echo "edited, no new test: $f"; fi
    done >>"$work/r3"
    emit R3 "Engine change has an integration test" pass "$(cat "$work/r3")"
elif grep -qi 'no engine change' "$body"; then
    emit R3 "Engine change has an integration test" review "engine files changed but PR body says 'no engine change'; confirm:
$engine"
else
    emit R3 "Engine change has an integration test" fail "engine files changed, nothing under crates/ferros-tests:
$engine"
fi

# --- R4 No bare #[ignore] --------------------------------------------------------

awk '
    /^\+\+\+ / { file = substr($0, 7); next }
    /^@@ / { split($3, a, ","); line = substr(a[1], 2) + 0; next }
    /^\+/ {
        text = substr($0, 2)
        if (text ~ /^[ \t]*#\[ignore[ \t]*\]/) print file ":" line ": bare #[ignore]"
        else if (text ~ /^[ \t]*#\[ignore[ \t]*=/ && text !~ /#[0-9]+/) print file ":" line ": #[ignore] reason names no issue (#N)"
        line++
    }
' "$work/rs.diff" >"$work/r4"
if [ -s "$work/r4" ]; then
    emit R4 "No bare #[ignore]" fail "$(cat "$work/r4")"
elif grep -qE '^\+[[:space:]]*#\[ignore' "$work/rs.diff"; then
    emit R4 "No bare #[ignore]" pass "$(grep -E '^\+[[:space:]]*#\[ignore' "$work/rs.diff" | sed 's/^+[[:space:]]*//')"
else
    emit R4 "No bare #[ignore]" na "no #[ignore] added"
fi

# --- R5 No dropped tests ----------------------------------------------------------

# A name with fewer tests at the head than at the merge base, counted over all
# changed files, was dropped; one that only changed file is taken as moved. A test in an
# unchanged file with the same name is another test. If the function is still
# there but is no longer seen as a test, a reviewer decides.
: >"$work/r5"
: >"$work/r5.unsure"
count() { awk -F '\t' -v k="$2" -v n="$3" '$1 == k && $3 == n { c++ } END { print c + 0 }' "$work/fns.$1"; }
while read -r name; do
    if [ "$(count head fn "$name")" -gt "$(count base fn "$name")" ]; then
        echo "fn ${name#*:} is no longer marked as a test at $short" >>"$work/r5.unsure"
    else
        echo "test fn ${name#*:} removed and not found at $short: $(awk -F '\t' -v n="$name" '$3 == n { printf "%s%s", sep, $2; sep = ", " }' "$work/tests.base")" >>"$work/r5"
    fi
done <"$work/names.lost"
if [ "$(count base odd rust:-)" -gt "$(count head odd rust:-)" ]; then
    echo "a #[test] whose function name the script cannot read (a macro?) was removed" >>"$work/r5.unsure"
fi
# A file whose `mod name;` is gone but that still exists: its tests no longer run.
# mod_files SIDE: the files the modules can be in, next to the declaring file or
# in the directory named after it.
mod_files() {
    awk -F '\t' '$1 == "mod" {
        name = $3; sub(/^rust:/, "", name)
        dir = $2; sub(/[^\/]*$/, "", dir)
        stem = $2; sub(/\.rs$/, "", stem)
        print dir name ".rs"; print dir name "/mod.rs"
        print stem "/" name ".rs"; print stem "/" name "/mod.rs"
    }' "$work/fns.$1" | sort -u
}
mod_files base >"$work/mods.base"
mod_files head >"$work/mods.head"
git -c core.quotePath=false ls-tree -r --name-only --full-tree "$head" >"$work/tree"
sort "$work/tree" -o "$work/tree"
comm -23 "$work/mods.base" "$work/mods.head" | comm -12 - "$work/tree" \
    | sed 's/^/its mod line was removed but the file is still there, so its tests may no longer run: /' >>"$work/r5.unsure"
if [ -n "$unlisted" ]; then
    emit R5 "No dropped tests" review "$unlisted"
elif [ -s "$work/r5" ]; then
    emit R5 "No dropped tests" fail "$(cat "$work/r5" "$work/r5.unsure")"
elif [ -s "$work/r5.unsure" ]; then
    emit R5 "No dropped tests" review "$(cat "$work/r5.unsure")"
elif [ -s "$work/names.removed" ]; then
    emit R5 "No dropped tests" pass "removed tests still exist at $short (moved; the same name does not prove the same test):
$(comm -23 "$work/tests.base" "$work/tests.head" | cut -f 2,3 | awk -F '\t' '
        NR == FNR { to[$2] = to[$2] " " $1; next }
        ++n <= 20 { name = $2; sub(/^[a-z]*:/, "", name); print name ": " $1 " ->" to[$2] }
        END { if (n > 20) print "and " n - 20 " more" }' "$work/tests.added" -)"
else
    emit R5 "No dropped tests" na "no test function removed"
fi

# --- R6 Fail-then-pass evidence ----------------------------------------------------

# Changed test files, or a test added anywhere (a unit test inside a source file).
tests=$(grep -E '^crates/ferros-tests/|/tests/|tests\.rs$|^tools/ferros-dev/Tests/' "$work/files" || cat "$work/names.new")
# Without the lists, a changed source file may hold a new test.
if [ -n "$unlisted" ] && [ -s "$work/sources" ]; then tests="$tests $unlisted"; fi
# Failing-before evidence in the body: the non-blank lines under a "Failing
# before" or "Fail-then-pass" heading (an empty template section is not
# evidence), else a non-heading line that names a `just mutants` run, states
# in one sentence that a test fails before/without/with the fix disabled or
# reverted, or states that it failed and passes after/with the change.
awk '
    { low = tolower($0) }
    low ~ /^#+[ \t]*fail(s|ed|ing)?[ \t]+(before|without)/ || low ~ /^#+[ \t]*fail-then-pass([^a-z]|$)/ { on = 1; next }
    /^#/ { on = 0; next }
    on && NF { print }
' "$body" >"$work/r6.ev"
[ -s "$work/r6.ev" ] || awk '
    /^#/ { next }
    {
        low = tolower($0)
        if (low ~ /just mutants/ && low !~ /(not|never|n.t)( been)? run/) { print; next }
        n = split(low, sents, /\.[ \t]+/)
        for (i = 1; i <= n; i++) {
            s = sents[i]
            if (s !~ /(^|[^a-z])fail(s|ed|ing)?([^a-z]|$)/) continue
            unfixed = (s ~ /(^|[^a-z])(before|without|disabled|reverted|unfixed|undone)([^a-z]|$)/) \
                || (s ~ /(^|[^a-z])(commented out|prior to)([^a-z]|$)/)
            pass_after = (s ~ /(^|[^a-z])pass(es|ed|ing)?([^a-z]|$)/) \
                && (s ~ /(^|[^a-z])(after|with it|with the (fix|change|patch)|now pass|then[^a-z]+pass|fail-then-pass|against the new|on this branch)([^a-z]|$)/)
            if (unfixed || pass_after) { print; break }
        }
    }
' "$body" >"$work/r6.ev"
if [ -z "$engine" ] && [ -z "$tests" ]; then
    emit R6 "Fail-then-pass evidence" na "no engine or test change"
elif [ "$mutants" = 1 ]; then
    status=0
    just mutants "$mb" >"$work/r6.log" 2>&1 || status=$?
    case "$status" in
        0) emit R6 "Fail-then-pass evidence" pass "just mutants $(printf %.7s "$mb"): no missed mutants" ;;
        2) emit R6 "Fail-then-pass evidence" fail "just mutants: missed mutants (changed lines no test notices)
$(grep -E 'MISSED' "$work/r6.log" | head -n 10)" ;;
        *) emit R6 "Fail-then-pass evidence" review "just mutants exited $status (3 timeout, 4 baseline fails)
$(tail -n 5 "$work/r6.log")" ;;
    esac
elif [ -s "$work/r6.ev" ]; then
    emit R6 "Fail-then-pass evidence" pass "$(head -n 3 "$work/r6.ev")"
else
    emit R6 "Fail-then-pass evidence" review "engine or test change with no failing-before evidence in the PR body; ask for it or pass --mutants"
fi

# --- R7 PR links its issue -------------------------------------------------------

link=$(grep -ioE '(close[sd]?|fix(e[sd])?|resolve[sd]?|part of) #[0-9]+' "$body" | head -n 3 | tr '\n' ' ' || true)
if [ -n "$link" ]; then
    emit R7 "PR links its issue" pass "$link"
else
    emit R7 "PR links its issue" fail "no 'Closes #N' or 'Part of #N' in the PR body"
fi

# --- R8 Scope ---------------------------------------------------------------------

if [ -z "$issue_file" ]; then
    emit R8 "Diff stays in scope" na "no linked issue body to read owned paths from"
else
    awk '
        /^##[ \t]+Owned paths/ { on = 1; next }
        /^##/ { on = 0 }
        on {
            s = $0
            while (match(s, /`[^`]+`/)) {
                print substr(s, RSTART + 1, RLENGTH - 2)
                s = substr(s, RSTART + RLENGTH)
            }
        }
    ' "$issue_file" >"$work/owned"
    if [ ! -s "$work/owned" ]; then
        emit R8 "Diff stays in scope" na "linked issue lists no owned paths"
    else
        : >"$work/r8"
        while read -r f; do
            inside=0
            while read -r p; do
                p=${p%/}
                # shellcheck disable=SC2254
                case "$f" in "$p"|"$p"/*|$p) inside=1; break ;; esac
            done <"$work/owned"
            [ "$inside" = 1 ] || echo "$f" >>"$work/r8"
        done <"$work/files"
        if [ -s "$work/r8" ]; then
            emit R8 "Diff stays in scope" review "outside the issue's owned paths; small related fixes are allowed:
$(cat "$work/r8")"
        else
            emit R8 "Diff stays in scope" pass "all changed files under the issue's owned paths"
        fi
    fi
fi

# --- R9 Docs drift ----------------------------------------------------------------

facing=$(grep -E '^crates/ferros/src/' "$work/files" || true)
if [ -z "$facing" ]; then
    emit R9 "Docs match behavior" na "no change under crates/ferros/src (CLI, REPL, JSON, DAP)"
elif has '\.md$|^website/|^docs/'; then
    emit R9 "Docs match behavior" pass "docs changed with the front end: $(grep -E '\.md$|^website/|^docs/' "$work/files" | tr '\n' ' ')"
else
    emit R9 "Docs match behavior" review "front-end change with no docs change; check README, --help, docs/ and website (just docs-drift):
$facing"
fi

# --- R10 Doc claims true at head -------------------------------------------------

claims=$(grep -E '(^|/)README\.md$|^docs/guide/|^website/src/|^skills/' "$work/files" || true)
if [ -z "$claims" ]; then
    emit R10 "Doc claims true at head" na "no change to a README, docs/guide/, website/src/ or skills/"
else
    emit R10 "Doc claims true at head" review "user-facing docs changed; check each changed sentence that describes CLI, RPC, DAP or engine behavior against the code at the head:
$claims"
fi

# --- R11 Changelog entry ---------------------------------------------------------

fragments=$(git diff --name-only --diff-filter=AR "$mb" "$head" -- changelog.d | grep -v '/README\.md$' || true)
bad_fragments=$(printf '%s\n' "$fragments" | grep -vE '^changelog\.d/([A-Za-z0-9_-]+\.(added|changed|deprecated|removed|fixed|security|internal)|_release)\.md$' | grep . || true)
if [ -n "$bad_fragments" ]; then
    emit R11 "Changelog entry" fail "fragment name is not changelog.d/<name>.<type>.md with a known type:
$bad_fragments"
elif [ -n "$fragments" ]; then
    emit R11 "Changelog entry" pass "$fragments"
elif printf ',%s,' "$labels" | grep -q ',no-changelog,'; then
    emit R11 "Changelog entry" pass "labeled no-changelog"
else
    emit R11 "Changelog entry" fail "no fragment added under changelog.d/ and no no-changelog label"
fi

# --- Roll-up ----------------------------------------------------------------------

jq -s --arg base "$mb" --arg head "$head" --arg pr "$pr" '
    {
        pr: (if $pr == "" then null else ($pr | tonumber) end),
        base: $base,
        head: $head,
        verdict: (if any(.[]; .status == "fail") then "fail"
                  elif any(.[]; .status == "review") then "review"
                  else "pass" end),
        rules: .
    }' "$results" >"$work/score.json"

if [ "$json" = 1 ]; then
    cat "$work/score.json"
else
    jq -r '
        "score-pr \(if .pr then "#\(.pr) " else "" end)base \(.base[0:7]) head \(.head[0:7])",
        "",
        (.rules[] | "\(.id)  \(.status | ascii_upcase | . + "      " | .[0:6])  \(.name)",
            (.evidence[] | "              \(.)")),
        "",
        "verdict: \(.verdict)"' "$work/score.json"
fi

case "$(jq -r .verdict "$work/score.json")" in
    pass) exit 0 ;;
    fail) exit 1 ;;
    *) exit 2 ;;
esac
