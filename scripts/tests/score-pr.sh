#!/bin/sh
# Backticks in single-quoted fixture text are literal Markdown.
# shellcheck disable=SC2016
# Tests for scripts/score-pr.sh. Each case builds a throwaway git repository,
# commits a base and a head, and asserts the status of named rules and the
# verdict. Needs git and jq; no network, no gh.
# Usage: just test-scripts
#        sh scripts/tests/score-pr.sh

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
scorer="$script_dir/../score-pr.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/score-pr-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM
failures=0 cases=0

# new_repo NAME: an empty repository with one base commit holding an engine file and a test.
new_repo() {
    dir="$work/$1"
    mkdir -p "$dir/crates/ferros-core/src" "$dir/crates/ferros-tests/tests/native" "$dir/crates/ferros/src"
    cd "$dir"
    git init -q
    git config user.email test@example.invalid
    git config user.name test
    printf 'pub fn engine() {}\n' >crates/ferros-core/src/lib.rs
    printf '#[test]\nfn keeps_working() {}\n\n#[test]\nfn old_check() {}\n' >crates/ferros-tests/tests/native/area.rs
    printf 'fn main() {}\n' >crates/ferros/src/main.rs
    printf '# Readme\n' >README.md
    git add -A
    git commit -qm base
    base=$(git rev-parse HEAD)
}

commit_head() {
    git add -A
    git commit -qm head
    head=$(git rev-parse HEAD)
}

# score BODY [ISSUE] [CHECKS]: run the scorer on base..head; sets $out to its
# JSON and $rc to its exit status. Extra scorer flags go in $flags.
score() {
    printf '%s\n' "$1" >"$work/body.md"
    set -- --repo "$dir" --base "$base" --head "$head" --body "$work/body.md" --json ${2:+--issue "$2"} ${3:+--checks "$3"}
    rc=0
    # shellcheck disable=SC2086
    out=$(sh "$scorer" "$@" ${flags:-} 2>"$work/stderr") || rc=$?
}

