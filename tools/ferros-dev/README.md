# ferros-dev

macOS developer tools for the ferros repository, as one Swift package: `ferros-dev <subcommand> [args]`.

Swift is used only where a shell script would have to scrape command-line output instead of calling an Apple framework directly. Examples: the process table (`libproc`), kqueue process events, the unified log (`OSLogStore`), code signatures and authorization rules (`Security`), and per-process resource use (`proc_pid_rusage`). Everything else in the repository stays shell, cargo or `just`.

Full behaviour of each subcommand is in [CONTRIBUTING.md › Developer tools](../../CONTRIBUTING.md#developer-tools). This page is the map.

## Rules

- **System frameworks only.** Foundation, OSLog and Security. No SwiftPM dependencies, so `swift build` needs no network.
- **macOS only.** Linux CI never builds it. It lives outside `crates/`, so the `ferros-core` platform-boundary rules do not apply.
- **Compiled once, never run as a script.** [`run.sh`](run.sh) builds the release binary only when it is missing, or when a file or directory under `Sources/` or `Package.swift` is newer than it. Then it execs the binary. With nothing changed it starts in a few milliseconds, which matters because hooks (SessionEnd, Worktrunk pre-remove) call it on every exit.

## Running

Use the `just` recipes, or call it directly from any directory:

```sh
tools/ferros-dev/run.sh help             # list subcommands
tools/ferros-dev/run.sh <subcommand> --help
```

| Subcommand | Recipe | What it does |
|---|---|---|
| `storage` | `just storage` | Disk usage of every worktree and its `target/`. `clean` reclaims it (dry run unless `--apply`). See [Disk usage](../../CONTRIBUTING.md#disk-usage). |
| `reap` | `just kill-fixtures` | SIGKILLs fixture processes whose executable is under this worktree's `target/` (or `--prefix <dir>`). It reads the process table, so other worktrees' fixtures and paths with spaces are safe. `--dry-run` lists them without killing. |
| `reap --watch -- <cmd>` | `just test-integration`, `just test-values` | Runs `<cmd>` and follows its process tree with kqueue. Any fixture it leaked is reported, killed, and makes the run exit 86. |
| `log-capture` | `just log-capture` | Unified-log entries (taskgated, authd, amfid, ...) and crash reports for the last integration run's time window. See [Troubleshooting](../../CONTRIBUTING.md#log-capture). |
| `doctor` | `just doctor` | Checks signing, the debugger entitlement, the `task_for_pid` authorization rule, Developer Tools access and toolchains, and prints a fix for each failure. See [Troubleshooting](../../CONTRIBUTING.md#doctor). |
| `oracle` | `just oracle` | Cross-checks ferros's backtrace and image UUIDs against lldb at every fixture `// BREAK:` marker. Cases are listed in [`oracle-cases.txt`](oracle-cases.txt). |
| `bench` | `just bench` | Peak memory, CPU and wall time of ferros on fixed fixture scenarios, compared with [`baselines/bench.json`](baselines/bench.json) (notes in [`baselines/README.md`](baselines/README.md)). |

Every subcommand exits 2 on a usage error and documents its other exit statuses in `--help`. For example, `doctor` exits 1 when a check fails, `oracle` exits 1 on a difference, and `reap --watch` exits 86 on a leaked fixture.

## Layout

```
Package.swift                 targets: FerrosDevKit, ferros-dev, ferros-devTests
run.sh                        build-if-stale, then exec
Sources/FerrosDevKit/         shared helpers: Shell (process running), Term (color, tables),
                              Worktrees (git worktree discovery), Router
Sources/ferros-dev/main.swift the subcommand table, one line per subcommand
Sources/ferros-dev/Commands/  one file per subcommand (Reap, Watch, LogCapture, Doctor,
                              Oracle + OracleCases, Bench), Fixtures (shared fixture lookup)
Sources/ferros-dev/Storage/   the storage subcommand's scanner, cache and cleaner
Tests/ferros-devTests/        XCTest, one <Name>Tests.swift per subcommand
Tests/OracleSamples/          captured ferros and lldb output for the oracle parser tests
oracle-cases.txt              oracle's case table: one line per fixture marker
baselines/                    bench's checked-in baseline and machine notes
```

## Adding a subcommand

1. Create `Sources/ferros-dev/Commands/<Name>.swift` with an `extension Commands { static let <name> = Command(name:summary:run:) }` and an `enum <Name>` namespace holding its parser and `main`. Keep parsing and decisions in pure functions so tests need no system state.
2. Add one line to `Commands.all` in `Sources/ferros-dev/main.swift`.
3. Add `Tests/ferros-devTests/<Name>Tests.swift`.
4. If people run it, add a `just` recipe that calls `sh tools/ferros-dev/run.sh <name> "$@"`, and document it in CONTRIBUTING.md and in the table above.

## Testing

```sh
just test-tools    # swift test --package-path tools/ferros-dev
```

CI runs this in the `tools-macos` job of `.github/workflows/rust.yml` whenever `tools/**` changes. `just check` does not build or test this package; run `just test-tools` when you change it.
