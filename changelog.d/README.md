# Changelog fragments

[`CHANGELOG.md`](../CHANGELOG.md) is the project's history: what each version brought, which bugs it fixed, and which pull request and issue each change came from. Each pull request that changes something a user, embedder or contributor would notice adds one file here, and the release turns them into that version's section. Separate files keep parallel pull requests from conflicting on one `[Unreleased]` list.

## A fragment

`changelog.d/<PR-or-issue-number>.<type>.md`, such as `1083.added.md`. A slug works too (`async-step.fixed.md`). Two entries from one PR are two files: `1083.added.md` and `1083.fixed.md`, or `1083-2.added.md`.

The type picks the section: `added`, `changed`, `deprecated`, `removed`, `fixed`, `security`, or `internal` (library API, architecture or contributor tooling that CLI users do not see).

```markdown
---
closes: 1083
---
REPL `tasks` lists a Tokio program's tasks and `task <id>` selects one for `bt`, `frame`, `locals` and `print`.
```

The header is optional; every key takes numbers separated by commas:

- `closes:` the issues this change closes.
- `part-of:` issues it is one step of.
- `pr:` the pull request. Leave it out: the release finds the PR that merged the fragment from git history. Set it only when that would be wrong, such as an entry written for an earlier PR.

The text is one entry in Markdown: what the user sees first, commands and flags in backticks. No leading `- `, no heading, and no link to its own PR or issues. The release appends them, so the entry above becomes:

```markdown
- REPL `tasks` lists a Tokio program's tasks and `task <id>` selects one for `bt`, `frame`, `locals` and `print` ([#1124](https://github.com/JamalLyons/ferros/pull/1124), closes [#1083](https://github.com/JamalLyons/ferros/issues/1083)).
```

A change nobody outside the PR would notice (CI, tests, agent tooling, a typo) adds no fragment; label the PR `no-changelog` instead.

## The release file

The release pull request adds `changelog.d/_release.md`: a title, then a short summary of the version's biggest changes and a `### Highlights` list. `just changelog release` refuses to run without it.

```markdown
---
title: Async, first look
---
Ferros can now see inside async Rust: list a Tokio program's tasks, pick one, and walk its async call chain.

### Highlights

- **Async task inspection:** `tasks`, `task <id>` and `bt --async` in the REPL, `ferros rpc` and DAP.
```

## The section a release writes

```markdown
## [0.1.0-beta.2] - 2026-12-20 - Async, first look

<summary and highlights from _release.md>

### Added
- ... ([#PR](...), closes [#issue](...)).

### Changed / Deprecated / Removed / Fixed / Security / Internal
- ...

**Full diff:** [0.1.0-beta.1...0.1.0-beta.2](https://github.com/JamalLyons/ferros/compare/0.1.0-beta.1...0.1.0-beta.2)
```

## Commands

`scripts/changelog.sh`, through `just changelog`:

```sh
just changelog check                  # validate every fragment and the release file
just changelog preview                # the next release's section as it will appear
just changelog verify                 # every entry links the PR GitHub has for it (run before release)
just changelog release 0.1.0-beta.2   # write it into CHANGELOG.md, delete the fragments
just changelog notes 0.1.0-beta.2     # that section's body, for the GitHub release
just changelog title 0.1.0-beta.2     # "0.1.0-beta.2 - <title>", the GitHub release name
```

The release steps are "Releasing" in [`CONTRIBUTING.md`](../CONTRIBUTING.md).
