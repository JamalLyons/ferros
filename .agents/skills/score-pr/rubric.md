# PR rubric

Fixed rules every agent pull request is scored against (issue #372). `scripts/score-pr.sh` (`just score-pr <PR>`) checks each rule and prints its status with evidence. The verdict is only the roll-up of rule results, never a separate overall judgment.

Statuses:

- `pass`: the evidence shows the rule holds.
- `fail`: the evidence shows the rule is broken.
- `na`: the rule does not apply to this diff.
- `review`: the script cannot decide. A reviewer reads the evidence and records pass or fail with a reason.

Verdict: any `fail` is `fail`; else any `review` is `review`; else `pass`. Exit status 0, 1, 2 for those three verdicts.

A `fail` blocks merge until it is fixed or a reviewer records why it does not apply.

## Adding a rule

When a reviewer catches a problem a passing score missed, add a rule here with an `Origin` naming that PR or issue, give it a check in `scripts/score-pr.sh` (or mark it judgment), and add a fixture case to `scripts/tests/score-pr.sh` that fails on that problem. Never renumber rules; retire one by marking it retired.

## Rules

### R1: Platform boundary
- Holds when: `just check-boundary` passes at the PR head (`AGENTS.md`, Conventions; ADR 0001).
- Evidence: `--run-checks` exit status, a cited `just check` on the head SHA, or a passing `build-linux` or `macos` CI job on the head.
- N/A: no `.rs`, `Cargo.toml` or `Cargo.lock` change.
- Origin: `AGENTS.md` boundary rule.

### R2: Checks pass on the exact head
- Holds when: the pre-commit checks (`just check`) pass on the head commit. Local `just check` is the merge gate; CI on the same SHA is also evidence.
- Evidence: a failing CI check run on the head (any job, matrix entries included) fails the rule first, whatever the PR body claims. A job that ended without running any step (GitHub had no runner for it; the Actions job has an empty `steps` list) is not a failure and not a pass: it is named, and the rule is `review` unless another job failed or `--run-checks` passed, also when the body cites a local run. A cancelled job whose steps cannot be read is `review` too. Otherwise, in order, `--run-checks` exit status; the PR body naming `just check` and the head's short SHA; the `macos` and `integration-macos` CI jobs on the head, with no other check run still pending.
- N/A: no change to Rust, Cargo files, `scripts/`, `.cargo/`, `.config/`, `tools/`, the `JustFile` or `rust-toolchain.toml`, and no failed or unrun CI job.
- Origin: `AGENTS.md`, Test; #1524 (PR #1521 failed because two macOS jobs never got a runner).

### R3: Engine change has an integration test
- Holds when: a change under `crates/ferros-core/src`, `crates/ferros-controller/src` or `crates/ferros-macos/src` comes with a `.rs` change under `crates/ferros-tests`.
- Evidence: the `#[test]` functions the PR adds under `crates/ferros-tests`, by file, then each changed test file that adds none ("edited, no new test"). A PR body saying "no engine change" turns a fail into `review`: a reviewer confirms the change is not behavioral (comments, docs, renames).
- N/A: no engine source changed.
- Origin: `AGENTS.md`, Rule.

### R4: No bare `#[ignore]`
- Holds when: every added `#[ignore]` has a reason that names an issue (`#[ignore = "... #N"]`).
- Evidence: file and line of each added ignore.
- N/A: no ignore added.
- Origin: `AGENTS.md`, Rule ("keeps its test as `#[ignore = "..."]` with a comment naming the fixing issue").

### R5: No dropped tests
- Holds when: no test function is removed: a Rust `#[test]`, or a Swift `func test...()` under `tools/ferros-dev/Tests/`. A test that still exists in another place of the diff (moved, or its file renamed) passes. A test that becomes `#[ignore]` still exists; R4 judges it.
- Evidence: the test functions of all changed files at the merge base compared with those at the head (`scripts/list-tests.pl`), not the diff lines. Commented-out tests count as removed. Names with fewer tests at the head fail, with their file; a function that is still there but no longer marked as a test is `review`. So is a file that still exists while the file that declared it no longer has its `mod name;` line, also when another file declares it now, and a list that could not be made (the reason is named).
- N/A: no test function removed.
- Limits: a renamed test function reads as dropped; a reviewer can overrule with the new name. Tests are matched by name only: if another test with a removed test's name is added in a changed file, the result is `pass` (the evidence names the old and new file) or, within one file, `na`. These also give `na`: a test disabled with `#[cfg]`; a removed call of a macro that makes tests, while the macro stays; a removed test marked only by `#[rstest]`, `#[cfg_attr(..., test)]`, `#[::core::prelude::v1::test]` or Swift Testing's `@Test`; a second Swift `func` on one line; a removed `mod` line for a file set by `#[path]` or inside an inline module. Loosened assertions are not detected: R6 and code review cover them.
- Origin: `AGENTS.md`, Rule ("never delete it"); #1558 (a removed test beside another one was not seen).

### R6: Fail-then-pass evidence
- Holds when: the new or changed tests fail without the change and pass with it.
- Evidence: the PR body quotes failing-before output or names a `just mutants` run; or `--mutants` runs `just mutants` on the PR's base and finds no missed mutant.
- N/A: no engine or test change. Tests are files under `crates/ferros-tests/`, a `tests/` directory, `tests.rs` or `tools/ferros-dev/Tests/`, and any test function the PR adds elsewhere.
- Origin: #366 (a 20,000-iteration test that passed with and without its fix), fixed by #370.

### R7: PR links its issue
- Holds when: the body has `Closes #N` (or `Fixes`/`Resolves`) or `Part of #N`. Text inside HTML comments, such as the PR template's prompt, does not count.
- Evidence: the matched link.
- N/A: never.
- Origin: `.github/pull_request_template.md`.

### R8: Diff stays in scope
- Holds when: every changed file is under the linked issue's `## Owned paths` list. Small related fixes just outside are allowed; a reviewer rules on each listed file.
- Evidence: files outside the owned paths (`review`), or all inside (`pass`).
- N/A: no linked issue body, or the issue lists no owned paths.
- Origin: workforce issue format (`create-workforce-epic`).

### R9: Docs match behavior
- Holds when: a front-end change (`crates/ferros/src`: CLI, REPL, JSON, RPC, DAP) is reflected in README, `--help`, `docs/` and the website where they describe it.
- Evidence: docs files changed with it (`pass`), or `review` with the changed front-end files. The reviewer runs `just docs-drift` and checks the claims the change touches.
- N/A: no front-end change.
- Origin: `docs-drift` skill.

### R10: Doc claims true at head
- Holds when: every changed sentence in a README, `docs/guide/`, `website/src/` or `skills/` (agent skills for users) that describes CLI, REPL, JSON, RPC, DAP or engine behavior is true of the code at the PR head. Applies whether or not code changed with it; R9 only covers docs that a front-end change should have touched.
- Evidence: `review` with the changed doc files. The reviewer reads each behavioral claim the diff adds or rewrites and cites the code that confirms it (file and line), or fails the rule on one the code contradicts.
- N/A: no README, `docs/guide/`, `website/src/` or `skills/` change.
- Origin: PR #788 (a docs rewrite scored pass while `docs/guide/cli.md` said attach sessions capture program output; attach passes capture `false`).

### R11: Changelog entry
- Holds when: the PR adds a fragment under `changelog.d/` named `<name>.<type>.md` with a known type (or the release's `changelog.d/_release.md`), or carries the `no-changelog` label (`CONTRIBUTING.md`, Changelog).
- Evidence: the added fragment paths, or the label. A misnamed fragment fails. `changelog.d/README.md` does not count.
- N/A: never. A reviewer may overrule a `no-changelog` label on a change users would notice.
- Origin: #1123 (27 PRs merged in two days after the release with four changelog entries between them).
