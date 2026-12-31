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

# expect_evidence CASE RULE REGEX: some evidence line of the rule matches.
expect_evidence() {
    cases=$((cases + 1))
    if printf '%s' "$out" | jq -e --arg id "$2" --arg re "$3" \
        'any(.rules[] | select(.id == $id) | .evidence[]; test($re))' >/dev/null; then
        echo "ok   $1: $2 evidence has '$3'"
    else
        echo "FAIL $1: $2 evidence lacks '$3'"
        printf '%s\n' "$out" | jq -c --arg id "$2" '.rules[] | select(.id == $id)' | sed 's/^/       /'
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

# --- #1558: a removed test whose #[test] line git keeps as context -----------------
# area NAME HEAD_TEXT: a repository whose three tests become HEAD_TEXT.
three_tests='#[test]\nfn first() {\n    one();\n}\n\n#[test]\nfn second() {\n    two();\n}\n\n#[test]\nfn third() {\n    three();\n}\n'
area_file=crates/ferros-tests/tests/native/area.rs
area() {
    new_repo "$1"
    # Let git slide a removed block down to the next #[test] line.
    git config diff.indentHeuristic false
    printf '%b' "$three_tests" >$area_file
    commit_head
    base=$head
    printf '%b' "$2" >$area_file
    commit_head
    score "$good_body"
}
area r5-context '#[test]\nfn first() {\n    one();\n}\n\n#[test]\nfn third() {\n    three();\n}\n'
# The premise: the diff does not remove "#[test]" and "fn second" together.
cases=$((cases + 1))
if git diff -U0 "$base" "$head" | grep -A1 '^-#\[test\]' | grep -q '^-fn second'; then
    echo "FAIL r5-context: git removed the test's own #[test] line"; failures=$((failures + 1))
else
    echo "ok   r5-context: git kept the #[test] line as context"
fi
expect r5-context R5 fail
expect_evidence r5-context R5 '^test fn second removed .*area\.rs$'
area r5-renamed '#[test]\nfn first() {\n    one();\n}\n\n#[test]\nfn other() {\n    two();\n}\n\n#[test]\nfn third() {\n    three();\n}\n'
expect r5-renamed R5 fail
expect_evidence r5-renamed R5 '^test fn second removed'
area r5-commented '#[test]\nfn first() {\n    one();\n}\n\n/*\n#[test]\nfn second() {\n    two();\n}\n*/\n\n#[test]\nfn third() {\n    three();\n}\n'
expect r5-commented-out R5 fail
area r5-quoted '#[test]\nfn first() {\n    one("//", '"'\"'"');\n}\n\nconst S: &str = r#"\n#[test]\nfn second() {}\n"#;\n\n#[test]\nfn third() {\n    three();\n}\n'
expect r5-only-in-a-string R5 fail
area r5-unmarked '#[test]\nfn first() {\n    one();\n}\n\nfn second() {\n    two();\n}\n\n#[test]\nfn third() {\n    three();\n}\n'
expect r5-unmarked R5 review
expect_evidence r5-unmarked R5 '^fn second is no longer marked'

# Attributes and comments between #[test] and fn, and other forms of the same test.
area r5-attributes '#[test]\n#[should_panic(expected = "a ] b")]\n// why\nfn first() {}\n\n#[allow(dead_code)]\n#[test]\npub(crate) fn second() {}\n\n#[tokio::test(flavor = "current_thread")]\nasync fn third() {}\n'
expect r5-attributes R5 na
base=$head
printf '#[test]\npub fn unrelated() {}\n' >$area_file
commit_head
score "$good_body"
expect_evidence r5-attributes-removed R5 'fn first removed'
expect_evidence r5-attributes-removed R5 'fn second removed'
expect_evidence r5-attributes-removed R5 'fn third removed'

# A test that becomes #[ignore] still exists; R4 judges the ignore.
area r5-ignored '#[test]\nfn first() {\n    one();\n}\n\n#[test]\n#[ignore]\nfn second() {\n    two();\n}\n\n#[test]\nfn third() {\n    three();\n}\n'
expect r5-ignored R5 na
expect r5-ignored R4 fail

# A deleted file drops its tests; a renamed file or a moved test does not.
new_repo r5-deleted
git rm -q $area_file
commit_head
score "$good_body"
expect r5-deleted-file R5 fail
expect_evidence r5-deleted-file R5 'fn keeps_working removed'
new_repo r5-file-renamed
git mv $area_file crates/ferros-tests/tests/native/renamed.rs
commit_head
score "$good_body"
expect r5-renamed-file R5 pass

# A test or helper with the same name in an unchanged file is not the removed test.
new_repo r5-namesake
printf '#[test]\nfn old_check() {}\n' >crates/ferros-tests/tests/native/namesake.rs
commit_head
base=$head
printf '#[test]\nfn keeps_working() {}\n' >$area_file
commit_head
score "$good_body"
expect r5-namesake R5 fail

# A #[test] in a macro has no name to compare: a reviewer looks at its removal.
new_repo r5-macro
printf 'macro_rules! t { ($n:ident) => {\n    #[test]\n    fn $n() {}\n} }\nt!(a);\n' >crates/ferros-tests/tests/native/made.rs
commit_head
base=$head
git rm -q crates/ferros-tests/tests/native/made.rs
commit_head
score "$good_body"
expect r5-macro R5 review

# --- #1558: R3 names a new test whose #[test] line git shows as context -------------
new_repo r3-context
printf 'pub fn engine() { let _ = 6; }\n' >crates/ferros-core/src/lib.rs
printf '#[test]\nfn keeps_working() {}\n\n#[test]\nfn between() {}\n\n#[test]\nfn old_check() {}\n' >$area_file
commit_head
score "$good_body"
expect_evidence r3-context R3 'area\.rs: between$'

# --- #1558: Swift tests of ferros-dev count for R2, R5 and R6 ------------------------
new_repo swift
swift_dir=tools/ferros-dev/Tests/ferros-devTests
mkdir -p $swift_dir
swift_file=$swift_dir/AreaTests.swift
printf 'final class AreaTests: XCTestCase {\n    func testOne() {\n        one()\n    }\n\n    func testTwo() throws {\n        two()\n    }\n\n    private func testHelper() {}\n}\n' >$swift_file
commit_head
base=$head
printf 'final class AreaTests: XCTestCase {\n    func testOne() {\n        uno()\n    }\n\n    func testTwo() throws {\n        two()\n    }\n}\n' >$swift_file
commit_head
score 'Closes #1.'
expect swift-changed R6 review
expect swift-changed R5 na
expect swift-changed R2 review
base=$head
printf 'final class AreaTests: XCTestCase {\n    func testOne() {\n        uno()\n    }\n\n    // func testTwo() throws {}\n}\n' >$swift_file
commit_head
score 'Closes #1.'
expect swift-removed R5 fail
expect_evidence swift-removed R5 'fn testTwo removed .*AreaTests\.swift$'

# --- A unit test added inside a source file is a test change for R6 ------------------
new_repo inline-test
printf 'fn main() {}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn new_unit_test() {}\n}\n' >crates/ferros/src/main.rs
commit_head
score 'Closes #1.'
expect inline-test R6 review

# --- #1524: a CI job that ran no step is not a failed job ----------------------------
# The shapes the GitHub API returned for PR 1521 and run 52854011813: both a job
# that never got a runner and one stopped halfway conclude "cancelled"; only
# the first has "steps": [] and "runner_id": 0.
no_runner='{"status":"completed","conclusion":"cancelled","runner_id":0,"runner_name":"","steps":[]}'
halfway='{"status":"completed","conclusion":"cancelled","runner_id":7,"runner_name":"GitHub Actions 7","steps":[{"name":"Set up job","conclusion":"success"},{"name":"Test","conclusion":"cancelled"}]}'
failed_job='{"status":"completed","conclusion":"failure","runner_id":8,"runner_name":"GitHub Actions 8","steps":[{"name":"Test","conclusion":"failure"}]}'
# with_job NAME JOB: attach the job object to that check in checks.json.
with_job() {
    jq --arg n "$1" --argjson j "$2" 'map(if .name == $n then . + {job: $j} else . end)' "$work/checks.json" >"$work/checks.new"
    mv "$work/checks.new" "$work/checks.json"
}
new_repo ci-no-runner
printf 'pub fn engine() { let _ = 7; }\n' >crates/ferros-core/src/lib.rs
commit_head
cited="Closes #1. just check passed at $(printf %.7s "$head")."
checks macos:CANCELLED integration-macos:SUCCESS
with_job macos "$no_runner"
score "$cited" "" "$work/checks.json"
expect ci-no-runner R2 review
expect_evidence ci-no-runner R2 'ran no step \(no runner\): macos: '
expect_evidence ci-no-runner R2 'PR body cites just check at'
score "Closes #1." "" "$work/checks.json"
expect ci-no-runner-uncited R2 review
checks macos:CANCELLED integration-macos:FAILURE
with_job macos "$no_runner"
with_job integration-macos "$failed_job"
score "$cited" "" "$work/checks.json"
expect ci-no-runner-and-failure R2 fail
expect_evidence ci-no-runner-and-failure R2 '^integration-macos: '
expect_evidence ci-no-runner-and-failure R2 'ran no step \(no runner\): macos: '
checks macos:CANCELLED integration-macos:SUCCESS
with_job macos "$halfway"
score "$cited" "" "$work/checks.json"
expect ci-stopped-halfway R2 fail
checks macos:CANCELLED integration-macos:SUCCESS
score "$cited" "" "$work/checks.json"
expect ci-steps-unknown R2 review
expect_evidence ci-steps-unknown R2 'steps could not be read: macos: '

# --- #1524: --pr reads the jobs' steps with gh ---------------------------------------
# A fake gh on PATH serves the pull request and its jobs from files.
new_repo pr-jobs
printf 'pub fn engine() { let _ = 8; }\n' >crates/ferros-core/src/lib.rs
commit_head
git branch pr-base "$base"
git update-ref refs/pull/7/head "$head"
git remote add origin "$dir"
mkdir -p "$work/bin" "$work/api"
cat >"$work/bin/gh" <<'GH'
#!/bin/sh
case "$1 $2" in
    "pr view") cat "$FAKE_GH/pr.json" ;;
    "issue view") exit 1 ;;
    "api repos/o/r/actions/jobs/"*) cat "$FAKE_GH/${2##*/}.json" ;;
    *) echo "fake gh: unexpected: $*" >&2; exit 1 ;;
