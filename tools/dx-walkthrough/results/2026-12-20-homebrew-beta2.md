# Clean-Mac Homebrew smoke check on `0.1.0-beta.2` (epic #1174 C4, issue #1178)

- Date: 2026-12-20
- Release verified: `0.1.0-beta.2` (`accc3fbf126b2ca5402723ce45224fb96c550549`) from `jamallyons/tap/ferros`
- Environment: fresh `tart` VM cloned from `ghcr.io/cirruslabs/macos-tahoe-vanilla:latest` (macOS 26.6.2, build `25G83`, Apple Silicon `arm64`, user `admin`).
- Starting state: no Xcode Command Line Tools, Developer Mode disabled, no Homebrew, no Rust, no `ferros`, and no `~/.ferros`, `~/.config/ferros`, or `~/.cache/ferros`.
- Bootstrapped with the official Homebrew installer (`Homebrew 7.0.21`), which also installed Xcode Command Line Tools `26.6`. The temporary VM was stopped and deleted after the run.

## Summary

| Check | Result | Notes |
|---|---|---|
| `brew install jamallyons/tap/ferros` | pass | Homebrew 7 prompted to trust `jamallyons/tap/ferros` and confirm install; built `ferros` and `ferros-mcp` `0.1.0-beta.2` in 2m 04s with `com.apple.security.cs.debugger` ad-hoc entitlement. |
| Homebrew caveats | pass | Leads with `ferros report`, notes `sudo DevToolsSecurity -enable`, lists `/opt/homebrew/opt/ferros/bin/ferros` (DAP), `/opt/homebrew/opt/ferros/bin/ferros-mcp` (MCP), and `ferros clean` / `ferros clean --include-config`. |
| `ferros --version` / `ferros-mcp --version` | pass | Printed `ferros 0.1.0-beta.2` and `ferros-mcp 0.1.0-beta.2`; `brew test jamallyons/tap/ferros` passed. |
| `ferros report` (initial, clean Mac over SSH) | pass | Reported real commit `accc3fbf126b2ca5402723ce45224fb96c550549`, `install path: pass /opt/homebrew/bin/ferros (Homebrew)`, `developer tools: fail` with `fix: sudo DevToolsSecurity -enable`, and `taskport rule: warn (no graphic session to approve dialog)` with headless fix; concise issue URL `https://github.com/JamalLyons/ferros/issues/new`. |
| `ferros report` (after applying printed fixes) | pass | Every check under `checks:` reported `pass` (`signature`, `debugger entitlement`, `developer tools`, `taskport rule`, `SIP`, `install path`). |
| `ferros report --target target/debug/hello` | pass | Reported `exists: yes`, `executable: yes`, `hardened runtime: no`, `debug info: debug map (no dSYM)`, `signature: valid (ad-hoc)`, `architecture: arm64`. |
| `ferros clean --dry-run` | pass | Printed `Nothing to clean.` before running sessions, and listed `~/.ferros`, `~/.cache/ferros/debuginfo`, and `~/.ferros_history` (138.2 KiB, 3 items) after sessions. |
| `cargo new hello && cargo build` (`--no-tui`, batch and interactive) | pass | Stopped cleanly at `hello::main at /Users/admin/hello/src/main.rs:2` (`println!("Hello, world!");`), printed full 8-frame backtrace, killed child on `quit`, exit 0, no leaked `hello` process. |
| `cargo new hello && cargo build` (default TUI) | pass | Opened TUI cleanly in a 120×34 PTY with `_dyld_start` entry onboarding banner (`stopped at program entry, before main · :break main then c, or o to …`), no stray stderr output; `:break main` + `c` stopped at `hello::main` (`src/main.rs:2`); `q` exited 0 with no leaked process. |
| Error paths & no `just sign-debugger` leaks | pass | Headless `task_for_pid` error before taskport fix, `ferros launch /nonexistent/binary`, and `ferros attach 999999` all printed actionable remedies with zero `just sign-debugger` or `--resign` leaks and no missing-command errors. |
| `ferros clean` + `brew uninstall ferros` + `brew untap jamallyons/tap` | pass | `ferros clean` removed logs, debuginfo cache, and command history while preserving `~/.config/ferros/config.toml`; uninstall and untap removed both `ferros` and `ferros-mcp` from `PATH`. |

## Key transcripts

### Homebrew install caveats and versions

