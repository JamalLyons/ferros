---
name: score-pr
description: Score a ferros pull request against the fixed rubric in rubric.md and report pass, fail or not applicable per rule with evidence. Use before merging an agent's PR, when asked to score, grade or rubric-check a PR, or as the workforce lead's pre-merge gate. The author agent never scores its own PR. Do not use for a bug-hunting review (code-review) or to fix the PR (pr-follow-through).
---

# Score a PR

Grade a pull request rule by rule. Every result names one rule in [rubric.md](rubric.md) and carries evidence. There is no holistic judgment: the verdict is only the roll-up.

The scorer is read-only. Do not edit the PR, push, comment or merge unless the user asks.

## 1. Run the script

```sh
just score-pr <PR> --json
```

`scripts/score-pr.sh` reads the PR with `gh`, fetches its head, and prints one result per rule. Exit status 0 is pass, 1 fail, 2 review.

- Checks (R1, R2) are taken from evidence by default: a `just check` run the PR body cites with the head's short SHA, or CI on the head. A failing CI check run on the head fails R2 even when the body cites `just check`; a job that ran no step gives `review`. Add `--run-checks` only when asked, or when nothing cites them and you are in a clean checkout of the PR head; it runs `just check` (minutes, launches fixtures; afterwards run `pgrep -fl ferros-fixture-`).
- Add `--mutants` only when asked: it runs `just mutants` on the PR's base (about a minute per mutant) and, like `--run-checks`, needs a clean checkout of the PR head.

Do not overrule a script `pass`, `fail` or `na`. If one is wrong, say so in the report as a scorer defect (step 4) and keep the script's status.

## 2. Judge the `review` rules

The script returns `review` where it cannot decide. Decide each one from the PR diff (`gh pr diff <PR>`) and the rubric's "Holds when" line, then record `pass` or `fail` with your own evidence:

- **R1/R2 no evidence**: look for a CI run on the head SHA (`gh pr checks <PR>`). With none, leave the rule `review` and ask for `just check` on the head. Never mark it pass on trust.
- **R2 a job ran no step**: GitHub had no runner, so CI says nothing about that job. Pass only on your own `just check` on the head SHA, or on a rerun of the named jobs that passed. The body's claim alone does not decide it.
- **R3 "no engine change"**: pass only when the engine diff changes no behavior (comments, docs, renames, visibility for tests).
- **R5**: a function no longer marked as a test passes only if it still runs as a test (another test attribute). A file whose `mod` line was removed passes only if it is still built some other way, or holds no tests. If the tests could not be listed, fix the cause and score again, or compare the removed tests in the diff by hand.
- **R6 no failing-before evidence**: pass if a test in the diff would fail without the change because its assertion targets the new behavior directly. Name the test and the assertion. A test that would also pass on the base (a stress loop, a smoke test) fails the rule.
- **R8 outside owned paths**: pass each file that is a small fix tied to the change (a doc line, a test helper, a module registration); fail a file that adds unrelated behavior.
- **R9 front-end change without docs**: run `just docs-drift`, read the README, `--help` text, `docs/` and website pages that describe the changed command or protocol, and fail on a claim the diff made false.
- **R10 changed user-facing docs**: read each sentence the diff adds or rewrites in the listed files. For every claim about commands, aliases, output, protocol messages or engine behavior, find the code that implements it and cite the file and line. Fail on a claim the code contradicts; pass when every claim checks out. Wording, structure and links alone are not claims.

When you still can't decide, leave the rule `review` and name the missing evidence.

## 3. Report

Lead with the verdict (any fail is fail, else any review is review, else pass), then one row per rule:

| Rule | Status | Evidence |
|---|---|---|
| R3 Engine change has an integration test | fail | `crates/ferros-core/src/session/stepping.rs` changed, nothing under `crates/ferros-tests` |

Evidence is a file and line, a command with its exit status and the head SHA, or a CI URL. Mark every status you changed from the script's `review` as "(judged)".

A fail blocks merge until it is fixed or a reviewer records why it does not apply. `just test-scripts` tests the scorer.

## 4. Add a rule when the rubric missed something

If you or a reviewer find a problem a passing score missed, propose a new rule: give the next unused ID, add an `Origin` naming the PR, add a check to `scripts/score-pr.sh` (or mark it judgment), and add a fixture case to `scripts/tests/score-pr.sh` that fails on it. Report a script that got a rule wrong as a scorer defect, with a fixture case that reproduces it. Make these changes only when asked; otherwise list them in the report.