esac
GH
chmod +x "$work/bin/gh"
# pr_view MACOS_CONCLUSION: the pull request, whose macos job is 11 and integration-macos job 12.
pr_view() {
    jq -n --arg b "$base" --arg h "$head" --arg c "$1" --arg body "Closes #1. just check passed at $(printf %.7s "$head")." '
        def run($n; $id; $c): {name: $n, status: "COMPLETED", conclusion: $c,
            detailsUrl: "https://github.com/o/r/actions/runs/5/job/\($id)"};
        {baseRefName: "pr-base", baseRefOid: $b, headRefOid: $h, body: $body, labels: [],
         statusCheckRollup: [run("deny"; 10; "SUCCESS"), run("macos"; 11; $c), run("integration-macos"; 12; "CANCELLED")]}' >"$work/api/pr.json"
}
score_pr() {
    rc=0
    out=$(PATH="$work/bin:$PATH" FAKE_GH="$work/api" sh "$scorer" --repo "$dir" --pr 7 --json 2>"$work/stderr") || rc=$?
}
printf '%s\n' "$no_runner" | jq '.id = 11' >"$work/api/11.json"
printf '%s\n' "$no_runner" | jq '.id = 12' >"$work/api/12.json"
pr_view CANCELLED
score_pr
expect pr-no-runner R2 review
expect_evidence pr-no-runner R2 'no runner\): macos: .*/job/11$'
expect_evidence pr-no-runner R2 'no runner\): integration-macos: .*/job/12$'
printf '%s\n' "$failed_job" | jq '.id = 11' >"$work/api/11.json"
pr_view FAILURE
score_pr
expect pr-failed-and-no-runner R2 fail
rm "$work/api/11.json" "$work/api/12.json"
pr_view CANCELLED
score_pr
expect pr-jobs-unreadable R2 review

