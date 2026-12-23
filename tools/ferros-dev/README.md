# ferros-dev

macOS developer tools for the ferros repository, as one Swift package: `ferros-dev <subcommand> [args]`.

Swift is used only where a shell script would have to scrape command-line output instead of calling an Apple framework directly. Examples: the process table (`libproc`), kqueue process events, the unified log (`OSLogStore`), code signatures and authorization rules (`Security`), per-process resource use (`proc_pid_rusage`), and the cargo runner's signing cache key (`CryptoKit` SHA-256). Everything else in the repository stays shell, cargo or `just`.

Full behaviour of each subcommand is in [CONTRIBUTING.md › Developer tools](../../CONTRIBUTING.md#developer-tools). This page is the map.

## Rules

- **System frameworks only.** Foundation, OSLog, Security and CryptoKit (plus the `Darwin` C module). No SwiftPM dependencies, so `swift build` needs no network.
- **macOS 13 or later only** (`Package.swift`). Linux CI never builds it. It lives outside `crates/`, so the `ferros-core` platform-boundary rules do not apply.
- **Compiled once, never run as a script.** [`run.sh`](run.sh) reuses a content-hashed release binary from the shared cache when `tools/ferros-dev` is clean, and builds in the worktree when those files have uncommitted edits. Then it execs the binary. With nothing changed it starts in a few milliseconds, which matters because the Claude Code `SessionEnd` hook runs `just kill-fixtures` (`.claude/settings.json`) and the Worktrunk `pre-remove` hook runs `reap` when a worktree is removed (`.config/wt.toml`).

## Running

Use the `just` recipes, which work from any directory in the repository, or call the script from the repository root:

```sh
tools/ferros-dev/run.sh help             # list subcommands
tools/ferros-dev/run.sh <subcommand> --help
```

`run.sh` finds the package from its own path, so an absolute path to it also works from elsewhere. The tool runs in the caller's working directory.

| Subcommand | Recipe | What it does |
|---|---|---|
| `storage` | `just storage` | Disk usage of every worktree and its `target/`. `clean` reclaims it (dry run unless `--apply`). See [Disk usage](../../CONTRIBUTING.md#disk-usage). |
| `reap` | `just kill-fixtures` | SIGKILLs fixture processes whose executable is under this worktree's `target/` (or `--prefix <dir>`). It reads the process table, so other worktrees' fixtures and paths with spaces are safe. `--dry-run` lists them without killing. |
| `reap --watch -- <cmd>` | `just test-integration`, `just test-values` (macOS) | Runs `<cmd>` and follows its process tree with kqueue. Any fixture it leaked is reported, killed, and makes the run exit 86. |
| `log-capture` | `just log-capture` | Unified-log entries (taskgated, authd, amfid, ...) and crash reports for the last integration run's time window. See [Troubleshooting](../../CONTRIBUTING.md#log-capture). |
| `doctor` | `just doctor` | Checks signing, the debugger entitlement, the `task_for_pid` authorization rule, Developer Tools access and toolchains, and prints a fix for each failure. See [Troubleshooting](../../CONTRIBUTING.md#doctor). |
| `oracle` | `just oracle` | Cross-checks ferros's backtrace and image UUIDs against lldb at every fixture `// BREAK:` marker. Cases are listed in [`oracle-cases.txt`](oracle-cases.txt). `--locals` also compares the stopped frame's arguments and locals against lldb (`SBFrame.GetVariables`), forgiving documented differences in its allowlist. |
| `bench` | `just bench` | Peak memory, CPU and wall time of ferros on fixed fixture scenarios, compared with [`baselines/bench.json`](baselines/bench.json) (notes in [`baselines/README.md`](baselines/README.md)). |
| `bench-agents` | `just bench-agents` | Wall time, CPU, peak processes, load, swap and test failures of N temporary worktrees running `just test` and `just test-integration` at once. See [`bench-agents`](../../CONTRIBUTING.md#bench-agents). |
| `test-times` | `just test-times` | Per-test CPU time (descendants included) and waiting time of `just test` and `just test-integration`, as top lists. It passes itself to nextest as the Cargo target runner. See [`test-times`](../../CONTRIBUTING.md#test-times). |
| `jobserver` | most build and test recipes, through [`scripts/permits.sh`](../../scripts/permits.sh) | One pool of compile permits for all worktrees: a FIFO that every cargo uses as its make jobserver (`CARGO_MAKEFLAGS`), kept open and topped up by a background holder that `ensure` starts. The files are in `jobserver-v1/` in the cache directory `run.sh` uses; the header of [`Jobserver.swift`](Sources/ferros-dev/Commands/Jobserver.swift) describes them. See [Compile permits](../../CONTRIBUTING.md#compile-permits). |
| `signed-ferros` | `just test-integration`, `just test-values` (as `FERROS_BIN`); used by `oracle` and `bench` | Runs `cargo build -p ferros` (enabling the `test-util` engine features on debug builds to reuse compiled engine crates; `--release` keeps default features) and prints the path of a copy, `<exe>-signed`, signed with the debugger entitlement. It re-signs only when the size or modification time of the binary or the entitlements file changed (key in `<exe>-signed.key`). |
| `runner` | none: Cargo runs it through [`scripts/cargo-test-runner.sh`](../../scripts/cargo-test-runner.sh) (`.cargo/config.toml`) | The Cargo target runner. Ad-hoc signs each executable Cargo runs with the debugger entitlement in a per-executable cache (`<exe dir>/.ferros-runner/<exe>/`) and execs it. `FERROS_TEST_UNSIGNED=1` runs without the entitlement; `FERROS_RUNNER_SKIP=1` execs directly. The shell script runs the built binary only when `.build/release/ferros-dev` exists and is newer than every file under `Sources/` and `Package.swift`; otherwise it falls back to its own shell implementation. `run.sh` copies a cache hit into that path and touches it so a new worktree still hits this runner path. |

Every subcommand exits 0 on success and 2 on a usage error. The other statuses:
- `doctor` exits 1 when a check fails.
- `log-capture` exits 1 when reading the log or copying a report failed.
- `oracle` exits 1 on a difference and 2 on a setup error.
- `signed-ferros` exits 1 when the build or signing failed.
- `runner` exits with the executable's status, or 126/127 when exec fails.
- `bench` exits 1 when a ferros run failed and 2 on a setup error. A regression is only a warning, so it still exits 0.
- `bench-agents` exits 1 when a phase failed for a reason other than a failed nextest test (a build error, a failed doctest, a leaked fixture) and 128 + signal when interrupted. Failed nextest tests are results, so it still exits 0.
- `test-times` exits 1 when a suite failed for a reason other than a failed test, or when no test ran.
- `jobserver` exits 1 when the pool could not be set up; `scripts/permits.sh` then runs its command without it.
- `storage clean` exits 1 when the clean hit errors.
- `reap --watch` exits 86 on a leaked fixture and 70 when it could not follow the command.

Each subcommand's `--help`, and CONTRIBUTING.md, are the reference for these.

## Layout

```
Package.swift                 targets: FerrosDevKit, ferros-dev, ferros-devTests
run.sh                        build-if-stale, then exec
Sources/FerrosDevKit/         shared helpers: Shell (process running), Term (color, tables),
                              Worktrees (git worktree discovery), Router
Sources/ferros-dev/main.swift the subcommand table, one line per subcommand
Sources/ferros-dev/Commands/  the subcommands: Storage, Reap, Watch (`reap --watch`), LogCapture,
                              Doctor, Oracle, OracleCases, Bench, BenchAgents, TestTimes, Jobserver,
                              SignedFerros, Runner;
                              Fixtures is shared fixture lookup
Sources/ferros-dev/Storage/   storage's Scan, Cache, Sweep, Trash and Worktrees
Tests/ferros-devTests/        XCTest: StorageTests, ReapTests, ReapSystemTests, WatchTests,
                              LogCaptureTests, DoctorTests, OracleTests, BenchTests,
                              BenchAgentsTests, TestTimesTests, JobserverTests, FixturesTests, RunnerTests (TestExecutables: shared helpers);
                              kit: RouterTests, ShellTests
Tests/OracleSamples/          captured ferros and lldb output for the oracle parser tests
oracle-cases.txt              oracle's case table: one line per fixture marker
baselines/                    bench's checked-in baseline and machine notes
```

## Adding a subcommand

1. Create `Sources/ferros-dev/Commands/<Name>.swift` with an `extension Commands { static let <name> = Command(name:summary:run:) }` and an `enum <Name>` namespace holding its parser and `main`. Keep parsing and decisions in pure functions so tests need no system state.
2. Add one line to `Commands.all` in `Sources/ferros-dev/main.swift`.
3. Add `Tests/ferros-devTests/<Name>Tests.swift`.
4. If people run it, add a `[positional-arguments]` recipe (`<name> *ARGS:` running `sh tools/ferros-dev/run.sh <name> "$@"`; without that attribute `"$@"` is empty), and document it in CONTRIBUTING.md and in the table above.

## Testing

```sh
just test-tools    # swift test --package-path tools/ferros-dev
```

CI runs this in the `tools-macos` job of `.github/workflows/rust.yml` whenever `tools/**` changes. On macOS, `just check` runs them as its `test-tools` step.
