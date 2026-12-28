# Contributing to Ferros

Thanks for taking a look. This guide is in two parts. The first part is what you need to make a change and open a pull request: setting up, running the tests and the checks a PR must pass. The second part is a reference for the project's tooling (worktrees, mutation testing, fuzzing, benchmarks, the `ferros-dev` helper and troubleshooting). Read it when you need it.

Ferros is a debugger for Rust programs on macOS arm64. It launches and attaches to processes, sets breakpoints, steps, prints backtraces and reads values in a selected frame. Understanding ownership, lifetimes and MIR is a goal of the project, not something the code does today. The [architecture guide](./docs/guide/architecture.md) explains how the code is organized.

**Contents**

- [Part 1: Making a change](#part-1-making-a-change)
  - [Prerequisites](#prerequisites)
  - [Setting up](#setting-up)
  - [Your first contribution](#your-first-contribution)
  - [Where the code lives](#where-the-code-lives)
  - [Running the tests](#running-the-tests)
  - [Rules the code follows](#rules-the-code-follows)
  - [Checks before a pull request](#checks-before-a-pull-request)
  - [Commits and pull requests](#commits-and-pull-requests)
- [Part 2: Tooling reference](#part-2-tooling-reference)
  - [Off macOS](#off-macos), [Mutation testing](#mutation-testing), [Choosing tests](#test-affected-engine), [Fuzzing](#fuzzing), [Microbenchmarks](#microbenchmarks)
  - [Parallel worktrees](#parallel-worktrees) and [Disk usage](#disk-usage)
  - [Developer tools (`ferros-dev`)](#developer-tools)
  - [Website and docs site](#website-and-docs-site)
  - [Code navigation](#code-navigation) and [Agent skills](#agent-skills)
  - [Troubleshooting](#troubleshooting)

---

# Part 1: Making a change

## Prerequisites

You need a Mac with Apple Silicon to debug real programs. Most of the engine also builds and unit-tests on Linux (see [Off macOS](#off-macos)), but Linux and Windows backends do not exist yet.

Install:

- **Rust** through [rustup](https://www.rust-lang.org/tools/install). The repository pins Rust 1.100.0 with `clippy` and `rust-analyzer` in [`rust-toolchain.toml`](./rust-toolchain.toml), so rustup selects it for you. The `just` recipes also select it when Homebrew's `cargo` comes first in `PATH` (see [Which Rust the recipes use](#which-rust-the-recipes-use)). Formatting also needs a nightly toolchain with `rustfmt` (`just install-nightly` installs it).
- **[Git](https://git-scm.com/)** and the **Xcode command-line tools**.
- **[`just`](https://github.com/casey/just)**, the task runner: `brew install just`.
- **[`cargo-nextest`](https://nexte.st)**, the test runner: `brew install cargo-nextest`.
- **[`cargo-public-api`](https://github.com/cargo-public-api/cargo-public-api)**, which checks the public API snapshots of `ferros-core`, `ferros-controller`, `ferros-macos`, `ferros-protocol` and `ferros-sdk`: `brew install cargo-public-api`. `just public-api` and `just check` need it, at the version the snapshots record.
- **[`jq`](https://jqlang.org)**, used by `just test-scripts`, `just check` and `just score-pr`: `brew install jq`.

`just setup` checks for these, installs the Rust toolchains, and runs a short smoke test. `just doctor` checks your machine at any time; see [Troubleshooting](#troubleshooting).

## Setting up

```bash
git clone https://github.com/JamalLyons/ferros.git
cd ferros
just setup
git checkout -b my-change
```

To check that everything works, run the unit tests and then the integration tests, which launch and debug real programs:

```bash
just test
just test-integration
```

You do not need `sudo` for any of this, and you should not use it. Cargo is configured to sign every test binary with the debugger entitlement automatically.

## Your first contribution

Issues labelled [`good first issue`](https://github.com/JamalLyons/ferros/labels/good%20first%20issue) are sized for one pull request and say which files to change, which existing test to copy and what done looks like. None of them needs changes to the engine's core (sessions, backends, unwinding or symbols). Comment on the issue before you start so two people do not take the same one.

Most first changes are one of these, and each has a test to copy:

- **A value printer** (how `print` shows a type): add it under `crates/ferros-core/src/values/pretty/` and register it in `PRINTERS` in `mod.rs`. Copy a test such as `crates/ferros-tests/tests/native/values_newtypes.rs`, which prints locals from a fixture program in `crates/ferros-tests/fixtures/` stopped at its `// BREAK: inspect` line.
- **A command at the `(ferros)` prompt**: commands live in `crates/ferros/src/repl/commands/`. Unit tests in `crates/ferros/src/repl/tests.rs` run a batch of commands against a mock backend, with no real process. After changing a command's summary, run `just gen-docs` to regenerate the command table in `docs/guide/cli.md`.
- **Documentation**: the published guide is `docs/guide/`; `just website-check` builds the site (needs `pnpm`).

## Where the code lives

```
crates/
├── ferros/             command-line interface: the prompt (src/repl/), --json and rpc (src/rpc/), dap (src/dap/), terminal UI for --tui (src/tui/)
├── ferros-controller/  the Controller front ends hold: a worker thread that owns the debugging Session
├── ferros-core/        portable engine: breakpoints, stepping, symbols, unwinding, values (no OS code, no unsafe)
├── ferros-lints/       boundary, layering and documentation lints run by `just check-boundary`
├── ferros-test-affected/ chooses the tests a change can affect, for `just test-affected`
├── ferros-macos/       macOS backend and all Mach-O knowledge; the only crate allowed to use unsafe
├── ferros-protocol/    JSON contract v1 and DAP message types
├── ferros-sdk/         one-call host setup for embedding Ferros in another tool
├── ferros-tests/       integration tests, test harness and the small fixture programs they debug
├── ferros-utils/       shared logging (tracing), locks on a session's files
└── ferros-mir/         empty, reserved for future compiler integration
docs/
├── guide/              the published documentation (ferros.jamallyons.com/docs)
├── adr/                architecture decision records
├── design/             design documents
└── reviews/            past reviews, kept for history only
fuzz/                   cargo-fuzz targets (a separate workspace, built with nightly)
scripts/                the Cargo test runner that signs binaries, and other helper scripts
tools/                  ferros-dev (Swift developer tools), the agent eval, and manual editor tests
website/                landing page and docs site (Astro and Starlight)
JustFile                task runner recipes
```

Each of the larger crates has an `AGENTS.md` with a file-by-file map, for example [`crates/ferros-core/AGENTS.md`](./crates/ferros-core/AGENTS.md). Those maps are written for AI agents but are just as useful when you are finding your way around.

## Running the tests

Tests run under [cargo-nextest](https://nexte.st), configured in `.config/nextest.toml`. Nextest runs each test in its own process. It also fails a test that leaves a child process holding its output, which catches a test program the harness forgot to clean up. Nextest cannot run doctests, so `just test` runs those separately with `cargo test --doc`.

| Command | What it runs |
| --- | --- |
| `just test` | Unit tests and doctests. Excludes `ferros-tests` and needs no special permissions. |
| `just test-integration` | The integration tests, which launch real fixture programs and debug them. |
| `just test-affected` | Only the unit and integration tests that your changes since `trunk` can affect. |
| `just test-crate ferros-core` | One crate's tests. |
| `just generated-check` | What Ferros reads in generated programs at five optimization levels; the integration tests cover the first of them ([details](crates/ferros-tests/README.md#generated-programs)). |
| `just corpus` | Real open-source projects, slow and not part of `just check` ([Project corpus](#project-corpus)). |

Both `just test` and `just test-integration` print nothing for passing tests. Set `VERBOSE=1` to see every test.

While you work, run `just test-affected`. It compares what you changed since the merge base with `trunk`, uncommitted and untracked files included, and runs only the tests that can notice. It prints which change chose how many tests; `just test-affected --plan` prints the choice without running anything. For Rust code it needs a recorded map of which tests reached which code, described in [How `just test-affected` chooses tests](#test-affected-engine). Other files go by a table in `crates/ferros-test-affected/src/table.rs`: Cargo files, build scripts and any path nobody has mapped run both full suites. A scoped run leaves out doctests, Clippy and the source checks in `just check-boundary`, so run `just check` before you open a pull request.

You can also pick the tests yourself. A bare filter matches any test whose name contains it:

```bash
cargo nextest run -p ferros-core session::tests::            # one engine module's unit tests
cargo nextest run -p ferros-tests --test native stepping::   # one integration test area
cargo nextest run -p ferros-tests --test portable            # portable engine tests (backend_mock, unwind_eh_frame, public_enums, error_code_page), any OS
```

Fixture programs are in `crates/ferros-tests/fixtures/` and the tests are in `crates/ferros-tests/tests/`. The [minimal example](crates/ferros-tests/README.md#minimal-example) shows the smallest test that debugs a real process.

**Every engine change needs an integration test** in `crates/ferros-tests` that fails without the change. If a behavior is known to be broken, keep its test, mark it `#[ignore = "..."]` and name the issue that will fix it. Never delete it. [Mutation testing](#mutation-testing) is a quick way to confirm a new test actually catches the change.

If an interrupted run leaves fixture programs behind, `just kill-fixtures` stops the ones from your checkout. Do not use `pkill -f ferros-fixture-`, which also kills fixtures that other checkouts are debugging.

## Rules the code follows

Formatting and lints are enforced by the checks below. Beyond those, a few rules shape where code goes:

- **The engine stays portable.** `ferros-core`, `ferros-controller` and `ferros-protocol` contain no operating-system dependencies (`mach2`, `libproc`, `libc`), no OS `cfg` conditions (`target_os`, `unix`, `windows` and similar) and no object-file format knowledge. macOS and Mach-O code belongs in `ferros-macos`. This is what will let a Linux or Windows backend be added without touching the engine. [ADR 0001](./docs/adr/0001-object-file-boundary.md) records the decision, and `just check-boundary` enforces it.
- **No `unsafe` outside `ferros-macos`.** The workspace sets `unsafe_code = "forbid"`. Only `ferros-macos` allows it, for raw Mach system calls.
- **One place picks the platform.** The CLI names a platform crate only in `crates/ferros/src/platform.rs`, and `ferros-sdk` does the same for embedders.
- **Public items have doc comments.** `just doc-check` builds the docs with warnings as errors, so broken intra-doc links fail.
- **Keep pull requests small and focused.** One issue per PR is the norm.

[AGENTS.md](./AGENTS.md) has the complete list of conventions. It is written for AI agents, but every rule in it applies to human contributors too.

## Checks before a pull request

`just check` runs all of these in order and changes no tracked file. It prints one line per step and saves each step's full log under `target/check-logs/`. All of them must pass:

| Check | What it verifies |
| --- | --- |
| `just fmt-check` | Formatting matches `rustfmt.toml` (nightly rustfmt). |
| `just check-boundary` | The engine has no OS or file-format code, its internal layers stay in order, and the docs' structural invariants hold. |
| `just public-api` | The public APIs of `ferros-core`, `ferros-controller`, `ferros-macos`, `ferros-protocol` and `ferros-sdk` match their snapshots in `crates/<crate>/public-api.txt` and `public-api.default.txt`. After a deliberate API change, run `just public-api bless` and commit the new snapshots. |
| `just lint` | Clippy, with warnings denied: all targets, then library targets with default features (catches imports used only by tests). |
| `just doc-check` | Rustdoc with `-D warnings`. |
| `just test` | Unit tests and doctests. TUI render snapshots (`insta`) are not written: a new or changed one fails until you review it with `cargo insta review` (`brew install cargo-insta`) and commit the `.snap` file. Inside `just check`, nextest excludes the `ferros-lints` integration test binaries that `just check-boundary` already ran; standalone `just test` still runs them. |
| `just test-scripts` | Shell-script tests in `scripts/tests` (needs `git` and `jq`). Skips `agent-eval` case verification unless `tools/agent-eval/` or `scripts/tests/agent-eval.sh` changed or `FERROS_TEST_AGENT_EVAL=1` is set. |
| `just test-tools` | The Swift tests for `tools/ferros-dev` (macOS only). Inside `just check`, skipped when `tools/ferros-dev` and the fixtures (its tests read their markers) are unchanged since `trunk` and clean; set `FERROS_CHECK_ALL=1` to force it. CI always runs it. |
| `just test-integration` | Integration tests against real processes. |

## Commits and pull requests

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/): a type, an optional scope, and a short description.

```
feat(core): step over software breakpoints and hide traps in memory
fix(core): clear process ownership on exit
docs: describe platform boundary and update architecture guide
```

The common types are `feat` (a new feature), `fix` (a bug fix), `refactor`, `docs`, `test` and `chore` (tooling or maintenance).

When you open a pull request:

1. Run `just check` and make sure every step passes.
2. Push your branch and open the PR against `trunk`. The [PR template](./.github/pull_request_template.md) asks for the details reviewers need.
3. Link the issue it fixes (`Closes #42`).
4. Add a changelog fragment, or label the PR `no-changelog` (see [Changelog](#changelog)).
5. Update any documentation the change affects in the same PR.

A maintainer will review it and may ask for changes.

## Changelog

[`CHANGELOG.md`](./CHANGELOG.md) is the project's history: what each version brought, which bugs it fixed, and the pull request and issue behind every change, so a reader (or an agent tracing where a bug came from) can go from a version to the exact change. Each pull request writes its own entry while the details are fresh, as a file under [`changelog.d/`](./changelog.d/README.md), rather than editing `CHANGELOG.md`: parallel pull requests would conflict on one `[Unreleased]` list.

- Name the file `<PR-or-issue-number>.<type>.md`, such as `1082.added.md`. Before the PR exists, use the issue number or a slug (`async-step.fixed.md`).
- `<type>` picks the section: `added`, `changed`, `deprecated`, `removed`, `fixed`, `security`, or `internal` (library API, architecture or contributor tooling that CLI users do not see).
- An optional header names the issues: `closes: 1083` and `part-of: 1052`. The release finds the PR from git history and appends the links, so the text carries none.
- The file holds one entry in Markdown, without a leading `- ` or a heading: what the user sees first, commands and flags in backticks. Two entries are two files.
- A change nobody outside the PR would notice (CI, tests, agent tooling, a typo) adds no fragment; label the PR `no-changelog`.

`just changelog check` validates the fragments and `just changelog preview` prints the pending entries as they will appear. The `Changelog` workflow fails a pull request that adds no fragment and has no `no-changelog` label (bot PRs are exempt), and `score-pr` rule R11 checks the same before merge.

## Releasing

Ferros releases are tagged by the maintainer from `trunk`. All crates share one version (`[workspace.package]` in `Cargo.toml`); tags are the bare version, such as `0.1.0-beta.2`.

A release is one pull request and one sitting. The version, changelog, docs and website change together in the release PR, and the tag, GitHub release and Homebrew tap follow as soon as it merges. Do not publish first and update the docs or website after.

1. Run `just test-values stable`. When it fails only in `values_release::the_newest_verified_release_is_current`, a newer Rust release is out and Ferros prints its values correctly: raise `NEWEST_VERIFIED` in `crates/ferros-core/src/values/release.rs` to it. Until then every user of that release is told that their compiler is not verified. Another failure is a layout change to support first. A beta or nightly never raises it.
2. On a branch from `trunk`, write `changelog.d/_release.md`: a `title:` header, a short summary of the version's biggest changes, and a `### Highlights` list ([format](./changelog.d/README.md#the-release-file)). Check it with `just changelog preview`, then run `just changelog verify`: it fails when an entry would link a pull request other than the one GitHub has for it.
3. Set the new version in `[workspace.package]`, run `cargo update --workspace` to write it into `Cargo.lock`, then run `just changelog release <version>`. The last one writes a `## [<version>] - <date> - <title>` section into `CHANGELOG.md` (summary, highlights, then Added, Changed, Deprecated, Removed, Fixed, Security and Internal entries, each linking its PR and issues, and a full-diff link), updates the compare links, and deletes the fragments and the release file.
4. On the same branch, bring the docs and website up to the new version:
   1. Set `release` in `website/src/data/site.ts` to the new version.
   2. Record every session and capture again from a release build of the branch: [`tools/demo/capture/README.md`](./tools/demo/capture/README.md#record-again). `pnpm build` in `website/` fails while a recording belongs to another version. If code under `crates/` changes after this, record again.
   3. Find what the docs still call unreleased with `rg -F '<previous version>' docs/guide website/src/data skills`. Remove each "newer than" or "after" note for a feature this release contains, and update the pages that name the current release.
   4. Run `pnpm check` and `pnpm build` in `website/`, then look at the new captures and their alt text.
5. Run `just check` and open the PR. Merge it only when you can do steps 6 and 7 right away: the merge deploys the website, which then names a version that GitHub and Homebrew do not have until step 7.
6. Tag the merge commit with the bare version and push the tag.
7. Publish the GitHub release with the changelog section as its notes: `just changelog notes <version> > notes.md`, then `gh release create <version> --title "$(just changelog title <version>)" --notes-file notes.md` (add `--prerelease` for a pre-release). `notes` points repository-relative links at the tag. Publishing starts two workflows:
   - `.github/workflows/discord-release.yml` posts the notes to Discord.
   - `.github/workflows/homebrew-tap.yml` copies `packaging/homebrew/ferros.rb` into the tap and writes the tag's `url`, `sha256` and commit (the `FERROS_GIT_COMMIT` that `ferros report` prints) into the tap's `Formula/ferros.rb`. Nothing in this repository needs updating: the workflow is the only writer of release values, and a later formula-only change on `trunk` re-syncs the tap while keeping its current release `url`, `sha256` and commit. Re-run it for a tag with `gh workflow run homebrew-tap.yml -f tag=<version>`.
8. Check what users now get. Wait for the Website and Sync Homebrew Tap workflows to pass, then run `brew update`, `brew upgrade ferros` and `"$(brew --prefix)/bin/ferros" report`: it names the new version and the tag's commit, not `commit unknown`.

Questions, bug reports and feature ideas go in [GitHub Issues](https://github.com/JamalLyons/ferros/issues). Please follow the [Rust Code of Conduct](https://www.rust-lang.org/policies/code-of-conduct).

By contributing, you agree that your contributions are licensed under the [Apache License 2.0](./LICENSE).

---

# Part 2: Tooling reference

<a id="off-macos"></a>
## Off macOS

On Linux (for example in a VM), `ferros-macos` compiles to an empty crate, and every test marked `#![cfg(target_os = "macos")]` compiles to nothing and passes. A green run there proves nothing about macOS behavior.

What is worth running on Linux:

```bash
just test-crate ferros-core
just check-boundary
cargo nextest run -p ferros-tests --test portable
```

macOS failures cannot be reproduced there, and missing-documentation warnings (`#![warn(missing_docs)]`) only show up in `just lint` on macOS.

<a id="mutation-testing"></a>
## Mutation testing

Mutation testing changes your code on purpose and checks whether any test notices. It is the quickest way to confirm a new test fails without the change it covers.

```bash
brew install cargo-mutants
just mutants            # compares against trunk
just mutants my-base    # compares against another branch or commit
just mutants trunk --list   # list the mutants without testing them
```

It mutates only the lines changed since the merge base, including uncommitted, staged and untracked (not ignored) files, so you can check a change before committing it. A `MISSED` mutant is a changed line no test notices. The report goes to `mutants.out/` (gitignored), and the configuration is in `.cargo/mutants.toml`. It runs on demand and is not a CI gate.

How it works:

- cargo-mutants builds in a scratch copy of the tree. That copy's `.cargo/config.toml` points at its own `scripts/cargo-test-runner.sh`, so test binaries still get the debugger entitlement.
- The recipe points `CARGO` at `scripts/mutants-cargo.sh`, which tests each mutant in two stages: unit and mock-backend tests first, so a mutant they catch never starts a fixture, then the real-process tests in `ferros-tests`, with `FERROS_BIN` set to the mutant's signed `ferros`.
- On macOS each stage runs under `ferros-dev reap --watch`, so a fixture leaked by one mutant is killed before the next one runs.
- The unmutated baseline runs only the mutated package's tests. An integration test that already fails on the base therefore shows up as caught mutants rather than as a baseline failure, so run `just test-integration` first.

Extra arguments are passed to cargo-mutants. If you find surviving mutants outside the scope of your PR, file an issue rather than fixing them in the same PR.

<a id="test-affected-engine"></a>
## How `just test-affected` chooses tests

`crates/ferros-test-affected` reads a map of the workspace's code: for every coverage region (roughly, every expression that can run on its own), the single tests that entered it. `just test-affected-map` records it. It runs every test once with coverage and saves the map under `ferros/test-affected/` in the shared Git directory, so all worktrees use the same ones. A map belongs to a commit, so record it on an up-to-date `trunk`:

```bash
rustup component add llvm-tools   # once, for llvm-cov and llvm-profdata
just test-affected-map
```

`just warm-seed` does the same when the code has changed since the newest map, so running it after you update `trunk` keeps the map fresh. The 5 newest maps are kept and a choice reads the 3 closest, because a test takes some paths only sometimes (two recordings of one commit differ in about 0.1% of their region-test pairs). A failure on such a path can still be missed. Without a map, or when the closest one is more than 20 merges old, a change to the engine runs both full suites, and the output says so.

The tool parses both versions of each changed file and works out where the difference can matter:

| Change | Tests it chooses |
| --- | --- |
| A function | Those that reached the first statement that differs. A change inside a branch, a match arm or a closure counts only for those that entered it |
| A type: a field, attribute or derive, or its `Drop` or `Deref` | Those that reached a place that builds a value of it, since little about a type shows without a value. A type with `Default`, `Deserialize` or one of clap's derives also counts where such a value is asked for, an error with `#[from]` where one can be made, and a changed layout where its size is |
| A constant, alias, macro or `const fn` | Those that reached code that names it, also through other constants and types, and in a format string (`"{LIMIT}"`) or an attribute of serde |
| A new method | Those that reached a call it can take over: one with that name on a value of that type, or the trait's default method it overrides |
| A new function, type or import | Those that reached code that already says the name and may now mean the new one. A name nobody said chooses nothing |
| A new field that starts empty, a new enum variant | None by themselves: only code that says the name can tell. That code changed too. A variant put before others of an enum without fields renumbers them, so it counts as a change to the type |
| A test | Itself, by name |
| A fixture | Those that name it |

Comments, layout and attributes such as `#[allow]` or `#[must_use]` choose nothing. Doc comments do where something reads them: in a macro call, or on a type with one of clap's derives. A function the map does not know is followed to its callers by name; when nothing names it, both full suites run. What the tool cannot answer, such as a changed `cfg` attribute on an item or module, or a file it cannot parse, runs both full suites. The rules and their reasons are in `src/choose.rs`, `src/names.rs` and `src/values.rs`.

The tool is a Rust crate because the rules need Rust parsed properly, for which it uses `syn`, and because it has to run on Linux too. `tools/ferros-dev` is Swift, has no Rust parser and runs only on macOS. Shell keeps what is only glue: `scripts/test-affected-map.sh` builds and runs the tests with coverage.

### Checking the choices

When `just check` fails, it names each failed test that `just test-affected` would have skipped. If it names one, that is a bug: add the change to the sample and fix the rule.

`just test-affected-replay` replays changes that are known to make tests fail, from `crates/ferros-test-affected/sample/`, and reports how many failures the current rules would miss and how much test CPU they skip. Run it after any change to the rules. It runs no tests, but it needs one `just test-times` run for the CPU numbers. `--verbose` prints what chose the tests of each change, and `--whole` replays pull requests with all their files instead of only `crates/*/src`.

Results on 73cec76c (December 2026), against the shell scripts this tool replaced:

| Sample | Changes with a missed failure, before | Now | Test CPU skipped, before | Now |
| --- | --- | --- | --- | --- |
| 77 mutations of one function | 0 | 0 | 55.1% | 79.6% |
| 50 other changes: types, constants, attributes, derives, trait impls, macros, imports, shadowing | 3 | 0 | 21.2% | 72.0% |
| 86 merged pull requests, only their engine code | 0 | 0 | 13.3%, 40 ran everything | 52.2%, 7 ran everything |

The first two were run in full, in a VM, so their lists of failures are complete unless marked `cut_short`. For a pull request the replay skips what a map from before it would, and looks its failures up with the closest later map, since they are tests it added. A replay on your machine has only your own maps and prints lower numbers for old pull requests. Choosing takes 0.3 seconds for one edited function and up to about 0.8 for a type the whole workspace uses.

Two limits are known:

- **A path a test takes only sometimes.** One test fails with one of the 127 changes in 3 of 20 runs, and reached its code in 1 of 14 recordings. The table's map has it; a second recording of the same commit does not, nor do maps 5 to 20 merges older, and with those this failure is missed. The pull requests then skip 39.9% to 47.5%. Maps older than 20 merges were not tested, so they are refused.
- **What the compiler infers across functions**, such as the size of a type that only a generic function asks for.

<a id="fuzzing"></a>
## Fuzzing

`fuzz/` holds [cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz.html) targets. It is a separate workspace, excluded from the root one, so `just test` and `just check` never build it.

| Target | What it feeds random input to |
| --- | --- |
| `dap_frame` | DAP `Content-Length` framing (`dap::transport::read_frame`) |
| `rpc_line` | JSON-lines and JSON-RPC request decoding (`rpc::wire::Framing::parse`) |
| `dwarf_symbols` | DWARF line tables, functions and symbolication |
| `dwarf_types` | DWARF type resolution, value formatting and statics |
| `dwarf_locations` | DWARF variable scopes, location lists and expressions |
| `unwind_eh_frame` | `.eh_frame`, `.eh_frame_hdr`, `.debug_frame` and unwind hints |
| `macho_header` (macOS) | Mach-O headers and load commands, mapped and as single or universal files |
| `macho_symtab` (macOS) | `LC_SYMTAB`, `LC_FUNCTION_STARTS`, and naming function pointers from `__eh_frame` and `__unwind_info` |
| `macho_compact_unwind` (macOS) | `__unwind_info` lookup and arm64 encodings |

`ferros` is a binary crate, so its targets compile the relevant module in with `#[path]`. The `ferros-core` and `ferros-macos` targets call `#[cfg(any(test, fuzzing))]` check functions directly (`symbols::fuzz`, `values::fuzz`, `macho::fuzz`).

To run one, install cargo-fuzz (`brew install cargo-fuzz`) and the nightly toolchain from `just setup`:

```bash
just fuzz dap_frame                         # runs until you stop it or it finds a crash
just fuzz dap_frame -max_total_time=60      # extra arguments go to libFuzzer
```

Each run starts from the seeds in `fuzz/corpus/<target>` and writes new inputs to `fuzz/found/<target>` (gitignored). A crashing input lands in `fuzz/artifacts/<target>`. Copy it into `fuzz/corpus/<target>` along with the fix. Each module's `replays_the_fuzz_corpus` unit test runs every checked-in input on stable, so `just test` keeps them as regression tests. Keep the checked-in corpus small and hand-picked; do not commit a whole `found/` directory.

<a id="microbenchmarks"></a>
## Microbenchmarks

`just bench-micro` runs the [divan](https://docs.rs/divan) benchmarks in `crates/ferros-core/benches/micro/` and prints the fastest, slowest, median and mean time for each:

- **DWARF:** `load_image`, and the first-lookup costs `line_index_build` and `type_table_build`.
- **Line lookup:** `line_at_address`, `statement_at_address`, `line_addresses`, `symbolicate`.
- **Unwinding:** `cfi_recursion` through a hinted `eh_frame` FDE, 8 and 64 frames deep.
- **Value formatting:** a struct, nested structs with an enum, and an array of sixteen structs.

They read a checked-in sample image, `crates/ferros-core/benches/data/sample.mock` (64 compilation units and 2,048 functions in the neutral mock object format), and launch nothing, so they run on any OS without the debugger entitlement. `benches/micro/sample.rs` generates the sample. A run fails if the checked-in bytes no longer match, and `FERROS_BENCH_REGENERATE=1 just bench-micro` rewrites them.

Extra arguments go to divan, either a name filter (`just bench-micro line_lookup`) or options (`--sample-count 500`). There is no baseline and it is not a CI gate: compare two commits on the same quiet machine. To measure whole debugger sessions instead, use [`just bench`](#bench).

<a id="project-corpus"></a>
## Project corpus

`just corpus` answers "does Ferros still work on real programs?". It clones 13 open-source projects at pinned commits (ripgrep, bat, mini-redis, axum, rust-analyzer, ruff, rayon, rusqlite, pyo3, egui, heapless, just, and a small procedural-macro workspace), builds them one at a time, and debugs each with a release build of Ferros. Run it before a release and after a large engine change. It is not part of `just check` or CI.

```bash
just corpus                       # every row
just corpus --only ripgrep,bat    # some rows
just corpus --offline             # download nothing
just corpus --list                # the rows and their commits
```

Each row stops at a breakpoint, checks the function, the backtrace and some variables (their values too, where the row's input or the project's source says what they are), steps, runs to further breakpoints, and lets the program end. The table shows `ok`, `FAILED` with the reasons, or `not run` when the project needs something this Mac does not have, such as a Rust toolchain. It exits 1 unless every row is `ok`. Egui's row opens a window for a moment.

**It runs other people's code.** Building a project runs its build scripts. They get their own Cargo home and home directory and none of your environment variables, but that is no sandbox.

**Disk and time.** Sources, crates, builds and Ferros's cache for them are in `~/Library/Caches/ferros-corpus` (`FERROS_CORPUS_DIR` overrides it): about 16 GB. Nothing else is there, so delete the directory to get the space back. The command deletes and replaces folders in it, so it refuses a directory with files in it that it did not make. A row whose disk space would leave less than 10 GB free is not run. The first run takes about ten minutes; later ones, with everything built, about one and a half.

**First-stop times.** `cold` is from starting Ferros to the first stop with its debug-info cache empty, as after a build; `warm` is the same again. The command applies no limit, because the times depend on the machine. The v0.1 goal (C8 in [#1388](https://github.com/JamalLyons/ferros/issues/1388)) is 15 s cold and 5 s warm for a dev build of about 200 MB on an M4 Mac, which is rust-analyzer's row.

Recorded on 2026-12-27 on an M4 Mac (10 cores, 16 GB, macOS 27.2.1), with little else running:

| Project | Program | Cold | Warm |
|---|---|---|---|
| ripgrep | 17 MB | 1.76 s | 0.45 s |
| ripgrep-release | 7 MB | 2.04 s | 0.59 s |
| bat | 38 MB | 3.86 s | 0.91 s |
| mini-redis | 16 MB | 1.80 s | 0.47 s |
| axum | 18 MB | 1.94 s | 0.47 s |
| rust-analyzer | 222 MB | 10.66 s | 3.50 s |
| ruff | 60 MB | 5.00 s | 2.04 s |
| rayon | 19 MB | 2.05 s | 0.47 s |
| rusqlite | 12 MB | 1.04 s | 0.33 s |
| pyo3 | 1 MB | 0.39 s | 0.13 s |
| egui | 27 MB | 9.33 s | 1.95 s |
| heapless | 4 MB | 0.41 s | 0.16 s |
| just | 30 MB | 3.12 s | 0.81 s |
| proc-macro | 1 MB | 0.34 s | 0.19 s |
| build-script | 1 MB | 0.15 s | 0.08 s |

The rows are in `crates/ferros-tests/src/corpus/projects.rs`. Projects without a `Cargo.lock` of their own use one from `crates/ferros-tests/corpus/locks/`.

<a id="parallel-worktrees"></a>
## Parallel worktrees

Contributors and agents often work in several git worktrees at once. [Worktrunk](https://worktrunk.dev) (`brew install worktrunk`, command `wt`) runs the project hooks in `.config/wt.toml`. The first time, it asks you to approve them.

- `wt switch -c <branch>` creates a worktree. Its `pre-start` hook clones the primary worktree's `target/` directory (the only path in `.worktreeinclude`) as an APFS reflink. That takes about 3 seconds, uses no extra disk, and lets the first build reuse compiled dependencies. `tools/ferros-dev/run.sh` reuses a content-hashed `ferros-dev` binary from the shared cache when that tree is unchanged, so a new worktree does not rebuild the Swift tool.
- A worktree made by another tool starts with an empty `target/`. Warm it once with `wt step copy-ignored` before the first build.
- **Keeping the clone source warm (optional):** After updating `trunk` in the primary checkout and before creating new worktrees, run `just warm-seed` in the primary checkout. It pre-builds the unit test targets, `ferros-tests` (with `--no-run`), the signed `ferros` binary, and the rustdoc JSON a `ferros-lints` test reads (45 CPU-s when cold) at `nice -n 10`. On macOS it then runs every test once to record a map for `just test-affected`, if the code changed since the last one (1.5 to 3 minutes; `FERROS_WARM_SEED_MAP=0` leaves it out). New worktrees cloned from a warm primary `target/` reuse the compiled registry dependencies, avoiding a cold dependency build (over 120 CPU-s saved vs an empty `target/`; workspace crates and `build.rs` scripts still rebuild with the new worktree's paths, which is expected).
- `wt merge` rebases, then runs the pre-PR checks as its `pre-merge` hook. `wt hook pre-merge` runs them on their own.
- `wt remove` kills the worktree's leaked fixtures (`pre-remove`) before deleting it.

### Which Rust the recipes use

Homebrew's `cargo` and `rustc` ignore `rust-toolchain.toml`, so with `/opt/homebrew/bin` first in `PATH` a bare `cargo test` uses Homebrew's Rust, not the pinned one. The `just` recipes do not. When `just` loads, `scripts/toolchain.sh` reads the channel from `rust-toolchain.toml`, asks rustup (`rustup which`) for that toolchain's `bin` folder, and the `JustFile` puts it first in `PATH` and exports `RUSTUP_TOOLCHAIN`. Everything a recipe starts gets the same compiler: Cargo, nextest, and the `cargo` or `rustc` that tests run by name. Nothing is ever installed for you.

- **Not the pinned one, said once:** when a recipe will not use the pinned toolchain, it prints one `toolchain:` line on stderr naming what runs instead.
- **Not installed, or no rustup:** the line says so, and the recipe carries on with whichever `cargo` is first in `PATH`, which may be Homebrew's. It does not stop. This also applies to a `FERROS_TOOLCHAIN` that is not installed. Install the pinned one with `just install-rust` (or `rustup toolchain install <version> --profile minimal`) and run again.
- **Another toolchain on purpose:** set `FERROS_TOOLCHAIN` to an installed rustup toolchain name, for example `FERROS_TOOLCHAIN=beta just test`. The line names it. Homebrew's Rust on purpose: `rustup toolchain link homebrew /opt/homebrew`, then `FERROS_TOOLCHAIN=homebrew just test`. `just test-values`, `just corpus`, `just generated-check --toolchain` and the fuzz recipe take their own toolchains and are unaffected.
- **CI:** with `CI` set the script changes nothing and prints nothing; CI installs the pinned toolchain itself.
- Outside `just`, use `cargo +<version>` or a shell where rustup's `cargo` comes first. Nothing here changes or removes Homebrew's Rust or your shell setup.
- Tests that run `cargo` or `rustc` (`crates/ferros-tests`) take the choice from `PATH` and `RUSTUP_TOOLCHAIN`; a helper that builds in a temporary folder has no `rust-toolchain.toml` there, so it depends on `RUSTUP_TOOLCHAIN`. Do not hard-code a version in a test.

<a id="compile-permits"></a>
### Compile permits

On macOS, the everyday build, test, lint and docs-check recipes run cargo through `scripts/permits.sh`, so all your worktrees share one pool of compile permits instead of each starting a rustc per core. One active worktree gets every core; more of them together run about one more rustc process than there are cores. The pool does not limit how many tests nextest runs at once.

There is nothing to set up. The first recipe starts a small background process, the holder, which exits after ten minutes without use. `tools/ferros-dev/run.sh jobserver status` shows it, the free permits and the active worktrees.

- A make jobserver you set yourself is kept.
- `FERROS_PERMITS=0 just <recipe>` runs without the pool. CI (any environment with `CI` set) and Linux never use it.
- To give another command its share, run `sh scripts/permits.sh cargo build ...`. Plain `cargo` commands and the other recipes that compile stay outside the pool: `warm-seed`, `install`, `demo`, `gen-docs`, `fuzz`, `mutants`, `oracle`, and the Ferros build in `just bench`.
- If the pool cannot be set up, the command runs without it and says so. Killing the holder does not fail a running build, and the next recipe starts a new one.

### T3 Code project scripts

T3 Code creates worktrees without `wt`, so these hooks do not run there. Instead, each person adds two project scripts once in their own T3 app (top-right panel, **Add project script**). They are stored per machine, not in the repository, and scripts set through T3's API are ignored.

| Name | Command | Toggles |
|---|---|---|
| Warm build cache | `wt step copy-ignored --require-include` | Run automatically on worktree creation; wait for it to finish before the agent starts |
| Kill fixtures | `just kill-fixtures` | Run in the thread's worktree when the thread settles |

<a id="disk-usage"></a>
## Disk usage

Each worktree's `target/` starts as an APFS clone of the primary checkout's cache and costs almost nothing, but it grows to several gigabytes as it rebuilds. Cargo never deletes a build unit it stopped using (old `target/debug/build/<crate>/<hash>` and `target/debug/incremental/<crate>-<hash>` directories, and each `ferros-tests` build-script run keeps its compiled fixtures), and nothing removes a worktree after its branch merges. `just storage` reports and cleans this up.

```sh
just storage                                        # report and plan; changes nothing
just storage clean --sweep --apply                  # stale build units only, every worktree; safe anytime
just storage clean --all --apply                    # also remove merged worktrees and empty idle targets
just storage clean --worktrees --branches --apply   # also `git branch -d` removed branches
just storage clean --all --ignore t3-1234abcd --apply   # leave one worktree alone
```

> **Be careful with the destructive flags.** Never pass `--worktrees`, `--targets` or `--discard-dirty` unless you mean to: they delete other people's or agents' worktrees, caches and uncommitted work. Always pass `--ignore "$(basename "$PWD")"` (run from the worktree root) so your own worktree is left alone.

`just storage` (which runs `ferros-dev storage`) scans every worktree of the repository with a progress bar, then prints one row per worktree: branch, merged or open, dirty or clean, idle time, `target/` size, stale bytes, and the action a full clean would take with the bytes it would free, or why it keeps the worktree. Colors appear only on a terminal (`NO_COLOR` turns them off, `FORCE_COLOR` forces them). `clean` prints the same table for the chosen actions and acts only with `--apply`.

What each option does:

- `--ignore <worktree>` (repeatable or comma-separated) excludes a worktree from every action, including the sweep, and logs it as skipped. It matches the directory name, branch or path. An agent running a clean passes its own worktree.
- `--sweep` keeps the newest unit of each crate and deletes the others that have not been touched for `--stale-days` (default 2). Cargo rebuilds anything it needs.
- `--worktrees` removes a worktree whose HEAD is an ancestor of `--base` (default `origin/trunk`; add `--fetch` to update it) and that has no uncommitted or untracked changes. A squash-merged branch is not an ancestor, so it stays.
- `--discard-dirty` also removes merged worktrees that have changes. Each one's uncommitted and untracked changes are first saved to `.git/ferros-storage-backups/<worktree>.patch` (restore with `git apply`). A worktree whose patch cannot be written is kept. Changes inside submodules are not saved.
- `--targets` deletes `target/` of merged worktrees, and of open ones idle for at least `--idle-days` (default 7). Idle time comes from git (the last HEAD reflog entry and changed files), not from `target/`, which rust-analyzer touches.

Some worktrees are never touched: the primary checkout and the worktree you run from (they are only swept), any worktree active in the last `--min-idle-hours` (default 24), and any worktree with a fixture process running from its `target/`.

**Sizes.** `target` and `stale` are allocated bytes, matching `du`. `frees` is the APFS private size, the bytes no clone shares, which is what deleting actually returns. A freshly cloned `target/` reports gigabytes but frees almost nothing.

**Speed.** A full scan of about 80 worktrees (280,000 files) takes about 1.8 seconds cold and 0.6 seconds warm:

- Directories are read with `getattrlistbulk(2)`, so one system call returns sizes for a whole batch of entries.
- Cargo units are walked in parallel on about as many threads as the machine has performance cores. More threads only add APFS lock contention.
- Unit sizes are cached in `~/Library/Caches/ferros-storage` (the tool's name before it became `ferros-dev storage`; kept so existing caches, trash and backups stay where they were). A unit is walked again only when one of its directories' modification times changed. The cache expires after 6 hours or after any clean. `--no-cache` runs without it.
- A clean renames trees into `<git dir>/ferros-storage-trash/`, which is instant, and a detached background process deletes them. The next run finishes any leftover trash. `--foreground` deletes in place and waits.

<a id="developer-tools"></a>
## Developer tools

`tools/ferros-dev` is a Swift package of developer tools, run as `ferros-dev <subcommand> [args]`. `ferros-dev help` lists the subcommands, and [`tools/ferros-dev/README.md`](tools/ferros-dev/README.md) maps the package. It uses only system frameworks (Foundation, OSLog for `log-capture`, and Security for `doctor`) and has no package dependencies, so building it needs no network.

`just` recipes run it through `tools/ferros-dev/run.sh`. When `tools/ferros-dev` is clean, the script keys the release binary by a content hash of that tree (`git ls-files -s tools/ferros-dev`) and reuses it from `~/Library/Caches/ferros-dev/<hash>/` (or `$XDG_CACHE_HOME/ferros-dev/<hash>/`, or `$FERROS_DEV_CACHE/<hash>/` when that override is set). A new worktree at the same commit therefore skips `swift build`. Uncommitted or untracked edits under `tools/ferros-dev` build in that worktree only, keyed by mtime as before, and do not write the shared cache. After a successful insert the cache keeps the newest five hashes. With nothing changed the script starts in a few milliseconds.

Adding a subcommand: shared helpers (process running, terminal output and tables, worktree discovery) and the router are in `Sources/FerrosDevKit/`. The subcommand table is `Sources/ferros-dev/main.swift`. A new subcommand is one file under `Sources/ferros-dev/Commands/` plus one line in that table, and its tests go in `Tests/ferros-devTests/<Name>Tests.swift`. `just test-tools` runs `swift test --package-path tools/ferros-dev` (XCTest), and CI runs it in the `tools-macos` job.

| Subcommand | Recipe | Purpose |
| --- | --- | --- |
| `storage` | `just storage` | Disk usage across worktrees; see [Disk usage](#disk-usage). |
| `reap` | `just kill-fixtures` | Kill this worktree's leaked fixture processes. |
| `reap --watch` | used by `just test-integration` | Run a command and kill any fixture it leaks. |
| `doctor` | `just doctor` | Check signing, entitlements, task_for_pid access and toolchains; see [Troubleshooting](#doctor). |
| `log-capture` | `just log-capture` | Collect macOS logs and crash reports for an integration run; see [Troubleshooting](#log-capture). |
| `oracle` | `just oracle` | Cross-check Ferros's backtraces and images against LLDB. |
| `bench` | `just bench` | Measure Ferros's own memory and CPU use on fixed scenarios. |
| `bench-agents` | `just bench-agents` | Measure what N worktrees running the test loop at once cost; see [`bench-agents`](#bench-agents). |
| `test-times` | `just test-times` | List the tests that use the most CPU and the ones that wait longest; see [`test-times`](#test-times). |
| `jobserver` | most build and test recipes, through `scripts/permits.sh` | Share one pool of compile permits between all worktrees; see [Compile permits](#compile-permits). |
| `signed-ferros` | | Build `ferros` (`--release` for a release build) and print the path of a signed copy. |
| `runner` | `.cargo/config.toml` via `scripts/cargo-test-runner.sh` | Cargo target runner: ad-hoc sign each executable Cargo runs with the debugger entitlement, then exec it; see [`runner`](#runner). |

### `reap`

`just kill-fixtures` sends SIGKILL to fixture processes whose executable is under this worktree's `target/` (or `--prefix <dir>`). `--dry-run` lists them without killing. `reap` reads the process table (`proc_listallpids`, `proc_pidpath`) rather than parsing `ps`, so worktree paths with spaces work, and a sibling worktree whose name shares a prefix (`wt` and `wt2`) is never matched.

### `reap --watch`

`reap --watch [--prefix <dir>] -- <command...>` is what `just test-integration` and `just test-values` run nextest under. It runs the command with inherited stdio in its own process group (made the terminal's foreground group while it runs, if the watcher had the terminal), and forwards SIGINT, SIGTERM and SIGHUP sent to the watcher once to that group.

While the command runs, the watcher follows its process tree with kqueue (`EVFILT_PROC`: `NOTE_FORK`, `NOTE_EXEC`, `NOTE_EXIT`). When it exits, a process-table scan also catches fixtures that were reparented to launchd. Every fixture under the prefix that started after the command, and that the watcher saw in the command's tree (matched by pid and start time), is reported with its pid, parent pid, start time (`proc_pidinfo` `PROC_PIDTBSDINFO`) and path, and then killed.

Exit status:

- **86** if it killed a leaked fixture, even when every test passed.
- **The command's own status** if nothing leaked (128 plus the signal number for a signal death).
- **70** if it could not follow the command (a kqueue or waitpid failure).

Fixtures already running when the command started are left alone and noted on stderr. Orphans the watcher never saw in its tree (from another run) are left alone too.

<a id="oracle"></a>
### `oracle`

`oracle` is an independent cross-check of Ferros against LLDB. For one fixture, it runs `ferros launch --json` and `xcrun lldb --batch`, stops both at the line marked `// BREAK: <marker>`, and compares:

- the stopped thread's backtrace: function name, source `file:line`, and whether each frame is inlined;
- the loaded images: path and UUID;
- with `--locals` (opt-in), the stopped frame's arguments and locals, against LLDB's `SBFrame.GetVariables`. Known value or availability differences are forgiven by a documented allowlist that `--help` prints.

```bash
just oracle                        # every case in tools/ferros-dev/oracle-cases.txt
just oracle <fixture> [<marker>]   # one fixture, or one marker in it
```

Markers are found the same way `fixture.marker_line` finds them, in `fixtures/<fixture>.rs`, `fixtures/c/<fixture>.c`, or a multi-file fixture's `fixtures/<fixture>/main.rs` or `lib.rs`.

**The case table.** `tools/ferros-dev/oracle-cases.txt` has one line per `// BREAK:` marker, and `OracleTests` fails when one is missing. Each line gives the program arguments that reach the marker, plus any of:

- `pass=<SIG>` for a signal the fixture raises at itself. Ferros continues past the signal stop, which delivers it; LLDB runs `process handle <SIG> -s false -p true -n false`.
- `send=<SIG>@<ms>` for a signal the oracle sends once the spinning fixture has used that much CPU time (more than it uses before installing its handler; at most one hour).
- `exception=<EXC_...>` for a Mach exception both debuggers continue past.
- `touch=` and `{dir}` for a fixture's control directory.
- `skip: <reason>` for a marker that cannot be compared.

A known difference is noted in a comment on its line. Passing `--pass`, `--send`, `--exception`, `--touch` or `--` on the command line runs a single case without the table.

**Output.** For each case it prints `match`, a frame-by-frame and per-image diff, or the skip reason, then exits with the worst status: 0 for a match or skip, 1 for a difference, 2 for a setup error (the fixture failed to build, the marker is missing, or a debugger did not stop at the breakpoint or ran past `--timeout`, default 60 seconds).

**Normalization.** Some differences are expected and forgiven by named rules: Rust hash suffixes, frames below the stack root, UUID spelling, image order and duplicates, path canonicalization, and more. `tools/ferros-dev/run.sh oracle --help` lists them, and the output names each rule that changed something.

**Details.** Fixtures come from `<cargo target dir>/debug/`, as `just dwarfdump` finds them. Every `just oracle` form builds them first with `cargo nextest run -p ferros-tests --no-run`; `--no-build` skips that. They are copied with their dSYM into `target/tmp/ferros-oracle/<run>/`, which is removed afterwards along with any fixture still running from it. Ferros is `$FERROS_BIN`, `--ferros <bin>`, or the signed copy from [`signed-ferros`](#signed-ferros). LLDB frames are read through its Python SB API, not by parsing `bt` text. `--save <dir>` keeps both raw outputs, for a bug report or a new parser sample under `tools/ferros-dev/Tests/OracleSamples/`.

It is not a CI gate. A difference that turns out to be a Ferros bug becomes an issue.

<a id="bench"></a>
### `bench`

`just bench` measures Ferros's own resource use (not the program being debugged) on seven fixed scenarios: `launch-to-breakpoint`, `backtrace`, `step`, `dwarf-load`, `deep-backtrace`, `value-formatting` and `images-uuid`. `tools/ferros-dev/run.sh bench --help` lists them with what each does. Each scenario is a `ferros launch --json -c ...` session on a staged copy of a fixture (`nested_calls`, `values_paths`, `values_maps` or `recursion`), ending in `kill`. The recipe builds the fixtures first.

```
ferros-dev bench [--release | --debug] [--runs N] [--out FILE] [--baseline FILE] [--update-baseline [--allow-dirty]] [--tolerance PCT] [--ferros BIN] [--timeout S]
```

Each scenario runs once untimed, then N times (default 5). After the Ferros process exits and before it is reaped (`waitid` with `WNOWAIT`), `proc_pid_rusage` (`RUSAGE_INFO_V4`) gives its lifetime peak physical footprint and its user and system CPU time (Mach time converted with `mach_timebase_info`). `wait4` then gives peak RSS. Wall time runs from spawn to exit.

It prints a table with the median and the min-max range per metric, and writes JSON, including a description of the machine (model, CPU, CPU count, memory, macOS version), to `target/bench/bench.json`.

**Regressions.** Medians are compared against `tools/ferros-dev/baselines/bench.json` (machine notes are in `baselines/README.md`). A median that is more than PCT percent (default 25) *and* more than an absolute floor (1 MB, 3 ms CPU, 10 ms wall) above the baseline is flagged. Regressions are warnings only: the exit status stays 0 (1 if a Ferros run failed, 2 on a setup error), and under GitHub Actions each one is also a `::warning` annotation. The CI integration job runs it and uploads the JSON as the `bench` artifact without ever failing on it.

**Updating the baseline.** `--update-baseline` writes the run to the baseline file. Rewrite it on a quiet machine when a change is meant to move the numbers. It refuses (exit 2), both before running and again before writing, if a tracked file other than the baseline has uncommitted changes or `git status` fails, so the baseline always names the commit it measured. `--allow-dirty` writes anyway and records the commit as `<sha>+dirty`.

It measures a release build by default (`--release`: `cargo build --release -p ferros` and its signed copy; `$FERROS_BIN`, which the test recipes point at a debug build, is ignored). `--debug` measures a debug build, which is `$FERROS_BIN` when set. `--ferros <bin>` overrides either.

<a id="bench-agents"></a>
### `bench-agents`

`just bench-agents --worktrees N` measures what N agents working at once cost the machine. Use it for before-and-after numbers when a change claims to make the test loop cheaper.

```
ferros-dev bench-agents --worktrees N [--runs R] [--touch CRATE] [--out FILE]
```

It creates N temporary worktrees of `HEAD` (commit first: uncommitted changes are not measured), clones this worktree's `target/` into each, and runs the loop once in each to warm it. Then, R times (default 3), all of them run the loop at the same moment: touch CRATE (default `ferros-core`), `just test`, `just test-integration`.

It prints one row per worktree and one for all together, and writes JSON with every run to `target/bench-agents/bench-agents.json`:

- **Wall and CPU seconds** per phase and for the whole loop, as medians over the runs. CPU is user plus system time of `just` and every descendant it waited for. In the `all` row, wall is the slowest worktree's and CPU is the sum.
- **Peak `rustc` and fixture processes** running at once, sampled four times a second.
- **Peak load average, peak swap and lowest free memory.** These are the whole machine's while that worktree's loop ran, so use an otherwise idle machine. Cached files count as free.
- **Failures**, summed over the runs, with the name of each failed test below the table. Each phase's output is in `target/bench-agents/logs/`.

The exit status is 0 even when tests failed. It is 1 when a phase failed for another reason (a build error, a failed doctest, a leaked fixture), 2 on a setup error, and 128 plus the signal number when interrupted. Ctrl-C (or SIGQUIT, SIGTERM or SIGHUP, as when the terminal closes) kills the loops and their fixtures and removes the temporary worktrees. Only SIGKILL leaves them behind: `git worktree list` shows them under a `ferros-bench-agents-` directory, and `git worktree remove --force` removes them.

It is not a CI gate and has no checked-in baseline.

<a id="test-times"></a>
### `test-times`

`just test-times` shows which tests are worth making cheaper. It runs `just test` (without doctests) and `just test-integration` once each and prints the areas and the 50 tests that use the most CPU, then the 50 tests that wait longest.

```
ferros-dev test-times [--suite test|test-integration] [--filter FILTERSET] [--runs R] [--top N] [--out FILE]
```

- **CPU** is the user plus system time of the test process and every descendant that was waited for: `ferros`, fixtures, a compiler. It limits how many agents fit on one Mac.
- **Waiting** is wall time minus CPU: sleeps, timeouts, settle windows. It only makes one run longer. On a busy machine it includes time spent queued for a core, so use an idle one. A test that keeps several cores busy can hide its waiting.

Every test's times go to `target/test-times/test-times.json`. With `--runs`, times are medians. The exit status is 0 even when tests failed (they are named on stderr), 1 when a suite failed for another reason or no test ran, and 2 on a usage or setup error. Use [`bench-agents`](#bench-agents) for the before-and-after numbers of a change to the whole loop.

<a id="signed-ferros"></a>
### `signed-ferros`

Runs `cargo build -p ferros` (enabling the `test-util` engine features on debug builds so `FERROS_BIN` reuses already compiled engine crates) and prints the absolute path of `<exe>-signed`, a copy signed with `crates/ferros-macos/ferros.entitlements`. It re-signs only when the size or modification time of the binary or the entitlements file has changed since the last signing (the key is stored in `<exe>-signed.key`), so editing the entitlements takes effect without a rebuild. `--release` builds and signs a default-feature release binary instead. `just test-integration` and `just test-values` export it as `FERROS_BIN` unless that is already set, and `oracle` and `bench` use it when neither `--ferros` nor `FERROS_BIN` is given.

<a id="runner"></a>
### `runner`

`.cargo/config.toml` sets `scripts/cargo-test-runner.sh` as the target runner for `aarch64-apple-darwin`, so Cargo calls it for every executable it runs (`cargo test`, `cargo nextest run`, `cargo run`, doctests). When `ferros-dev` is built and newer than every `tools/ferros-dev` source and `Package.swift`, the script hands off to `ferros-dev runner <executable> [args...]`; otherwise (before the first Swift build, or with stale sources) it does the same work itself. The runner ad-hoc signs a copy of the executable with `crates/ferros-macos/ferros.entitlements`, caches it under `<exe dir>/.ferros-runner/<exe>/{signed,unsigned}/` with a `.stamp` naming the file identities it was made from, and `execvp`s it so exit status and signals pass through. A warm cache hit runs no subprocess. `FERROS_TEST_UNSIGNED=1` runs without the debugger entitlement; `FERROS_RUNNER_SKIP=1` execs the executable unchanged. `just doctor`'s `runner-copies` check reads this cache.

### Manual walkthroughs and demos

These are manual tools outside `ferros-dev` and the Cargo workspace. None is a CI gate.

- **[`tools/dx-walkthrough/`](tools/dx-walkthrough/README.md)**: the user-path walkthrough kit run before a release or after a batch of engine and front-end changes. `CHECKLIST.md` lists numbered checks per surface (install, REPL, `--json`, JSON-lines, `ferros rpc`, `ferros dap` in Zed, VS Code and nvim-dap, `ferros-sdk`, the `--tui` terminal matrix, async debugging), `demo/` and `async-demo/` are standalone programs to debug, `drive.swift` drives any GUI app with keystrokes, clicks and screenshots, and `results/` keeps per-run summaries. `ferros-logged` is a DAP-logging shim to set as any editor's adapter binary. Zed's request shapes are pinned by `crates/ferros-tests/tests/native/dap_zed.rs`.
- **[`tools/demo/`](tools/demo/README.md)**: `shipyard`, the standalone demo program for the TUI and README recordings (`demo.tape`, checked against `demo.golden.txt`). It shows value inspection, rayon threads, inlined frames, conditional breakpoints and logpoints, and a breakpoint that resolves when a `dlopen`ed plugin loads. Build it with `cargo build --manifest-path tools/demo/Cargo.toml`.

### `ferros-debug` agent skill

[`skills/ferros-debug/SKILL.md`](skills/ferros-debug/SKILL.md) is the user-facing [Agent Skill](https://agentskills.io) that teaches a coding agent to debug a Rust program with the `ferros` CLI's JSON output. It ships for users (installed by copying the folder, as [`docs/guide/agents.md`](docs/guide/agents.md) describes) and is not one of this repository's contributor skills (see [Agent skills](#agent-skills)). Keep its commands and error codes in step with the CLI when either changes.

<a id="website-and-docs-site"></a>
## Website and docs site

The landing page (`/`) lives in [`website/`](./website/) and is not part of the Cargo workspace. The user and architecture docs live in [`docs/guide/`](./docs/guide/) and are loaded directly by Astro Starlight at `/docs/...`, with no sync step. Internal engineering docs (`docs/adr/`, `docs/design/`, `docs/reviews/`) are not published. [`website/README.md`](./website/README.md) explains how to run the site, how it deploys to GitHub Pages, and how docs versions will work once releases are tagged.

```bash
just website-dev
just website-build
just website-check
```

<a id="code-navigation"></a>
## Code navigation

In Claude Code, the `LSP` tool (rust-analyzer) answers semantic questions about Rust code. Load it first with `ToolSearch` query `select:LSP`. Use `rg` for text, comments and non-Rust files.

| Question | `operation` |
|---|---|
| Where is this defined? | `goToDefinition` |
| Who uses this? (before renaming or changing a signature) | `findReferences` |
| Who implements this trait (`Backend`, `ObjectFormat`, `TargetRuntime`)? | `goToImplementation` |
| What is this type, or what does it return? | `hover` |
| Who calls this function? | `prepareCallHierarchy`, then `incomingCalls` |
| What is in this file? | `documentSymbol` |
| Find a symbol by name | `workspaceSymbol` (pass `query`) |

`line` and `character` are 1-based and must point at the symbol's name. Right after a session starts, rust-analyzer is still indexing the workspace, so an empty `workspaceSymbol` or `findReferences` result means "not indexed yet", not "unused". Retry, or confirm with `rg`, before deleting or renaming anything. Other agents (Codex, Cursor) have no `LSP` tool; they use `rg` and the per-crate `AGENTS.md` maps.

**rust-analyzer's own target directory.** Claude Code starts rust-analyzer from the repo-local plugin `.claude/skills/ferros-rust-analyzer`, and `.claude/settings.json` turns the two marketplace `rust-analyzer-lsp` plugins off here, because only one server can own `.rs` files. The plugin's `.lsp.json` sets two options:

- `cargo.targetDir: true` puts rust-analyzer's Cargo output in `target/rust-analyzer`, so it never holds the build lock of `target/debug` while you build.
- `checkOnSave: false` skips the full workspace `cargo check` at startup and after every edit. Build scripts and proc macros are still built at startup, in `target/rust-analyzer`. rust-analyzer still reports the errors it finds itself; the compiler's come from your own build.

A checked-in `rust-analyzer.toml` cannot replace the plugin: rust-analyzer 1.100.0 ignores `cargo.targetDir` there and still runs its startup check in `target/debug`. The plugin loads once you have trusted the repository in Claude Code, and only in sessions whose working directory is the repository root; `claude plugin list` shows it as `ferros-rust-analyzer@skills-dir`. Other editors keep their own settings; set the same two options there if your editor blocks your builds.

<a id="agent-skills"></a>
## Agent skills

Shared agent skills come from the `vendor/agent-skills` submodule ([Agent-Skills](https://github.com/JamalLyons/Agent-Skills)), and `.claude/skills/<name>` are relative symlinks into it. After cloning, run `git submodule update --init`. Cargo and CI do not need it.

To update the pin, run `git submodule update --remote vendor/agent-skills` and commit the new pointer. A new upstream skill needs a matching `.claude/skills/<name>` symlink.

`just skills-sync` (run by the Claude Code `SessionStart` hook in `.claude/settings.json`) moves the primary checkout's submodule to the latest `origin/trunk` and runs its `install.sh --replace-links`, which links every skill into `~/.claude/skills`, `~/.agents/skills` and `~/.gemini/config/skills` for any agent. It never changes the committed pin, so the primary checkout shows `M vendor/agent-skills` while it is ahead. Do not commit that by accident. Agents without the hook still read the global links from the last sync.

If you keep your own Agent-Skills clone, run `git config ferros.agentSkillsDir <path>` once. `just skills-sync` then links the global skills to that clone and leaves the submodule alone. It fast-forwards the clone only when it is clean and on `trunk`, so uncommitted edits and other branches stay as they are, and are live in your agents.

**Claude Code hooks.** `.claude/settings.json` also runs, from `scripts/hooks/` (tests: `scripts/tests/hooks.sh`):

- `session-env.sh` at session start: in zsh, an unquoted glob that matches nothing no longer aborts the command.
- `rustfmt-edited.sh` after every Edit, Write and Bash call: formats the `.rs` files that call changed. It skips files whose committed version is not rustfmt-clean, because `cargo fmt` never reaches those (modules declared by a macro, `tools/agent-eval` cases).

Each crate with an `AGENTS.md` has a one-line `CLAUDE.md` that imports it. Claude Code loads the file when it opens something in that crate; without it a nested `AGENTS.md` is ignored, because the root has a `CLAUDE.md`. Edit the `AGENTS.md`.

Repo-local skills are not part of the submodule. They live in `.agents/skills/<name>/SKILL.md` (provider-neutral; Codex reads this directory). `.claude/skills/<name>` and `.cursor/skills/<name>` are relative symlinks to that directory, so Claude Code and Cursor load the same file. Invoke a skill by its `name`.

<a id="troubleshooting"></a>
## Troubleshooting

<a id="doctor"></a>
### Start with `just doctor`

`just doctor` (`ferros-dev doctor`) checks your setup without sudo and without changing anything. It prints `pass`, `fail`, `warn` or `skip` for each check, along with the command that fixes it:

- **`debugger-signature`, `debugger-entitlement`:** `target/debug/ferros` has a valid signature (ad-hoc is fine) that carries the key in `crates/ferros-macos/ferros.entitlements`. A plain `cargo build` relinks it without the entitlement; the fix is `just sign-debugger target/debug/ferros`. Skipped, with a `just build` hint, when it is not built.
- **`runner-copies`:** the Cargo runner's cached signed copies carry the entitlement. These are under `<exe dir>/.ferros-runner/<exe>/signed/`; only the copy the cache's `.stamp` names, for executables that still exist, is checked. Skipped when there are none yet.
- **`taskport-rule`:** the `system.privilege.taskport` authorization rule that task_for_pid consults, read with `AuthorizationRightGet`. It passes for `allow` (what CI writes), for a rule that admits `_developer` members without a prompt, and for the macOS default (class `user`, group `_developer`, `authenticate-user`) in a session with a screen, where you approve the "Developer Tools Access" dialog once. It warns for that default in a session without a screen (SSH, CI), because launches hang there. It fails for `deny`.
- **`devtools-security`, `developer-group`:** `DevToolsSecurity -status` reports enabled, and you are in the group the taskport rule names (`_developer` by default).
- **`rustup`, `rust-toolchain`, `nightly-rustfmt`, `cargo-nextest`, `just`, `jq`, `cargo-public-api`:** what `just setup` installs, including the channel and components in `rust-toolchain.toml`. `jq` is needed by `just test-scripts` and `just check`. `cargo-public-api` must be the version that generated the checked-in `public-api*.txt` snapshots; a missing or mismatched one fails. Nothing is downloaded or built.

It exits 1 if any check fails (warnings and skips do not count) and also prints the macOS version and architecture. `just doctor --json` prints `{"checks":[{"detail","fix","id","status"}],"ok","schema","system":{"arch","os"}}` with sorted keys (`fix` is `null` when there is nothing to run). `--skip <id>` leaves a check out. The `integration-macos` CI job runs it as its "Debugging permission status" step.

### "task_for_pid was denied"

- **The test binary is not signed.** Run tests through `just test-integration` so the Cargo runner signs them.
- **It is signed but still denied.** Developer Mode must be enabled. Check with:
  ```sh
  DevToolsSecurity -status
  ```

### "Session::launch did not return within 5s"

macOS is waiting for you to approve a "Developer Tools Access" dialog. In a desktop session, approve it once. On a machine with nobody at the screen (such as CI), the dialog cannot be answered; the `integration-macos` job in `.github/workflows/rust.yml` shows the setup step that removes it. The harness kills the half-launched fixture either way.

### Environment switches

These are for diagnostics and for testing the harness's own failure paths:

- `FERROS_TEST_UNSIGNED=1` runs without the debugger entitlement, to exercise the permission-failure path.
- `FERROS_RUNNER_SKIP=1` runs the Cargo artifact unchanged, with no signature check. `just test` sets it, since unit tests need no entitlement; it saves about 30 ms per test process. `just test` also replaces the runner script with `/usr/bin/env` (`CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER`), which saves starting a shell per test.
- `FERROS_TEST_FORCE_FAIL=1` makes the harness fail on purpose while a fixture is running, to check that it cleans up.

### How the runner caches signatures

When the runner needs to change a signature, it runs a cached copy kept next to the Cargo artifact. A `.stamp` file there records the identity of the file the copy was made from, so nextest's one-process-per-test runs skip re-checking signatures until the executable or the entitlements file changes. `cargo clean` removes these copies. To sign an artifact you want to run directly, use `just sign-debugger`.

<a id="log-capture"></a>
### Collecting macOS logs with `just log-capture`

After an integration run, `just log-capture` collects what macOS logged about it:

- unified-log entries from `taskgated`, `taskgated-helper`, `authd`, `SecurityAgent` and `amfid`, the processes behind task_for_pid and code-signing decisions;
- crash reports (`.ips`) for `ferros` and `ferros-*` processes, fixtures included.

The time window runs from the start of the last `just test-integration` (which writes the epoch time to `target/test-integration.start`) until now, so nothing from before the run is included. The output replaces the previous one in `target/log-capture/`:

- `log.txt`: one line per entry, oldest first;
- `<process>.json`: entries per process;
- `crash-reports/`;
- `capture.txt`: the window, log source, counts and any errors.

The `integration-macos` CI job uploads it as the `integration-log-capture` artifact whether the tests pass or fail.

More options:

- **Any window:** `tools/ferros-dev/run.sh log-capture --since <time> [--until <time>] --out <dir>`, where `<time>` is epoch seconds (`date +%s`) or ISO-8601 with a zone (`2026-12-05T20:40:00Z`).
- **Log source:** OSLogStore at system scope. Reading other processes' entries needs an administrator account (CI runners and most developer Macs have one; no sudo) or root. When logd refuses the store, the tool says why and falls back to `log show` over the same window. `--source store` or `--source log-show` forces one. Current-process scope is not a fallback, because it only holds the tool's own entries. If both are refused (for example from a sandboxed process), it still copies crash reports and exits 1.
- **Crash reports** come from `~/Library/Logs/DiagnosticReports` and, when readable (members of `_analyticsusers`, which includes administrators), `/Library/Logs/DiagnosticReports`. A report is chosen by its file name or its first (header) line and its modification time. ReportCrash writes a report a second or two after the crash, so run `just log-capture` after the run has finished, not during it.

<a id="signing-a-binary"></a>
### Signing a binary by hand

[Signing and permissions](./docs/guide/signing.md) is the full guide to signing (`just install`, `just sign-debugger`, and raw `codesign`). The short version:

```sh
just sign-debugger target/debug/ferros
# raw: codesign --entitlements crates/ferros-macos/ferros.entitlements --force --sign - <binary>
```

### Leaked fixtures

After an interrupted run, `pgrep -fl ferros-fixture-` lists leftover fixture processes, including other worktrees' fixtures. `just kill-fixtures` kills only this worktree's. Do not use `pkill -f ferros-fixture-`.