# checks NAME:CONCLUSION...: a statusCheckRollup file of check runs.
# A conclusion of PENDING writes an IN_PROGRESS check run with null conclusion.
checks() {
    for c in "$@"; do
        n=${c%%:*}
        v=${c##*:}
        if [ "$v" = PENDING ]; then
            jq -cn --arg n "$n" '{name: $n, status: "IN_PROGRESS", conclusion: null, detailsUrl: "https://ci.invalid/\($n)"}'
        else
            jq -cn --arg n "$n" --arg c "$v" '{name: $n, status: "COMPLETED", conclusion: $c, detailsUrl: "https://ci.invalid/\($n)"}'
        fi
    done | jq -s . >"$work/checks.json"
}

# expect_rc CASE STATUS: the scorer's exit status.
expect_rc() {
    cases=$((cases + 1))
    if [ "$rc" = "$2" ]; then
        echo "ok   $1: exit $2"
    else
        echo "FAIL $1: exit expected $2, got $rc"; sed 's/^/       /' "$work/stderr"
        failures=$((failures + 1))
    fi
}

# expect CASE RULE STATUS (RULE "verdict" checks the roll-up).
expect() {
    cases=$((cases + 1))
    if [ "$2" = verdict ]; then
        got=$(printf '%s' "$out" | jq -r .verdict)
    else
        got=$(printf '%s' "$out" | jq -r --arg id "$2" '.rules[] | select(.id == $id) | .status')
    fi
    if [ "$got" = "$3" ]; then
        echo "ok   $1: $2 = $3"
    else
        echo "FAIL $1: $2 expected $3, got ${got:-<missing>}"
        printf '%s\n' "$out" | jq -c '.rules[] | {id, status, evidence}' | sed 's/^/       /'
        failures=$((failures + 1))
    fi
}

good_body='Closes #1

## Failing before
the new test fails without the change.

just check passed.'

# --- Good PR: engine change, test, evidence ---------------------------------------
new_repo good
printf 'pub fn engine() { let _ = 1; }\n' >crates/ferros-core/src/lib.rs
printf '#[test]\nfn keeps_working() {}\n\n#[test]\nfn old_check() {}\n\n#[test]\nfn new_check() {}\n' >crates/ferros-tests/tests/native/area.rs
mkdir -p changelog.d
printf 'Engine does more ([#1](https://example.invalid/1)).\n' >changelog.d/1.added.md
commit_head
score "$good_body
just check passed at $(printf %.7s "$head")."
expect good R2 pass
expect good R3 pass
expect good R4 na
expect good R5 na
expect good R6 pass
expect good R7 pass
expect good R11 pass
expect good verdict pass

# --- just check on another commit does not count for the head ------------------------
score "Closes #1. just check passed at 0000000. The amend to $(printf %.7s "$head") touched docs."
expect check-other-sha R2 review
score "Closes #1. just check passed on \`$(printf %.7s "$head")\`."
expect check-head-sha R2 pass

# --- #1017: 8-char and full SHA, and the SHA not only after "at"/"on" ----------
score "Closes #1. \`just check\` passed on $(printf %.8s "$head")."
expect check-8char R2 pass
score "Closes #1. On commit $head, \`just check\` passed."
expect check-full-sha R2 pass
score "Closes #1. just check-boundary passed at $(printf %.7s "$head")."
expect check-boundary-not-check R2 review

# --- #1017: "without the fix it failed" is failing-before evidence -------------
score "Closes #1. Without the fix it failed 3/3 at idle; with the fix it passed 5/5."
expect without-the-fix R6 pass

# --- #1249: fail-then-pass wording beyond "before"/"without" -------------------
score "Closes #1. The new test fails with the fix disabled."
expect disabled-fix R6 pass
score 'Closes #1. Fail-then-pass: with the core marking disabled (`innermost.polling = false`), `async_tokio::multi_thread_runtime_tasks` and `cli::async_tasks_task_selection_and_bt_async_on_tokio` both fail; with it, they pass.'
expect disabled-fix-pr1248 R6 pass
score "Closes #1. With the fix reverted, the new test fails."
expect reverted-fix R6 pass
score "Closes #1. The new test failed on trunk and passes after the fix."
expect failed-then-passed-after R6 pass
score 'Closes #1

## Fail-then-pass
The new test failed on base and passes with the change.'
expect fail-then-pass-heading R6 pass
score 'Closes #1

## Fail-then-pass

## Checks'
expect empty-fail-then-pass-heading R6 review
score "Closes #1. Adds a thing. All tests pass."
expect no-failing-before-evidence R6 review
score 'Closes #1. All tests pass. `just mutants` was not run.'
expect mutants-not-run R6 review
score 'Closes #1. `just mutants` has 0 missed mutants.'
expect mutants-run R6 pass
score "Closes #1. Returns an error if validation fails; otherwise passes the value through."
expect fail-pass-not-evidence R6 review
score "Closes #1. Fixes a crash when reading fails. We also cleaned up docs before merging."
expect fail-and-before-separate-sentences R6 review

# --- A failing CI job beats a local-check claim (#625) -----------------------------
checks macos:SUCCESS integration-macos:FAILURE
score "Closes #1. just check passed at $(printf %.7s "$head")." "" "$work/checks.json"
expect ci-fail-over-claim R2 fail

# --- Every check run counts, not only a fixed list (#625) ---------------------------
checks macos:SUCCESS integration-macos:SUCCESS build-linux:SUCCESS deny:SUCCESS tools-macos:FAILURE
score "Closes #1." "" "$work/checks.json"
expect ci-tools-macos R2 fail
checks macos:SUCCESS integration-macos:SUCCESS 'values (newest debuggee):FAILURE'
score "Closes #1." "" "$work/checks.json"
expect ci-values-matrix R2 fail
checks macos:SUCCESS integration-macos:SUCCESS tools-macos:SKIPPED
score "Closes #1." "" "$work/checks.json"
expect ci-all-green R2 pass
checks macos:PENDING integration-macos:SUCCESS
score "Closes #1." "" "$work/checks.json"
expect ci-pending-rust R2 review

# --- --mutants needs HEAD at --head and a clean tree, like --run-checks (#625) --------
printf 'dirty\n' >>README.md
flags=--mutants score "$good_body"
expect_rc mutants-dirty 64
git checkout -q README.md
git checkout -q "$base"
flags=--mutants score "$good_body"
expect_rc mutants-other-head 64
git checkout -q -

# --- Engine change without a test ------------------------------------------------
new_repo no-test
printf 'pub fn engine() { let _ = 2; }\n' >crates/ferros-core/src/lib.rs
commit_head
score "$good_body"
expect no-test R3 fail
expect no-test R4 na
expect no-test R7 pass
expect no-test verdict fail

# --- "No engine change" claim needs a reviewer -------------------------------------
score "Closes #1. No engine change."
expect no-engine-claim R3 review

# --- #1017: R3 names added tests and marks edit-only test files ---------------------
new_repo r3-evidence
printf 'pub fn engine() { let _ = 3; }\n' >crates/ferros-core/src/lib.rs
printf '#[test]\nfn keeps_working() { let _ = 1; }\n\n#[test]\nfn old_check() {}\n' >crates/ferros-tests/tests/native/area.rs
printf '#[test]\n#[ignore = "slow, #9"]\nfn covers_the_fix() {}\n\nfn helper() {}\n' >crates/ferros-tests/tests/native/fix.rs
commit_head
score "$good_body"
expect r3-evidence R3 pass
cases=$((cases + 1))
if printf '%s' "$out" | jq -e '[.rules[] | select(.id == "R3") | .evidence[]] as $e
    | ($e | any(test("fix.rs: covers_the_fix$")))
    and ($e | any(test("^edited, no new test: .*area.rs$")))
    and ($e | all(test("helper|fix.rs$") | not))' >/dev/null; then
    echo "ok   r3-evidence: R3 names the new test and the edited file"
else
    echo "FAIL r3-evidence: R3 evidence"; printf '%s\n' "$out" | jq -c '.rules[] | select(.id == "R3")' | sed 's/^/       /'
    failures=$((failures + 1))
fi

# --- A controller change is an engine change (#625) --------------------------------
new_repo controller
mkdir -p crates/ferros-controller/src
printf 'pub fn worker() {}\n' >crates/ferros-controller/src/lib.rs
commit_head
score "$good_body"
expect controller R3 fail


# --- Bare #[ignore] and an ignore that names no issue ------------------------------
new_repo bare-ignore
printf '#[test]\n#[ignore]\nfn keeps_working() {}\n\n#[test]\n#[ignore = "flaky"]\nfn old_check() {}\n' >crates/ferros-tests/tests/native/area.rs
commit_head
score "$good_body"
expect bare-ignore R4 fail
expect bare-ignore R3 na
expect bare-ignore verdict fail
cases=$((cases + 1))
if printf '%s' "$out" | jq -e '[.rules[] | select(.id == "R4") | .evidence[]] | (any(test("area.rs:2: bare")) and any(test("area.rs:6: .*names no issue")))' >/dev/null; then
    echo "ok   bare-ignore: R4 evidence names both lines"
else
    echo "FAIL bare-ignore: R4 evidence"; failures=$((failures + 1))
fi

# --- Ignore with an issue reason passes -------------------------------------------
new_repo named-ignore
printf '#[test]\n#[ignore = "fails until #42"]\nfn keeps_working() {}\n\n#[test]\nfn old_check() {}\n' >crates/ferros-tests/tests/native/area.rs
commit_head
score "$good_body"
expect named-ignore R4 pass

# --- Deleted test ----------------------------------------------------------------
new_repo dropped
printf '#[test]\nfn keeps_working() {}\n' >crates/ferros-tests/tests/native/area.rs
commit_head
score "$good_body"
expect dropped R5 fail
expect dropped verdict fail

# --- Moved test is not dropped ---------------------------------------------------
new_repo moved
printf '#[test]\nfn keeps_working() {}\n' >crates/ferros-tests/tests/native/area.rs
printf '#[test]\nfn old_check() {}\n' >crates/ferros-tests/tests/native/other.rs
commit_head
score "$good_body"
expect moved R5 pass

# --- Missing issue link ----------------------------------------------------------
new_repo no-link
printf 'pub fn engine() { let _ = 3; }\n' >crates/ferros-core/src/lib.rs
printf '#[test]\nfn keeps_working() {}\n\n#[test]\nfn old_check() {}\n\n#[test]\nfn new_check() {}\n' >crates/ferros-tests/tests/native/area.rs
commit_head
score 'Adds a thing. Fails before: yes.'
expect no-link R7 fail
expect no-link R3 pass
expect no-link verdict fail

# --- Template comment is not a link or evidence ------------------------------------
score '<!-- Link the issue: Closes #n or Part of #n. -->'
expect template-only R7 fail
expect template-only R6 review

# --- A multi-line comment is not a link either (#625) -------------------------------
score '<!--
Closes #1
-->
Adds a thing.'
expect multiline-comment R7 fail
score 'Before <!-- one --> mid <!-- two
Closes #2 --> Part of #3'
expect comment-tail-kept R7 pass

# --- Empty "Failing before" template section is not evidence ----------------------
score 'Closes #1

## Failing before

## Checks'
expect empty-failing-section R6 review

# --- Scope: owned paths from the issue ---------------------------------------------
printf '## Owned paths\n- `crates/ferros-core/src/lib.rs`\n\n## Acceptance\n' >"$work/issue.md"
score "$good_body" "$work/issue.md"
expect out-of-scope R8 review
printf '## Owned paths\n- `crates/ferros-core/src/lib.rs`\n- `crates/ferros-tests/tests/native/`\n' >"$work/issue.md"
score "$good_body" "$work/issue.md"
expect in-scope R8 pass

# --- #1244: every backticked token on an Owned paths line counts -------------------
printf '## Owned paths\n- `crates/ferros-core/src/other.rs`, `crates/ferros-core/src/lib.rs`, `crates/ferros-tests/tests/native/*.rs`\n' >"$work/issue.md"
score "$good_body" "$work/issue.md"
expect in-scope-multi-per-line R8 pass
printf '## Owned paths\n- `crates/ferros-core/src/other.rs`, `crates/ferros-core/src/lib.rs`\n' >"$work/issue.md"
score "$good_body" "$work/issue.md"
expect out-of-scope-multi-per-line R8 review

# --- Front-end change without docs -----------------------------------------------
new_repo frontend
printf 'fn main() { println!("new flag"); }\n' >crates/ferros/src/main.rs
commit_head
score "$good_body"
expect frontend R9 review
expect frontend R3 na
printf 'fn main() { println!("newer flag"); }\n' >crates/ferros/src/main.rs
printf '# Readme\n\n`--new-flag`\n' >README.md
commit_head
score "$good_body"
expect frontend-docs R9 pass

expect frontend-docs R10 review

# --- Docs-only change still needs its claims checked (#788) -----------------------
new_repo docs-only
mkdir -p docs/guide
printf 'Attach output arrives as `output` events.\n' >docs/guide/cli.md
commit_head
flags="--labels docs,no-changelog" score "Closes #1."
flags=""
expect docs-only R11 pass
expect docs-only R9 na
expect docs-only R10 review
expect docs-only verdict review

# --- #1227: pending CI does not override R2 N/A, but failing CI still fails R2 ----
checks macos:PENDING website:PENDING
score "Closes #1." "" "$work/checks.json"
expect docs-only-pending-ci R2 na
checks website:FAILURE
score "Closes #1." "" "$work/checks.json"
expect docs-only-failing-ci R2 fail

new_repo scripts-pending
mkdir -p scripts
printf '#!/bin/sh\necho hi\n' >scripts/helper.sh
commit_head
checks macos:PENDING
score "Closes #1." "" "$work/checks.json"
expect scripts-pending-ci R2 review

new_repo cargo-pending
mkdir -p .cargo
printf '[alias]\n' >.cargo/config.toml
commit_head
checks macos:PENDING
score "Closes #1." "" "$work/checks.json"
expect cargo-pending-ci R2 review

# --- A user agent skill makes claims too (#1056) ---------------------------------
new_repo skill-docs
mkdir -p skills/ferros-debug
printf -- '---\nname: ferros-debug\n---\nRun `ferros launch --json`.\n' >skills/ferros-debug/SKILL.md
commit_head
score "Closes #1."
expect skill-docs R10 review

# --- Engine-only change has no doc claims ----------------------------------------
new_repo no-docs
printf 'pub fn engine() { let _ = 4; }\n' >crates/ferros-core/src/lib.rs
commit_head
score "$good_body"
expect no-docs R10 na

# --- R11: a changelog fragment or the no-changelog label (#1123) -----------------
new_repo changelog
printf 'pub fn engine() { let _ = 5; }\n' >crates/ferros-core/src/lib.rs
commit_head
flags=""
score "$good_body"
expect changelog-missing R11 fail
flags="--labels no-changelog-ish" score "$good_body"
expect changelog-label-prefix R11 fail
flags="--labels no-changelog" score "$good_body"
expect changelog-label R11 pass
flags=""
mkdir -p changelog.d
printf 'Readme.\n' >changelog.d/README.md
commit_head
score "$good_body"
expect changelog-readme-only R11 fail
printf 'Entry.\n' >changelog.d/7.feature.md
commit_head
score "$good_body"
expect changelog-bad-type R11 fail
git rm -q changelog.d/7.feature.md
printf 'Entry.\n' >changelog.d/7.fixed.md
commit_head
score "$good_body"
expect changelog-fragment R11 pass
printf -- '---\ntitle: T\n---\nSummary.\n' >changelog.d/_release.md
commit_head
score "$good_body"
expect changelog-release-file R11 pass

echo
echo "$((cases - failures))/$cases passed"
[ "$failures" = 0 ]