```text
🍺  /opt/homebrew/Cellar/ferros/0.1.0-beta.2: 10 files, 13MB, built in 2 minutes 4 seconds
==> Caveats
==> ferros
Run this first to check that ferros can debug other processes:
  ferros report
Every line under `checks:` should say `pass`. If one fails, run the `fix:`
command it prints (on a new Mac, Developer Mode is off until you run
`sudo DevToolsSecurity -enable`), then run `ferros report` again.
Editors need the absolute path to the binary for DAP:
  /opt/homebrew/opt/ferros/bin/ferros
MCP clients (coding agents) start the MCP server by its absolute path:
  /opt/homebrew/opt/ferros/bin/ferros-mcp
To remove logs, caches, and saved session state before uninstalling:
  ferros clean                  # keeps ~/.config/ferros/config.toml
  ferros clean --include-config # also removes config.toml

$ ferros --version
ferros 0.1.0-beta.2
$ ferros-mcp --version
ferros-mcp 0.1.0-beta.2
```

### `ferros report` after applying the printed fixes

```text
ferros report
  ferros: 0.1.0-beta.2 (commit accc3fbf126b2ca5402723ce45224fb96c550549, release)
  system: macOS 26.6.2 (25G83), aarch64, Apple M4 (Virtual), Rosetta: no, 4 CPUs, 8192 MiB
  tools:  Command Line Tools 26.6.0.0.1781586589, rustc 1.100.1, cargo 1.100.1
  checks:
    signature             pass     ad hoc
    debugger entitlement  pass     has com.apple.security.cs.debugger
    developer tools       pass     Developer mode is currently enabled.
    taskport rule         pass     allow (task_for_pid never asks)
    SIP                   pass     enabled
    install path          pass     /opt/homebrew/bin/ferros (Homebrew)
  logs:   ~/.ferros

To file an issue, paste the output above at: https://github.com/JamalLyons/ferros/issues/new
```

### Fresh `cargo new hello` session (`--no-tui`)

```text
$ ferros launch --no-tui -c 'break main' -c continue -c bt -c quit target/debug/hello
launched process 6717
(ferros) break main
breakpoint 1 at 0x100904998: hello::main at /Users/admin/hello/src/main.rs:2
(ferros) continue
stopped: breakpoint 1 at 0x100904998 (thread 8707)
  hello::main at /Users/admin/hello/src/main.rs:2
  2      println!("Hello, world!");
(ferros) bt
#0 0x0000000100904998 * in hello::main at /Users/admin/hello/src/main.rs:2
#1 0x000000010090491c in <fn() as core::ops::function::FnOnce<()>>::call_once at /opt/homebrew/Cellar/rust/1.100.1/lib/rustlib/src/rust/library/core/src/ops/function.rs:250
#2 0x0000000100904984 in std::sys::backtrace::__rust_begin_short_backtrace::<fn(), ()> at /opt/homebrew/Cellar/rust/1.100.1/lib/rustlib/src/rust/library/std/src/sys/backtrace.rs:166
#3 0x0000000100904a60 in std::rt::lang_start::<()>::{closure#0} at /opt/homebrew/Cellar/rust/1.100.1/lib/rustlib/src/rust/library/std/src/rt.rs:206
#4 0x000000010091c960 in std::rt::lang_start_internal
#5 0x0000000100904a38 in std::rt::lang_start::<()> at /opt/homebrew/Cellar/rust/1.100.1/lib/rustlib/src/rust/library/std/src/rt.rs:205
#6 0x00000001009049dc in main
#7 0x000000018f0c04e4 in start
(ferros) quit
killed process 6717
```

### `ferros clean --dry-run` and `ferros clean`

```text
$ ferros clean --dry-run
Would remove logs: ~/.ferros (5.9 KiB)
Would remove debuginfo cache: ~/.cache/ferros/debuginfo (133.3 KiB)
Would remove command history: ~/.ferros_history (43 B)
Would free 139.3 KiB (3 items).
Kept config: ~/.config/ferros/config.toml (pass --include-config to remove it)
$ ferros clean
Removed logs: ~/.ferros (5.9 KiB)
Removed debuginfo cache: ~/.cache/ferros/debuginfo (133.3 KiB)
Removed command history: ~/.ferros_history (43 B)
Cleaned 139.3 KiB (3 items).
Kept config: ~/.config/ferros/config.toml (pass --include-config to remove it)
```
