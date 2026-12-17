## What and why

<!-- Link the issue: Closes #n or Part of #n. -->

## Changelog

<!-- Name the fragment this PR adds under changelog.d/ (see changelog.d/README.md; issues go in its closes:/part-of: header), or say why it needs none and label the PR no-changelog. -->

## Failing before

<!-- Output of the new or changed test failing without the change, or a `just mutants` run. Delete for a change with no engine or test change. -->

## Checks

<!-- Name the head commit `just check` passed on, e.g. "just check passed at abc1234". -->


- [ ] `just fmt-check`
- [ ] `just lint`
- [ ] `just test`
- [ ] `just test-integration` (then `pgrep -fl ferros-fixture-` prints nothing from this worktree)
- [ ] `just check-boundary`
- [ ] `just public-api` (after a deliberate ferros-core, ferros-controller, ferros-macos or ferros-protocol API change, `just public-api bless` in the same commit)
- [ ] An engine change has an integration test in `crates/ferros-tests` that fails without it (or: no engine change)
