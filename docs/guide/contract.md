---
title: What v0.1 promises
description: What Ferros v0.1 promises for Rust programs on Apple Silicon, what it does not, and the test that could prove each promise false.
---

This page says what you can rely on in Ferros v0.1. Each promise names tests or checks in the [Ferros repository](https://github.com/JamalLyons/ferros) that could prove it false. Passing them is evidence, not proof. Where a promise has a hole we know of, the hole is written under it. Everything v0.1 leaves out is in [Known issues](/docs/known-issues/).

## Two terms

**Any Rust program** means any program that `cargo run` or `cargo test` can start on an Apple Silicon Mac, that

- was built by a stable rustc from about the last year (1.92 or newer),
- has debug information in a form Ferros reads (Cargo's default `dev` profile does), and
- macOS lets a debugger control.

It also covers a Rust library built that way and loaded by another program. It does not cover doctests or the other cases in [Known issues](/docs/known-issues/#programs-and-builds-ferros-cannot-debug).

**Correct** means that Ferros shows what the debug information and the program's memory say, or says that it cannot and why. It cannot be better than those two. If the compiler's debug information is wrong, Ferros shows the wrong thing. A variable that was moved or dropped still shows what is left in its old memory.

## Running the checks

A test named `area::name` runs on an Apple Silicon Mac with a clone of the repository ([CONTRIBUTING.md](https://github.com/JamalLyons/ferros/blob/trunk/CONTRIBUTING.md)):

```sh
just test-integration 'test(=area::name)'
```

The `area` is the file or directory (such as `lifecycle/`) of that name in [`crates/ferros-tests/tests/native/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-tests/tests/native).

## The promises

### 1. Standard library values print as Rust values

In a dev build from Rust 1.92 to 1.101, the newest release Ferros was verified with, the standard library types in [Inspecting values](/docs/values/#how-values-are-formatted) print as values, not as their internal fields.

Hole: behind a trait object, some of them print as two addresses instead, such as the text of a `Box<dyn Error>` made from a string ([Trait objects](/docs/values/#trait-objects)).

Checked by `values_std::print_shows_standard_library_values` and `values_release::std_values_follow_the_debuggee_release`. The other types on that list are covered by the other `values_*` areas and `async_futures`; `just test-integration 'test(/^(values|async_futures)/)'` runs them all. For other compilers, `just test-values oldest`, `just test-values middle` and `just test-values stable` run the value tests on programs built by each.

### 2. A newer compiler is announced, and Ferros does not guess

For a program built by a Rust release newer than the last verified one, Ferros says so once. A value it cannot decode is an error or its raw fields.

Hole: a newer standard library could change a layout in a way Ferros cannot detect. That is why it tells you.

Checked by `values::unverified_compiler_is_announced`, `values_dyn::a_type_of_another_crate_version_is_not_taken` for a trait object whose type only another version of its crate describes, and `values::pretty::shared::tests::an_unknown_shared_layout_says_so_and_has_no_length` in `ferros-core` (`just test`) for a layout Ferros does not know. `values_release::query_needs_a_layout_the_printers_know` checks the same for a compiler older than 1.92, only when run as `just test-values older`.

### 3. Ferros never ends a program it only attached to, unless you tell it to

Quitting, ending Ferros with `SIGTERM` or `SIGHUP`, and closing its terminal all leave an attached program running ([Ending the session](/docs/processes/#ending-the-session)).

Holes: `SIGKILL` (`kill -9`) of Ferros ends the program, and its forked children can die at an old breakpoint. So can [a few children](/docs/processes/#child-processes) after any other end of the session, such as one that changed to another user. The program's own `exec` of a program [macOS protects](/docs/processes/#programs-that-call-exec) ends it too.

Checked by `lifecycle::termination::attached_program_survives_sigterm_and_sighup_in_the_repl` (and its siblings for the other front ends), `lifecycle::termination::attached_program_survives_a_closed_terminal_in_the_repl` and `lifecycle::attached_drop::controller_drop_releases_a_running_attached_target`. For its children: `lifecycle::termination::forked_children_survive_sigterm_and_sighup` and `child_processes::children_run_on_after_a_detach`.

### 4. `ferros run` and `ferros test` start your program as Cargo does

The program gets what `cargo run` or `cargo test` would give it: the same build, working directory, environment and library path ([Command reference](/docs/cli/#subcommands)).

What differs: the program's input depends on the front end ([The program's input and output](/docs/processes/#the-programs-input-and-output)), a test binary also gets `--nocapture`, a filter can start [each test binary](/docs/cli/#which-test-binary-has-the-test) without the debugger first to list its tests, doctests are not debugged, arguments must be UTF-8, and a project that sets its own Cargo runner is refused.

Checked by `cargo_targets::run_sets_what_cargo_sets_and_ferros_flags_win`, `cargo_targets::workspace_test_reads_its_package_directory` and `cargo_targets::program_linking_a_dylib_starts`.

### 5. Debugging does not change what your program does

Child processes, `fork` and `exec` work as without a debugger, also for a child that outlives the program or the session. The signals that programs get all the time (`SIGCHLD`, `SIGURG` and `SIGWINCH`) do not stop it. Other signals stop it, and `continue` passes them on ([Signals](/docs/processes/#signals)).

Holes, where the program's result can differ:

- `SIGINT` and `SIGTSTP` are **not** passed on by `continue`, so the program's handler does not run. `handle SIGINT pass` delivers it.
- A crash stops in Ferros, and the program's own `SIGSEGV`, `SIGBUS`, `SIGILL` or `SIGFPE` handler does not run for it. Nor does a `SIGTRAP` handler for a trap instruction of the program's own ([Crashes](/docs/processes/#crashes)).
- `exec` of a program macOS protects, such as `/bin/sh` or `/usr/bin/env`, ends the debugged program with signal 5. Without a debugger it would run on ([#1477](https://github.com/JamalLyons/ferros/issues/1477)).
- A forked child can die at an old breakpoint after `SIGKILL` of Ferros, or when Ferros cannot remove its breakpoints from it at the end of the session: it runs as another user, another debugger has it, or there are hundreds of children ([Child processes](/docs/processes/#child-processes)).
- Once, on a CI runner, an `exec` from a second thread ended in an error instead of a stop ([#1550](https://github.com/JamalLyons/ferros/issues/1550)).

Checked by `child_processes::a_crash_of_a_spawned_child_is_not_a_stop_of_the_parent`, `child_processes::children_run_on_after_the_program_has_exited`, `lifecycle::exec::breakpoints_resolve_again_in_the_new_program`, `lifecycle::passed_signals::child_exit_does_not_stop_the_debugger` and `lifecycle::passed_signals::passed_signals_reach_the_programs_handlers`. The `exec` hole has its own test, `lifecycle::exec::a_protected_program_ends_with_an_explanation`.

### 6. A `file:line` breakpoint is set, or waits for its library

In code that has line information, the breakpoint is set, or stays pending until the library that has the line loads. A path that fits two files is refused with both paths.

Holes: a library breakpoint fails with an error when the main program's file was deleted or replaced while it ran ([#1468](https://github.com/JamalLyons/ferros/issues/1468)). Two rare path cases are in [Known issues](/docs/known-issues/#breakpoints). A breakpoint that is set can still be missed after a `siglongjmp` ([#1542](https://github.com/JamalLyons/ferros/issues/1542)).

Checked by `source_breakpoints::line_in_an_inlined_function_names_that_function`, `source_breakpoints::stripped_host_stops_in_loaded_library`, `dlopen_breakpoints::pending_line_breakpoint_resolves_and_stops_on_dlopen` and `parent_paths::other_names_of_a_file_recorded_through_a_parent_directory`.

### 7. An optimized build shows a value or says it is unavailable

Ferros does not misread a variable that the optimizer moved into a register or removed. Variables that the program moved or dropped, and debug information that is itself wrong, are not covered.

Hole: a trait object marked `(type inferred from vtable methods)` can name another type, because the optimizer merged their functions ([Trait objects](/docs/values/#trait-objects)).

Checked by `generated_programs::no_variable_is_wrong_at_opt_level_1`, and the same test for levels `2`, `3` and `s`. `just generated-check` compares many more variables with their true values.

### 8. A large program reaches its first stop quickly

On an M4 Mac, a dev build of about 200 MB reaches its first stop within 15 seconds after a build, and within 5 seconds the next time.

Checked by `just corpus --only rust-analyzer`, which downloads and builds rust-analyzer, a 222 MB build, and prints both times. It applies no limit: compare them yourself, on an idle M4. Measured on 2026-12-30: 10.4 s and 3.9 s.

### 9. JSON contract v1 only grows, and signals have names

A message in `--json` and `ferros rpc` keeps its fields and their meaning within version 1. New fields and values can appear, and clients are told [how to handle them](/docs/cli/#what-may-change-in-version-1). Requests are not open in the same way: Ferros may refuse a field it does not know. Signals are reported with their names as well as their numbers.

Checked by the tests of the wire form of every message (`just test-crate ferros-protocol`), and `cli_json::a_crash_names_its_signal_address_and_stack_overflow`.

### 10. When Ferros cannot show something as it is, it says so

Ferros warns at a stop when the source file changed after the build, and `locals` says when a crate was built without variable information. In a build with `debug = "line-tables-only"`, it completes short function names from the linker's symbols.

This promise is only partly kept. Ferros does **not** say why, or does not warn at all, in these cases:

- a trait object that prints as addresses gives no reason ([#1551](https://github.com/JamalLyons/ferros/issues/1551)),
- a function name that stays short gives no reason, and a breakpoint on the full name stays pending as if the name were wrong ([#1552](https://github.com/JamalLyons/ferros/issues/1552)),
- `globals` answers `No statics.` in a build that records none ([#1508](https://github.com/JamalLyons/ferros/issues/1508)),
- selecting a caller's frame in an edited file gives no warning ([#1506](https://github.com/JamalLyons/ferros/issues/1506)),
- debug information that could not be read is skipped, and a breakpoint there stays pending without saying so ([#1446](https://github.com/JamalLyons/ferros/issues/1446)).

Checked by `cli_json::edited_source_is_marked_stale`, `values::line_tables_only_build_explains_missing_locals` and `symbols::line_tables_only_function_names_are_qualified`.

### 11. Logs and cached debug information stay under a limit

A running session's log stays at or under 16 MiB. When a session starts, the oldest unused logs past 64 files or 128 MiB are removed. The debug information cache stays within 2 GiB, except for entries in use. Logs of running sessions are never removed, so many sessions at once can pass the total. Re-signed copies (`--resign`) and recorded traces (`FERROS_RECORD_TRACE`) have no limit; `ferros clean` removes the copies.

Checked by `logging::tests::prune_logs_removes_oldest_unused_files_past_count_and_byte_limits` and `logging::tests::running_session_log_stays_under_its_size_limit_and_stays_held` in `ferros-utils`, and `macho::debuginfo::tests::prune_cache_evicts_least_recently_used_and_keeps_held_and_fresh_entries` in `ferros-macos` (`just test`).

### 12. Shortened source paths, floats in registers, and older Tokio work

- A program built with Cargo's `trim-paths` shows its source ([Source files of a `trim-paths` build](/docs/object-files/#source-files-of-a-trim-paths-build)).
- An optimized build's `f32` and `f64` variables in registers are read, where the frame still has them ([Unavailable values](/docs/values/#unavailable-values)).
- Tasks are listed for Tokio 1.23 and newer ([Async debugging](/docs/async/#requirements-and-tokio-support)).

Checked by `source_breakpoints::trimmed_paths_show_source`, `values::float_locals_in_registers_are_read`, `async_tokio::older_task_list_layout_is_read` and `async_tokio::a_tokio_too_old_to_read_is_named`.

### 13. The contract and every exclusion are published

This page and [Known issues](/docs/known-issues/) are the whole list, as far as we know it. No test can show that a list is complete. If Ferros does something these pages do not allow, [report it](/docs/known-issues/#reporting-problems): that is a bug.

`just website-check` and the `ferros-lints` doc tests (`just check-boundary`) check that the pages are published and their links resolve.