# --- PR 1562 review: a test list that cannot be made is not "no test removed" ---------
# The scorer without list-tests.pl, and a perl that fails, always or for one revision.
new_repo r5-no-list
printf '#[test]\nfn keeps_working() {}\n' >$area_file
commit_head
real_scorer=$scorer
mkdir -p "$work/alone" "$work/perl"
cp "$real_scorer" "$work/alone/score-pr.sh"
scorer="$work/alone/score-pr.sh"
score 'Closes #1.'
expect r5-lister-missing R5 review
expect_evidence r5-lister-missing R5 'could not list the tests at .*list-tests\.pl'
scorer=$real_scorer
cat >"$work/perl/perl" <<'PERL'
#!/bin/sh
case "$2" in $FAIL_REV) echo "broken perl" >&2; exit 1 ;; esac
exec "$REAL_PERL" "$@"
PERL
chmod +x "$work/perl/perl"
REAL_PERL=$(command -v perl)
real_path=$PATH
export REAL_PERL FAIL_REV
PATH="$work/perl:$PATH"
for FAIL_REV in '*' "$base" "$head"; do
    score 'Closes #1.'
    expect "r5-perl-fails-at-$(printf %.7s "$FAIL_REV")" R5 review
    expect_evidence "r5-perl-fails-at-$(printf %.7s "$FAIL_REV")" R5 'broken perl$'
