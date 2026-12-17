# Changelog fragments

Each pull request that changes something a user, embedder or contributor would notice adds one file here. The release merges them into [`CHANGELOG.md`](../CHANGELOG.md) and deletes them. Separate files keep parallel pull requests from conflicting on one `[Unreleased]` list.

- Name: `<PR-or-issue-number>.<type>.md`, such as `1082.added.md`. A slug works too (`async-step.fixed.md`). Two entries from one PR: `1082.added.md` and `1082.fixed.md`, or `1082-2.added.md`.
- Type, which picks the section: `added`, `changed`, `deprecated`, `removed`, `fixed`, `security`, or `internal` (library API, architecture or contributor tooling that end users do not see).
- Text: one entry in Markdown, without a leading `- ` or a heading. Lead with what the user sees, name commands and flags in backticks, and end with the issue link, as in `CHANGELOG.md`.

A change nobody outside the PR would notice (CI, tests, agent tooling, a typo) adds no fragment; label the PR `no-changelog` instead.

Commands (`scripts/changelog.sh`):

```sh
just changelog check             # validate every fragment
just changelog preview           # the pending entries as they will appear
just changelog release 0.1.0-beta.2   # at release time: merge into CHANGELOG.md, delete fragments
just changelog notes 0.1.0-beta.2     # that section, for the GitHub release body
```

The full process is "Changelog" and "Releasing" in [`CONTRIBUTING.md`](../CONTRIBUTING.md).