done
# R6 must not read the empty list as "no test change", nor R3 as "no new test".
FAIL_REV='*'
new_repo r6-no-list
printf 'fn main() {}\n\n#[test]\nfn new_unit_test() {}\n' >crates/ferros/src/main.rs
commit_head
score 'Closes #1.'
expect r6-perl-fails R6 review
new_repo r3-no-list
printf 'pub fn engine() { let _ = 9; }\n' >crates/ferros-core/src/lib.rs
printf '#[test]\nfn added() {}\n' >>$area_file
commit_head
score "$good_body"
expect_evidence r3-perl-fails R3 '^could not list the tests'
PATH=$real_path

# --- PR 1562 review: a removed mod line drops the file's tests ------------------------
new_repo r5-mod
native=crates/ferros-tests/tests/native
printf 'mod area;\nmod gone;\nmod parent;\n' >$native/main.rs
printf '#[test]\nfn in_gone() {}\n' >$native/gone.rs
printf 'mod child;\n' >$native/parent.rs
mkdir -p $native/parent
printf '#[test]\nfn in_child() {}\n' >$native/parent/child.rs
commit_head
base=$head
printf '// mod area;\nmod gone;\nmod parent;\n' >$native/main.rs
commit_head
score "$good_body"
expect r5-mod-removed R5 review
expect_evidence r5-mod-removed R5 'mod line was removed .*: crates/ferros-tests/tests/native/area\.rs$'
base=$head
: >$native/parent.rs
commit_head
score "$good_body"
expect_evidence r5-child-mod-removed R5 'mod line was removed .*: .*/parent/child\.rs$'
git checkout -q "$base"
# The file goes with its mod line: nothing to confirm.
printf 'mod parent;\n' >$native/main.rs
git rm -q $native/gone.rs
printf '#[test]\nfn in_gone() {}\n' >>$area_file
commit_head
score "$good_body"
expect r5-mod-and-file-moved R5 pass
expect_evidence r5-mod-and-file-moved R5 '^in_gone: .*/gone\.rs -> .*/area\.rs$'

# Another changed file's `mod tests;` does not hide the one main.rs lost.
new_repo r5-mod-hidden
src=crates/ferros/src
mkdir -p $src/source_map
printf 'mod source_map;\n#[cfg(test)]\nmod tests;\n' >$src/main.rs
printf '#[test]\nfn in_main() {}\n' >$src/tests.rs
printf '#[cfg(test)]\nmod tests;\n' >$src/source_map.rs
printf '#[test]\nfn in_source_map() {}\n' >$src/source_map/tests.rs
commit_head
base=$head
printf 'mod source_map;\n' >$src/main.rs
printf '// A comment.\n#[cfg(test)]\nmod tests;\n' >$src/source_map.rs
commit_head
score "$good_body"
expect r5-mod-hidden R5 review
expect_evidence r5-mod-hidden R5 'mod line was removed .*: crates/ferros/src/tests\.rs$'

# A module that moves to another parent, where its name means a file with
# different tests: the old file is no longer built.
new_repo r5-mod-new-parent
mkdir -p $src/parent
printf 'mod checks;\nmod parent;\n' >$src/main.rs
printf '#[test]\nfn in_old_checks() {}\n' >$src/checks.rs
printf 'fn nothing() {}\n' >$src/parent.rs
commit_head
base=$head
printf 'mod parent;\n' >$src/main.rs
printf 'mod checks;\n' >$src/parent.rs
printf '#[test]\nfn in_new_checks() {}\n' >$src/parent/checks.rs
commit_head
score "$good_body"
expect r5-mod-new-parent R5 review
expect_evidence r5-mod-new-parent R5 'mod line was removed .*: crates/ferros/src/checks\.rs$'

# --- PR 1562 review: a non-ASCII char literal does not hide what follows ---------------
area r5-char "macro_rules! m { (\$(\$t:tt)*) => {} }\nm!('é','\"');\n\n$three_tests\nconst Q: &str = \"q\";\n"
base=$head
printf '%b' "m!('é','\"');\n\n#[test]\nfn first() {}\n\nconst Q: &str = \"q\";\n" >$area_file
commit_head
score "$good_body"
expect r5-after-non-ascii-char R5 fail

echo
echo "$((cases - failures))/$cases passed"
[ "$failures" = 0 ]
