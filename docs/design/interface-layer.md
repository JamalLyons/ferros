# Ferros Interface Layer Design

- **Tracking epic:** [#362](https://github.com/JamalLyons/ferros/issues/362) (Phase 3 — session controller, JSON CLI layer, and DAP server)
- **Design issue:** [#448](https://github.com/JamalLyons/ferros/issues/448)
- **Date:** 2026-12-01

This document is the design and wire contract for Ferros Phase 3. It defines the shared session controller in `ferros-core`, the command/rendering split, JSON contract v1 (JSON-lines and JSON-RPC 2.0), the first Debug Adapter Protocol (DAP) scope for `ferros dap`, live breakpoint-edit behavior, debuggee stdio capture, and the Phase 3 boundaries.

---

## Owner Decisions (2026-12-01)

The following owner decisions from [#362](https://github.com/JamalLyons/ferros/issues/362) and [#41](https://github.com/JamalLyons/ferros/issues/41) bind all Phase 3 implementation tasks:

1. **Scope is 3A + 3B; TUI is a separate epic.** Phase 3 delivers one shared session controller, the scriptable JSON CLI/RPC layer (3A), and the DAP server (3B). The terminal UI is a later epic. That epic places it in `crates/ferros/src/tui/` inside the `ferros` binary and deletes the parked `crates/ferros-ui` crate rather than reviving it ([`docs/design/tui.md`](tui.md), accepted 2026-12-10).
2. **Hand-written DAP; `--json` mode coverage.** DAP protocol logic and `serde` structs are hand-written in `ferros-protocol`, with no external `dap` crate dependency. `--json` covers `--batch` / `--command` output, an interactive JSON-lines mode, and a JSON-RPC stdio loop.
3. **Plain OS-thread concurrency.** Concurrency uses plain `std::thread` + `std::sync::mpsc` (no async runtime). `Session` stays pinned to one dedicated OS thread per the `Backend` single-thread contract.
4. **Breakpoint edits while running.** Editing breakpoints while the target runs uses auto-interrupt, apply, and resume by default. Any concurrent real stop or process exit that arrives during the internal interrupt is kept and reported without resuming, and a target the user paused stays paused.
5. **Target stdio capture.** Debuggee stdout and stderr are captured and forwarded as structured output events (sent as DAP Debug Console `output` events by default) so machine-readable `ferros` stdout is never corrupted.
6. **Controller lives in `ferros-core`.** The session controller resides in `ferros-core` so the CLI, JSON/RPC, DAP, and the later TUI epic reuse the same state machine and policy.
7. **`ferros-protocol` schemas wait on the owner walkthrough.** Populating `ferros-protocol` ([#454](https://github.com/JamalLyons/ferros/issues/454)) is gated on findings from the owner walkthrough ([#40](https://github.com/JamalLyons/ferros/issues/40)) before wire schemas are frozen in code.

---

## Front-End Sequencing and Prior Art

### Delivery Order

1. **Shared controller and core prerequisites (`ferros-core`):** Move session orchestration into `crates/ferros-controller/src/` ([#451](https://github.com/JamalLyons/ferros/issues/451)), add live breakpoint edits ([#452](https://github.com/JamalLyons/ferros/issues/452)), add portable stdio capture readers ([#453](https://github.com/JamalLyons/ferros/issues/453)), and expose explicit-`ThreadId` stack/step helpers with a per-stop stack cache ([#449](https://github.com/JamalLyons/ferros/issues/449)) and lazy value trees ([#450](https://github.com/JamalLyons/ferros/issues/450)).
2. **Protocol schemas (`ferros-protocol`):** After [#40](https://github.com/JamalLyons/ferros/issues/40), implement JSON contract v1 types built from `StopEvent` and retire the unused `DebuggerEvent` / `StopReason` types in `ferros-core` ([#454](https://github.com/JamalLyons/ferros/issues/454)).
3. **JSON CLI and RPC (Phase 3A):** Separate REPL command execution from plain-text rendering ([#455](https://github.com/JamalLyons/ferros/issues/455)), add `--json` for `--batch` / `--command` ([#456](https://github.com/JamalLyons/ferros/issues/456)), then add interactive JSON-lines and the `ferros rpc` JSON-RPC 2.0 stdio loop ([#457](https://github.com/JamalLyons/ferros/issues/457)).
4. **DAP server (Phase 3B):** Add `ferros dap` with `Content-Length` framing, lifecycle, threads, and events ([#458](https://github.com/JamalLyons/ferros/issues/458)), then breakpoints and execution control ([#459](https://github.com/JamalLyons/ferros/issues/459)), then `stackTrace`, `scopes`, `variables`, and `evaluate` ([#460](https://github.com/JamalLyons/ferros/issues/460)).
5. **Terminal UI (separate follow-up epic):** Build it in `crates/ferros/src/tui/` on top of the stabilized controller, lazy value trees, and protocol types. The parked `crates/ferros-ui` crate is deleted, not revived ([`docs/design/tui.md`](tui.md)).

### Reasoning

- **Controller before front ends:** Today `crates/ferros/src/repl/mod.rs` (`Debugger` and `Ctx`) mixes target lifecycle, `at_entry`, signal-suppression policy, and the 50 ms `WAIT_SLICE` interrupt loop (`crates/ferros/src/repl/interrupt.rs`) with `dyn Write` terminal output. Extracting that policy into `ferros-core` guarantees identical stop, signal, and breakpoint behavior across REPL, JSON, DAP, and the future TUI.
- **JSON CLI/RPC before DAP:** Splitting command execution from text rendering immediately unlocks scripted testing, golden JSON verification, and AI/agent automation with a small command set. DAP builds on the same controller plus multi-thread stack/step APIs and lazy value-tree handles, so testing the core semantics in 3A catches protocol and lifecycle bugs early.
- **Hand-written DAP in `ferros-protocol`:** A hand-written `serde` layer avoids external `dap` crate churn and keeps all types aligned with `ferros-core` IDs (`ThreadId`, `LogicalBreakpointId`, `FrameId`) and ADR 0001 boundaries.
- **TUI after DAP:** Deferring the terminal UI prevents layout and terminal-event design from blocking agent and editor integration while guaranteeing the TUI shares the exact controller tested by JSON and DAP suites. It lives in `crates/ferros/src/tui/`.

### Prior Art

- **GDB/MI:** Separates synchronous command results (`^done` / `^error`) from asynchronous out-of-band notifications (`*stopped`, `=breakpoint-modified`, `~` console output). Ferros JSON contract v1 adopts this strict response/event/error separation without GDB's custom text syntax.
- **lldb-dap:** Ships as part of the debugger toolchain using `Content-Length` stdio framing, stop-scoped integer handles for frames/variables, and explicit `initialize` capability negotiation. `ferros dap` follows this pattern inside the signed `ferros` binary so macOS debugger entitlements apply automatically.
- **probe-rs DAP:** Implements hand-written `serde` DAP types in Rust over standard channels driving a synchronous core session thread. Ferros uses the same single-session-thread + `mpsc` pattern without pulling an async runtime into `ferros-core`.

---

## Controller Architecture

The session controller lives in the `ferros-controller` crate (`crates/ferros-controller/`; moved out of `ferros-core` by [#526](https://github.com/JamalLyons/ferros/issues/526), first built in [#451](https://github.com/JamalLyons/ferros/issues/451)) and stays OS-neutral and format-neutral per [ADR 0001](../adr/0001-object-file-boundary.md).

```text
  ┌─────────────────────────┐      mpsc requests       ┌──────────────────────────────┐
  │ Front end               │ ───────────────────────► │ Controller worker thread     │
  │ (REPL / JSON / RPC /    │                          │ (dedicated std::thread)      │
  │  DAP / future TUI)      │ ◄─────────────────────── │  owns Session + policy state │
  └─────────────────────────┘   replies + async events └──────────────┬───────────────┘
                                                                      │ &mut Session
  ┌─────────────────────────┐   mpsc output chunks     ┌──────────────▼───────────────┐
  │ Stdio reader threads    │ ───────────────────────► │ Backend (Send, not Sync)     │
  │ (portable io::Read)     │                          │ pinned to this OS thread     │
  └─────────────────────────┘                          └──────────────────────────────┘
```

### Single-Thread `Session` Ownership

- `Backend` is `Send` but not `Sync` (`crates/ferros-core/src/backend/mod.rs`); some OS APIs require every call from `launch`/`attach` onwards on the same OS thread. `BreakpointStore` (`crates/ferros-core/src/breakpoints/mod.rs`) is likewise `&mut self` without locks.
- The controller spawns one dedicated `std::thread` that takes ownership of `Session` and never shares `&mut Session` across threads.
- Front ends hold a cloneable/sendable controller handle backed by `std::sync::mpsc` channels.

### Controller-Owned Policy

Policy that previously lived in `crates/ferros/src/repl/mod.rs` moves into the controller so every front end gets identical semantics:

- **Target tracking & `at_entry`:** Stores whether the target was launched (`LaunchSpec`) or attached (`ProcessId`), enabling `run` to resume from entry or relaunch after exit while rejecting relaunch of an attached process.
- **Signal suppression:** Terminal signal numbers (`suppress_on_continue`, `background_io` from `crates/ferros/src/platform.rs`) are passed into the controller as plain integer slices (no OS `cfg` in `ferros-core`). Signals in `suppress_on_continue` are not forwarded when resuming; the controller resumes them with `Session::resume()`. All other held `StopEvent::Signal` stops resume with `Session::resume_with_signal()`, which forwards the held signal. A signal in the session's pass list (`Session::set_signal_pass`, whose default comes from `TargetRuntime::passed_signals`) is not a stop at all: the session delivers it and runs on, so no front end sees it.
- **Request/reply + event stream:** Every operation (lifecycle, stepping, breakpoints, threads, frames, registers, memory, images, locals/print/globals, value-tree expansion, `interrupt`) is a request sent to the worker thread, which executes it and replies on a per-request channel. State transitions and target output emit asynchronous events (`stopped`, `continued`, `exited`, `output`, `output_dropped`, `breakpoint`) on the controller's event stream.
- **One stop record per stop:** Every stop is reported once: either as the `stop` response of the request waiting on it, or as a `stopped` or `exited` event when no request waits on it. Which requests wait depends on the front end. In batch `--json` (`--batch` / `--command`), `run`, `continue`, `next`, `step`, `finish`, `stepi` and `kill` wait and answer with the `stop`, and no event repeats it. Interactive JSON-lines and `ferros rpc` answer the resuming commands at once with `status` (`state: "running"`) and deliver their stop as a `stopped` or `exited` event; only `interrupt` while running and `kill` (and `quit`) from a request with an id answer with the stop (section 3 under JSON contract v1 delivery). DAP `continue` likewise replies before the target stops, and its stop is an event.
- **Interruptible wait loop:** While `SessionState::Running`, the worker waits on `Session::wait(Some(slice))` in short slices (matching the 50 ms `WAIT_SLICE` in `crates/ferros/src/repl/interrupt.rs`) and drains pending requests between slices. An `interrupt` request (from Ctrl-C, JSON-RPC, DAP `pause`, or a live breakpoint edit) causes the worker to call `Session::interrupt()` and report the resulting stop.
- **Deadlines ([#1530](https://github.com/JamalLyons/ferros/issues/1530)):** `Request::ResumeWithDeadline` gives one run a time limit, and `Controller::run_until_stop_or_deadline` waits for how it ends (`RunOutcome`). The worker keeps the limit itself: its waits end at the limit at the latest, it takes a stop that is there by then first, and otherwise calls `Session::interrupt()` once. That interrupt's stop is published as `ControllerEvent::TimedOut` instead of `Stopped`, unless a caller's `interrupt` also asked for it. A program that does not stop within `ControllerOptions::deadline_stop_timeout` is published once as `TimedOutRunning` and goes on. A breakpoint edit's quiet resume keeps the limit; everything that ends the run drops it. Only library callers use it so far: no front end sets a limit, and JSON contract v1 has no form for these events.
- **Errors passed up with `?` ([#1531](https://github.com/JamalLyons/ferros/issues/1531)):** `Request::SetErrorCatch` sets `catch err` to `Off`, `Stop` or `Record`, and is applied as a breakpoint edit is: also without a process, and under an internal interrupt while the program runs. An `ErrorPropagated` stop has its error, with the reason when the value cannot be read, in `StopDetails::error`, and its position is that of the program's own frame, which is selected. `Request::ErrorChains` copies a page of what was recorded and `Request::ErrorCatchStatus` tells whether that is all: `truncated` once the recording has ended early, `untrapped` for places without a trap. Both are answered in any state and are kept after an exit, until the next recording or launch. At an `Exec` stop both are still of the old program, until the new one is resumed. `Request::OwnCodeOptimized` answers for the program as a whole, before it ends, since an error that is missing has no frame to ask about. It is `None` when the debug information does not tell. `ErrorCatchStatus::own_code` has the same answer after the exit, and tells a program without debug information of its own from one where it is unknown; `ErrorCatchStatus::recording` tells an empty recording from none, and from one whose program has not run. `ErrorCatchStatus::of_program` and `of_recording` are about the current program or the recorded one only, which differ at an `exec` stop ([#1534](https://github.com/JamalLyons/ferros/issues/1534)).
- **Shutdown on drop:** When the controller handle shuts down or its command channel closes, the worker releases the target cleanly—killing a launched process or restoring traps and detaching an attached process, matching `Debugger::finish` and `Session`'s drop contract.

### Retiring `DebuggerEvent`

`crates/ferros-core/src/events.rs` (`DebuggerEvent`, `DebuggerEventSender`, `DebuggerEventReceiver`, `event_channel`, `format_stop_reason`) and `StopReason` in `crates/ferros-core/src/types/process.rs` were unused by any backend. The parked TUI was their only caller, and that crate is deleted. `Session::wait` returning `StopEvent` (`crates/ferros-core/src/backend/types.rs`) is the live stop channel. Task [#454](https://github.com/JamalLyons/ferros/issues/454) removes those unused types; controller events and `ferros-protocol` replace them.

As implemented ([#454](https://github.com/JamalLyons/ferros/issues/454)): `events.rs` and `StopReason` are deleted, and `ferros-core` no longer exports them. `ferros-protocol` holds the contract v1 serde types below, with `From` conversions from `StopEvent`, `DebuggerError`, `LogicalBreakpoint`, `StackFrame`, the controller's `RenderedValue`, `Status` and `ControllerEvent`. `ControllerEvent::WaitFailed` has no event form; a front end reports it as an `error`.

---

## Breakpoint Edits While Running

`Session` breakpoint operations (`set_breakpoint`, `delete_breakpoint`, `enable_logical_breakpoint`, `disable_logical_breakpoint`) require `SessionState::Stopped` (or `NotStarted` / `Exited` for logical pending breakpoints). Front ends such as DAP (`setBreakpoints`) and JSON-RPC send breakpoint edits while the target is running.

Per **Owner Decision 4** ([#452](https://github.com/JamalLyons/ferros/issues/452)), the controller handles breakpoint mutations uniformly across all states:

1. **`NotStarted` or `Exited`:** Applied directly to `Session` (logical source/function breakpoints become pending; address breakpoints fail or follow `Session` rules).
2. **`Stopped` (including user-paused):** Applied directly to `Session`. The target **stays paused** and no resume is issued.
3. **`Running`:**
   1. The controller marks an internal interrupt as active and calls `Session::interrupt()`. An edit during a source step (`step over`, `step into`, `step out`) or an instruction step does not: the step is left to finish, and the edit is applied when that stop arrives, before it is published. A second interrupt is not issued while one is already outstanding.
   2. The controller waits for the next `StopEvent` via `Session::wait` (bounded; see the implementation note):
      - **Internal interrupt won (`StopEvent::Interrupted`):** The controller applies the breakpoint mutation and the contiguous run of queued edits at the front of the queue, emits a `breakpoint` event if sites changed, and immediately resumes with `Session::resume_with_signal()` when a non-suppressed signal is still held, or `Session::resume()` otherwise. Neither the internal `Interrupted` stop nor a synthetic `continued` event is emitted to front ends. The run stops at the first request that is not an edit.
      - **Concurrent real stop won (`Breakpoint`, `SingleStep`, `Signal`, `Fault`, `Other`):** The controller applies the breakpoint mutation while stopped (if applicable), reports the real `stopped` event to front ends, and **does not resume**. The real stop is never swallowed.
      - **Concurrent exit won (`Exited`, `Killed`):** The controller drains stdio, reports the terminal `exited` event, and replies to the breakpoint edit with the appropriate state/process-exited result or error. It **does not resume**.

As implemented ([#452](https://github.com/JamalLyons/ferros/issues/452)):

- `SetBreakpoint`, `DeleteBreakpoint`, `EnableBreakpoint`, and `DisableBreakpoint` apply in any state. While the target runs under a continue, the worker calls `Session::interrupt`, waits, applies the edit and the contiguous run of breakpoint edits at the front of the queue, then resumes. The run stops at the first request that is not an edit, which keeps arrival order: a later edit is not applied ahead of an earlier non-edit. Front ends see no `Stopped` for that internal `Interrupted` and no extra `Continued`. The request's response is the result.
- An edit during a source step or a single-instruction step does not interrupt. The worker holds the request and applies it when the step's stop arrives, before that stop is published. The step completes as a step. Interrupting would cancel the step, and the quiet resume is a continue, which would drop it and release suspended peers.
- A `Breakpoint`, `SingleStep`, `Signal`, `Fault`, or `Other` stop is published as `Stopped` after the edit, and the target stays stopped. `Exited` and `Killed` are published as `Exited` (stdio drained as for any exit) and nothing resumes. A source breakpoint set as the process exits stays pending; an address breakpoint fails with no process.
- An `interrupt` the user already requested, if that `Interrupted` stop is the one the edit observes, is published and not resumed. The edit does not call `Session::interrupt` again, and neither does a second `interrupt` request, while that stop is still outstanding. A backend that queues one stop per interrupt call would otherwise report a spurious `Stopped` after the next continue.
- If `Session::interrupt` fails while the target was running, the worker does a non-blocking wait. A terminal stop already waiting is published as an exit and the edit is applied as for an exit; otherwise the interrupt's error is returned. A non-terminal stop taken by that wait is published too, so the worker is not left running over a stopped session.
- The wait for the interrupt's stop is at most eight `ControllerOptions::wait_slice` intervals and at most three seconds. On that deadline the edit returns an error and the worker keeps its running wait, so a late stop is still published.
- The quiet resume is always `Session::resume_with_signal`. `Interrupted` holds no signal, so nothing is injected. Signals still held for a thread that stayed suspended are passed on; `Session::resume` would discard them. A signal the user already continued past, including one `suppress_on_continue` dropped, was consumed then and is not held.
- No separate controller `breakpoint` event is published: `ControllerEvent` has no such variant. The edit's response carries the updated breakpoint. The JSON and DAP `breakpoint` notifications are [#459](https://github.com/JamalLyons/ferros/issues/459).
- The plain REPL still blocks inside `continue` (`wait_for_stop`) until a published stop, so `break`, `delete`, `enable`, and `disable` run only while the program is stopped. Those commands already call the controller; a front end that sends the requests during a run gets the behavior above.

---

## Target Stdio Capture

In plain-text REPL mode, `LaunchSpec` defaults to `StdioSpec::Inherit` (`crates/ferros-core/src/backend/types.rs`) so debuggee output appears on the user's terminal (or pipe). In `--json`, `ferros rpc`, and `ferros dap` modes, `ferros`'s stdout is reserved strictly for framed protocol messages; raw debuggee bytes on stdout would corrupt framing.

Per **Owner Decision 5** ([#453](https://github.com/JamalLyons/ferros/issues/453)):

- **Platform pipe/PTY creation:** the platform layer (`crates/ferros/src/platform.rs` / `crates/ferros-macos`) creates OS capture endpoints for debuggee stdout and stderr and sets `LaunchSpec::stdout` and `LaunchSpec::stderr` to a `StdioSpec` naming them: `StdioSpec::Path(...)`, or `StdioSpec::Descriptor(n)`, an open descriptor whose meaning the platform backend defines ([#483](https://github.com/JamalLyons/ferros/issues/483)).
- **Portable reader threads in `ferros-core`:** The controller spawns reader threads over trait-object `Box<dyn std::io::Read + Send>` handles, decodes byte chunks with `String::from_utf8_lossy`, and forwards `Output` events (`stream: "stdout" | "stderr"`, `text`) onto the controller event channel.
- **Drain before exit:** When the debuggee exits (`StopEvent::Exited` or `StopEvent::Killed`), the controller closes/drains the stdio reader threads until EOF before emitting the terminal `exited` event. Output written right before process exit arrives ahead of `exited` unless it was dropped by the queue bound, in which case a drop marker sits where it was.
- **Plain REPL & attach behavior:** Default plain-text REPL keeps `StdioSpec::Inherit` so existing transcripts and `--terminal` are unchanged. When attaching to an already-running PID (`ferros attach`), existing file descriptors are not rebound; capture applies to launched targets (and `run` relaunches).

As implemented ([#453](https://github.com/JamalLyons/ferros/issues/453)):

- `ferros_controller`'s `stdio` module holds the portable half (since #526 the traits are in `ferros_core::backend`): the `StdioCapture` trait (the platform's per-launch endpoints: a `StdioSpec` for the program plus a `Box<dyn Read + Send>` for each stream), the reader threads, and `ControllerEvent::Output(Output { stream: OutputStream, text })`. `Controller::spawn_capturing` turns it on; `Controller::spawn` keeps `Inherit`. A UTF-8 character split between two reads is decoded whole.
- `ferros_macos::launch::PipeCapture` makes two anonymous pipes per launch, keeps every pipe end above descriptor 2, and passes each write end to `posix_spawn` as `StdioSpec::Descriptor` (a `dup2` file action, which clears close-on-exec on the target). The debugger holds the write ends until `posix_spawn` returns, so a reader cannot see end of file before the program opened its end. Launches set `POSIX_SPAWN_CLOEXEC_DEFAULT`, so a concurrent launch never inherits these pipes in the window before they are marked close-on-exec. `crates/ferros/src/platform.rs::stdio_capture` selects it.
- The drain waits at most `ControllerOptions::output_drain_timeout` (default `OUTPUT_DRAIN_TIMEOUT`, 1 s): a descendant that inherited the stream and outlives the program cannot hold back `exited`; its later output follows the exit.
- Before `stopped`, the worker settles each stream that has a `StreamProbe` (bounded by the same timeout): it waits until the stream holds no unread byte and no reader holds a chunk it has not published. The program is suspended, so this ends; with empty streams it returns at once. A reader marks itself busy (under a lock) from before each read until its event is sent, and reads only once the probe says a read will not block, so "not busy and nothing unread" means everything written before the stop is published. An incomplete UTF-8 character held between reads does not delay the stop; it follows with the bytes that complete it. `PipeCapture`'s probe is `ioctl(FIONREAD)` plus a blocking `poll` (no timeout) on a duplicate of the read descriptor; an idle stream does not wake. A stream without a probe (other platforms, in-memory tests) is not settled: bytes written just before a stop can arrive after it.
- `ferros launch --capture-output` is the CLI switch for plain-text mode; JSON (`--json`) and DAP modes turn capture on themselves. The plain REPL then prints both captured streams on ferros's stderr, so ferros's stdout carries only ferros's lines.
- **Bounded output queue ([#466](https://github.com/JamalLyons/ferros/issues/466)):** Queued `ControllerEvent::Output` memory is bounded by `ControllerOptions::max_queued_output_bytes` (default `DEFAULT_MAX_QUEUED_OUTPUT_BYTES`, 1 MiB — approximate total memory counting `OUTPUT_EVENT_OVERHEAD` per queued `Output` event plus its text bytes, not text alone). Consecutive chunks from the same stream are coalesced (up to 8 KiB, adding only text bytes), and when new output would exceed the bound, the oldest queued output is dropped and replaced in-place by `ControllerEvent::OutputDropped { bytes }` (merged with any adjacent marker) while `Controller::dropped_output_bytes()` tracks total dropped text bytes. In JSON contract v1, `ControllerEvent::OutputDropped` maps to the `"output_dropped"` event (`{ "bytes": u64 }`) rather than synthesizing an `"output"` event. Output before a stop or exit arrives before it unless dropped by the bound, in which case the drop marker sits where it was. Lifecycle events (`Continued`, `Stopped`, `Exited`, `WaitFailed`) and drop markers are never dropped or reordered.

---

## Command Set and JSON Response Mapping

The REPL command registry in `crates/ferros/src/repl/commands/mod.rs` defines **29 commands** across 11 modules. Task [#455](https://github.com/JamalLyons/ferros/issues/455) decouples command execution (returning `ferros-protocol` result payloads and typed errors) from text rendering in `crates/ferros/src/repl/output.rs`.

Every command in `COMMANDS`, its aliases, arguments, and JSON Contract v1 response `type`:

| Command | Aliases | Arguments | JSON Response `type` | Notes |
|---|---|---|---|---|
| `run` | `r` | *(none)* | `stop` or `launched` | At entry (`at_entry`), resumes and waits, returning `stop` (interactive JSON-lines and `ferros rpc`: answers `status` with `state: "running"` at once; the stop follows as a `stopped`/`exited` event). From `NotStarted` or `Exited`, relaunches stopped at entry and returns `launched` (with `pending_breakpoints`; rejects `attach` targets). Address breakpoints are deleted when the process ends; only file and function breakpoints carry over as pending. A stopped process that is not at entry returns `invalid_argument` ("the program has already started (use 'continue')"). |
| `continue` | `c` | `[--show <items>] [--delta] [--base <n>] [--view agent] [--full]` | `stop` | Resumes all threads (forwarding non-suppressed held signal) and waits for next stop. The `stop` result of this row and of `next`, `step`, `finish` and `stepi` is batch `--json`; interactive JSON-lines and `ferros rpc` answer `status` with `state: "running"` at once and deliver the stop as a `stopped` or `exited` event. `--show`, `--view` and `--full` (also on `next`, `step` and `finish`) add the [stop bundle](#stop-bundle-and-agent-view-1272) to that stop; `--delta`, `--base` and `--full` report [delta stops](#delta-stops-and-pinned-expressions-1275). |
| `interrupt` | — | *(none)* | `stop` or `status` | In JSON/RPC while running, interrupts and yields `stop` (a JSON-RPC notification gets no reply; its stop is a `stopped` event); when already stopped, returns `status` (plain REPL prints `the process is already stopped`). |
| `kill` | — | *(none)* | `stop` | Sends `SIGKILL` and returns the terminal `StopEvent` `Session::kill` returns: usually `reason: "killed"`, but an already-queued `exited` is returned unchanged. `BackendError::KillCleanup` returns `cleanup_failed`. |
| `status` | — | *(none)* | `status` | Reports `state` (`not_started` \| `stopped` \| `running` \| `exited`), `pid`, `ownership` (`launched` \| `attached`, `null` before a start), `selected_thread`, `at_entry` (a launch only; `false` after attach), and `last_stop`. Text output says `at entry` for a launch and `stopped by attach` for an attach before its first resume. |
| `detach` | — | `[--suspended]` | `quit` | Detaches the process, attached or launched, and ends the session (see [Cross-surface consistency](#cross-surface-consistency-669)). Without arguments the process keeps running (`action: "detached"`); with `--suspended` it is left job-control stopped, state `T`, until it gets `SIGCONT` (`action: "detached_suspended"`). The process must be stopped (`not_stopped` otherwise; `interrupt` first). `--suspended` on a program the CLI launched is refused with `invalid_argument` and the session goes on: it shares ferros's session, so its stopped group would be sent `SIGHUP` once ferros exits. JSON lines: `"args": "--suspended"`; `ferros rpc`: `"params": {"args": "--suspended"}` ([#534](https://github.com/JamalLyons/ferros/issues/534)). |
| `quit` | `q`, `exit` | *(none)* | `quit` | Releases the target (kills launched, detaches attached) and returns what that did; the session loop then ends, even when the release failed. |
| `next` | `n` | `[--show ...] [--delta] [--base <n>] [--view agent] [--full]` | `stop` | Source-line step over calls on the selected thread. Other threads run while a call runs to its return. |
| `step` | `s` | `[--show ...] [--delta] [--base <n>] [--view agent] [--full]` | `stop` | Source-line step into calls with line info; skips calls without line info. |
| `finish` | `fin` | `[--show ...] [--delta] [--base <n>] [--view agent] [--full]` | `stop` | Step out to caller of selected thread's current frame (including non-local exits). |
| `stepi` | `si` | *(none)* | `stop` | Execute one machine instruction on selected thread; other threads stay suspended. |
| `step-filter` | — | `[off \| std \| deps]` | `step_filter` | Shows or sets which callees `step` runs over: none, the standard library (default), or the standard library and dependencies. Returns `{ "step_filter": "off" \| "std" \| "deps" }`. `stepi` is never filtered. |
| `break` | `b` | `<file:line \| function \| *address>` | `breakpoint` | Accepts `file:line`, `file:line:column` (column ignored), function path, `*address`, or bare digit address. Returns the created `Breakpoint` (with resolved `sites` or `pending`). |
| `delete` | `d` | `<id>` | `breakpoint_deleted` | Removes logical breakpoint `<id>` and restores original bytes at its sites. |
| `enable` | — | `<id>` | `breakpoint_toggled` | Re-arms all sites of logical breakpoint `<id>`. |
| `disable` | — | `<id>` | `breakpoint_toggled` | Disarms all sites of logical breakpoint `<id>` while keeping it in the list. |
| `breakpoints` | `info-breakpoints` | *(none)* | `breakpoints_list` | Lists all `LogicalBreakpoint`s in ID order with `sites`, `enabled`, `hit_count`, and `pending`. |
| `pin` | — | `<path>` | `pin` | Pins a `print` path expression (`{"id", "path"}`) so every stop reports its current value, even when unchanged in `--delta` mode. Idempotent by canonical path. |
| `unpin` | — | `<id \| path>` | `pin_deleted` | Removes a pinned expression by id or canonical path (`{"id", "path"}`). |
| `pins` | — | *(none)* | `pins_list` | Lists every active pinned expression (`{"pins": [{"id", "path"}]}`). |
| `catch` | — | `[panic [on\|off]]`, `err [on\|off\|record]` | `catch` | Shows both settings, or sets one: stopping when the program panics, and stopping at (`on`) or recording (`record`) each `?` that passes an error up. Any other word is `invalid_argument`. Answered without a process, and after its end. |
| `catch` | — | `err chains [n]` | `error_chains` | The `n` recorded errors that started last (default 5, min 1), the newest at the end. Works in any state ([#1534](https://github.com/JamalLyons/ferros/issues/1534)). |
| `handle` | — | `[<signal> [stop \| pass]]` | `signals` | Shows or sets what a signal does: stop the program, or pass on without a stop (default for `SIGCHLD`, `SIGURG`, `SIGWINCH`). Without a signal, lists those that pass. No `stopped` event is published for a passed signal. |
| `registers` | `regs` | *(none)* | `registers` | Selected thread's `architecture`, `pc`, `sp`, `fp`, `lr` (arm64), `status` (`cpsr`/`flags`), and general registers (`x0`..`x28` or `r0`..). |
| `memory` | `x` | `<address> [len]` | `memory` | Reads `len` bytes (default 64, min 1, max 1 MiB = 1048576) at `address` with software traps hidden. |
| `disassemble` | `dis` | `[address \| function \| pc] [count]` | `disassemble` | Decodes `count` instructions (default 16, min 1, max 4096) at `address`, at `function`'s entry, or at the selected frame's pc (the default), with software traps hidden ([#867](https://github.com/JamalLyons/ferros/issues/867)). The text marks the pc `=>`. |
| `threads` | — | *(none)* | `threads_list` | Lists target threads with index, `thread_id`, `selected` flag, optional `name`, and optional `stop_reason`. |
| `thread` | — | `[index]` | `thread_selected` | Without `index`, reports the currently selected thread; with `index`, selects that thread (resets selected frame to 0). |
| `backtrace` | `bt` | `[n] [--user]` | `backtrace` | Selected thread's logical frames (innermost first, including `[inlined]`), up to `n` (default 256, min 1). `--user` keeps only user frames, each at its full-stack index, and prints `hidden: <n> std, ...` for the rest. |
| `frame` | — | `[n]` | `frame_selected` | Without `n`, returns the currently selected `Frame`; with `n`, selects frame `n` and returns it. |
| `up` | — | `[n]` | `frame_selected` | Moves selection `n` callers out (default 1, min 1) and returns the newly selected `Frame`. |
| `down` | — | `[n]` | `frame_selected` | Moves selection `n` calls in (default 1, min 1) and returns the newly selected `Frame`. |
| `images` | — | *(none)* | `images_list` | Lists loaded images with `path`, `load_address`, `role`, and `build_id`. |
| `help` | `h`, `?` | `[command]` | `help` | Without argument, `commands` lists every command; with `command`, `commands` holds one entry with its detailed `help`. |
| `locals` | — | *(none)* | `locals` | Lists arguments and local variables visible in the selected frame as `Variable` objects. |
| `print` | — | `<path>` | `print` | Evaluates a `values::Path` (`name`, `.field`, `.0`, `[n]`, `[key]`, `*`, `(...)`, or static fallback) in the selected frame and returns a `Variable` + `is_static`. |
| `globals` | — | `[filter]` | `globals` | Lists main executable statics (matching optional substring `filter`) as `Variable` objects with `file_address` and runtime `address`. |

---

## JSON Contract v1

### Versioning and Encoding Conventions

- **`version` field:** Every envelope includes `"version": 1` (unsigned 32-bit integer). New fields and new string values in responses and events keep `version: 1` ([How v1 Grows](#how-v1-grows)); a removal, a rename or a change of meaning increments it.
- **Addresses:** Encoded as lowercase `0x`-prefixed hex strings without zero-padding (e.g. `"0x100003f40"`, the `{:#x}` form `describe_stop` uses). This deliberately differs from `Address::Display`, the REPL's register, memory and backtrace text, and DAP, which pad to 16 digits; JSON never pads (see [Cross-surface consistency](#cross-surface-consistency-669)).
- **Large identifiers:** `FrameId` is `u128` (`crates/ferros-core/src/types/stack.rs`), which exceeds JSON's exact 53-bit integer range. `FrameId` is always serialized as a lowercase hex string (`"0x..."`). `pid` (`u32`), `thread_id` (`u64`), `breakpoint_id` (`u64`), `hit_count` (`u64`), and `children_handle` (`u64`) are JSON numbers.
- **No prompts or ANSI escapes:** JSON output is compact single-line JSON (`serde_json::to_string`), newline-terminated, with zero prompts or color codes. Logs remain file-only (`ferros-utils`).

### How v1 Grows

`"version": 1` is a promise to clients: what a message says today keeps its name and meaning. Responses and events still gain things without a new version, so a client must be ready for them ([#1393](https://github.com/JamalLyons/ferros/issues/1393)).

**Responses and events are open.** A client must ignore a field it does not know, and must accept a string value it does not know wherever this document lists values, unless it says the list is closed. Keep the raw text, so a log or an error message can show it. What to do with an unknown value:

| Unknown | Treat it as |
|---|---|
| `reason` of a `stop` | A stop with the program still alive. |
| `event` | Nothing: skip it. In `ferros rpc` this is a notification with an unknown `event/<name>` method. |
| error `code` | A failure of that command: show `message`, and `detail.remedy` when present. |
| `fault_kind` | `"other"`. |
| Any other listed value (such as a frame's `origin`) | Unknown: do not fail the message. |

**These lists are closed** within v1:

- `kind`: `"response"`, `"event"` and `"error"`, in the output of a session. A [failure report](#failure-report-1532) is a record of its own, with the `kind` `"failure_report"`, and never among those lines.
- The reasons that end the program: `"exited"` and `"killed"`. A new reason is never terminal, so a reader of the agent view, which has no `terminal` field, can rely on these two.

**`"other"` may become specific.** A stop or fault reported as `"other"` can get its own value in a later release.

**Requests are not open.** A server may refuse a request with a field or value it does not know (`invalid_argument`, `unknown_command` for a command, or `unsupported_version`). It may also ignore an unknown field beside `command`, so a success does not prove that the field was understood. A client that uses a newer request field must handle both from an older ferros.

`ferros-protocol`'s client types follow these rules: an unknown field is ignored, and an unknown value is an `Unrecognized` variant that keeps its text and writes it out again (`crates/ferros-protocol/src/open.rs`). A known event or response `type` with a malformed payload is still an error. A stop is read by its `terminal` field: a v1 stop always has one, an agent record never does.

### One Session, One Process

A session debugs one process at a time. Every `stop`, `continued` and `exited` is about that process, and only `run` or `start` after it ended gives the session another one.

- **`fork` (and `posix_spawn`):** the client gets no event. The child runs without the debugger: it does not stop at breakpoints, a crash in it is not a stop, and its exit is not reported. A child that inherits the captured stdout or stderr still writes to it, so its text arrives in `output` events, which do not say which process wrote it.
- **`exec` (and `posix_spawn` with `POSIX_SPAWN_SETEXEC`):** the client gets one stop with `"reason": "exec"` (`terminal` `false`; added after v1 shipped), before the new program's first instruction (about 20 ms later when the process had blocked `SIGTRAP`). `detail` is the new program's path when known. The process keeps its `pid`; thread ids, addresses and handles of the old program name nothing any more. Source breakpoints are resolved again in the new program, each reported by a `breakpoint` event before the stop; address breakpoints and watchpoints are gone. A failed `exec` is not reported.
- **`exec` of a program macOS protects** (its own programs, such as `/bin/sh`): macOS takes it away from the debugger and ends it, unless the process had blocked `SIGTRAP`: then it runs on without the debugger, `interrupt` fails with `unsupported`, and its end is reported as usual. Otherwise the client gets the terminal `"reason": "killed"` with `"signal": 5`, and `detail` says why.

### Envelopes

Every line emitted in JSON-lines mode is tagged by `"version": 1` and `"kind": "response" | "event" | "error"`.

#### Request Envelope (Interactive JSON-Lines Input)

| Field | Type | Required | Description |
|---|---|---|---|
| `version` | `u32` | optional (defaults to `1`) | Protocol version; non-`1` returns `unsupported_version` / `invalid_argument`. |
| `id` | `u64 \| string \| null` | optional | Caller-chosen correlation ID echoed in the matching `response` or `error`. |
| `command` | `string` | required | Command name or alias from the command table (or `"expand_value"` for lazy value children). |
| `args` | `string \| object` | optional | The argument string in the CLI's syntax, `{"args": "<string>"}`, or a structured object for the commands in [Structured arguments](#structured-arguments). |

```json
{"version":1,"id":7,"command":"break","args":"src/main.rs:42"}
{"version":1,"id":8,"command":"break","args":{"file":"src/main.rs","line":42}}
{"version":1,"id":9,"command":"memory","args":{"address":"0x16fdfe2a0","length":32}}
```

#### Structured Arguments

The same objects are JSON-lines `args` and JSON-RPC `params`. Every command still takes its CLI string.

| Command (aliases) | Structured object | Same as |
|---|---|---|
| `break` (`b`) | `{"file": string, "line": u32}`, `{"function": string}` or `{"address": addr}` (exactly one), plus optional `"hit_condition": {"op": "equal" \| "greater_or_equal" \| "multiple", "count": u64}`, `"condition": string` (`<path> <op> <literal>`), `"log_message": string` (template taken as written: no quoting or escapes) | `break <location> [hits <op> <n>] [if <cond>] [log <msg>]` |
| `delete` (`d`), `enable`, `disable` | `{"id": u64}` | `delete <id>` |
| `memory` (`x`) | `{"address": addr, "length"?: u64}` (`length` 1 to 1 MiB, default 64) | `memory <address> [len]` |
| `disassemble` (`dis`) | `{"address"?: addr, "function"?: string, "count"?: u64}` (at most one of `address` and `function`; the selected frame's pc without either; `count` 1 to 4096, default 16) | `disassemble [address \| function] [count]` |
| `backtrace` (`bt`) | `{"limit"?: u64, "origin"?: "user" \| "std" \| "dependency" \| "unknown"}` (limit at least 1, default 256, bounds the frames read) | `backtrace [n] [--user]` |
| `print` | `{"path": string}` (`"expression"` is an alias of `"path"`) | `print <path>` |
| `expand_value` | `{"handle": u64 \| string, "start"?: u64, "count"?: u64, "stop"?: u64}` (`handle` may be an agent view's stop-qualified `"7.1"`) | `expand_value <handle> [start [count]] [--stop <n>]` |
| `continue` (`c`), `next` (`n`), `step` (`s`), `finish` (`fin`) | `{"show"?: [string], "view"?: "v1" \| "agent", "full"?: bool}` | `continue [--show <items>] [--view agent] [--full]` |

`addr` is a JSON unsigned integer or a string in the CLI number syntax (`"0x1000"`, `"4096"`, `_` separators allowed). A structured object decodes straight into the typed request the CLI string parses into (`ferros_protocol::params`, `ReplCommand::run_structured`); nothing is re-serialized as CLI text. An unknown field, a field of the wrong type, a missing required field, or a `break` without exactly one location is `invalid_argument` naming the field; so is any object other than `{}` or `{"args": "..."}` sent to a command not listed here (including `{"args": ...}` beside other fields). There is no `{"ids": [...]}` form or `backtrace` thread selector, because the CLI commands take neither ([#664](https://github.com/JamalLyons/ferros/issues/664)).

#### Response Envelope

| Field | Type | Required | Description |
|---|---|---|---|
| `version` | `u32` | required | Fixed to `1`. |
| `kind` | `"response"` | required | Discriminator. |
| `id` | `u64 \| string \| null` | optional | Echoed from request (`null`/omitted in `--batch`/`--command`). |
| `command` | `string` | required | Canonical command name executed (e.g. `"break"` even if alias `"b"` was sent). |
| `type` | `string` | required | Payload type name from the Command Set table. |
| `data` | `object` | required | Typed response payload matching `type`. |

```json
{"version":1,"kind":"response","id":7,"command":"break","type":"breakpoint","data":{"id":1,"location":{"kind":"line","file":"src/main.rs","line":42},"enabled":true,"hit_count":0,"pending":null,"sites":[{"address":"0x100003e20","function":"demo::main","file":"/abs/src/main.rs","line":42}]}}
```

#### Event Envelope

| Field | Type | Required | Description |
|---|---|---|---|
| `version` | `u32` | required | Fixed to `1`. |
| `kind` | `"event"` | required | Discriminator. |
| `event` | `string` | required | Event name: `"launched"`, `"attached"`, `"stopped"`, `"continued"`, `"exited"`, `"output"`, `"output_dropped"`, `"breakpoint"`, `"log"`, `"log_report"`. |
| `data` | `object` | required | Event payload. |

```json
{"version":1,"kind":"event","event":"output","data":{"stream":"stdout","text":"counter = 3\n"}}
```

#### Error Envelope

| Field | Type | Required | Description |
|---|---|---|---|
| `version` | `u32` | required | Fixed to `1`. |
| `kind` | `"error"` | required | Discriminator. |
| `id` | `u64 \| string \| null` | optional | Echoed from request when available. |
| `command` | `string \| null` | optional | Command that failed, if parsed. |
| `error` | `Error` | required | Structured error object. |

```json
{"version":1,"kind":"error","id":8,"command":"delete","error":{"code":"breakpoint_not_found","message":"No breakpoint with id 99","detail":{"breakpoint_id":99}}}
```

---

### Core Object Shapes

#### 1. `Stop` (`stop`)

Derived directly from `StopEvent` (`crates/ferros-core/src/backend/types.rs`), enriched with `Session::breakpoint_hit()` and `Session::source_position()` (matching `describe_stop` in `crates/ferros/src/repl/output.rs`).

| Field | Type | Description |
|---|---|---|
| `reason` | `string` | One of `"breakpoint"`, `"panic"`, `"single_step"`, `"watchpoint"`, `"signal"`, `"fault"`, `"interrupted"`, `"exec"`, `"error_propagated"`, `"exited"`, `"killed"`, `"other"`. |
| `terminal` | `bool` | `true` for `"exited"` and `"killed"` (`StopEvent::is_terminal()`), `false` otherwise. |
| `thread_id` | `u64 \| null` | Stopping thread (`StopEvent::thread()`), if any. |
| `pc` | `string \| null` | Hex PC at stop. For `Breakpoint` and `Panic` this is the trap address `Session::wait` returns after `Arch::pc_after_trap` (the address `breakpoint_hit` matches), not the raw `Backend::wait` value; for `SingleStep`/`Fault`, the thread's PC when available. |
| `breakpoint_id` | `u64 \| null` | Logical breakpoint ID from `Session::breakpoint_hit()` when `reason == "breakpoint"` and matched; `null` for raw traps. |
| `signal` | `i32 \| null` | Signal number for `"signal"` or `"killed"`. |
| `suppressed` | `bool \| null` | Present on `"signal"` when terminal job-control policy suppresses delivery on continue. |
| `fault_kind` | `string \| null` | For `"fault"`: `"memory_access"`, `"illegal_instruction"`, `"arithmetic"`, or `"other"` (`FaultKind`). |
| `exit_code` | `i32 \| null` | Process exit status for `"exited"`. |
| `detail` | `string \| null` | OS/raw description for `"fault"` (`detail`) or `"other"` (`reason`), or the decoded panic message for `"panic"`. The new program's path for `"exec"`. The error for `"error_propagated"`, as in `error.value`. For `"killed"`, why, when ferros knows more than the signal. |
| `location` | `SourcePosition \| null` | `{ "function": string \| null, "file": string \| null, "line": u32 \| null }`. For `"panic"`, `"interrupted"`, `"fault"` and `"error_propagated"`, the innermost frame in the program's own code when `pc` is not in it. When a step to that frame rests on a frame-pointer chain that neither unwind information nor the instructions confirm, that frame is not used: `location` is then the innermost certain frame with a source line, else with a name (`file` and `line` `null`), else `null`. Exceptions that can make it wrong: hand-written assembly that breaks the calling rules or describes itself wrongly, and a C `goto *p` to a bad address after a call through a pointer. |
| `source_line` | `string \| null` | The raw source line text, trailing whitespace trimmed, when `location.file` is absolute and readable; `null` otherwise. Unlike the REPL, JSON does not prefix the line number. |
| `watchpoint` | `object` | For `"watchpoint"`: `{ "id": u64, "expression": string, "hit_count": u64, "old": string, "new": string }`, the watchpoint and the value before and after the access. Absent otherwise. |
| `stop` | `u64` | The session's number for this stop. Absent when unknown. |
| `signal_name` | `string` | The name of `signal` on the debugged machine (`"SIGSEGV"`). Absent when there is no signal or no name for it. Added after v1 shipped. |
| `fault_address` | `string` | For `"fault"`: hex address the program tried to use, when the hardware reported one. `pc` is the address of the code that did it. Absent otherwise. Added after v1 shipped. |
| `fault_cause` | `string` | For `"fault"` with a `fault_address`: `"unmapped"` (no memory there), `"not_permitted"` (the memory does not allow this access) or `"misaligned"` (`FaultCause`). Absent when the operating system did not say. Added after v1 shipped. |
| `stack_overflow` | `bool` | For `"fault"`: `true` when the thread ran out of stack; `fault_kind` stays `"memory_access"`. Absent otherwise, which also covers "ferros cannot tell". Added after v1 shipped. |
| `error` | `object` | For `"error_propagated"`: the error passed up with `?`, `{ "value": string, "type_name"?: string, "unavailable_reason"?: string }`. When it could not be read, `value` is `<unavailable: reason>` and `unavailable_reason` says why. Absent otherwise. Added after v1 shipped. |
| `notices` | `Notice[]` | Warnings about this stop and the variables it brings along ([Notices](#notices-1452)). Absent when there is nothing to say. |

```json
{
  "reason": "breakpoint",
  "terminal": false,
  "thread_id": 259,
  "pc": "0x100003e20",
  "breakpoint_id": 1,
  "signal": null,
  "suppressed": null,
  "fault_kind": null,
  "exit_code": null,
  "detail": null,
  "location": {
    "function": "demo::compute",
    "file": "/Users/dev/demo/src/main.rs",
    "line": 42
  },
  "source_line": "let sum = a + b;"
}
```

#### Stop bundle and agent view ([#1272](https://github.com/JamalLyons/ferros/issues/1272))

A resume (`continue`, `next`, `step`, `finish`) can bring what an agent reads at each stop inside the stop record itself, so one call replaces a resume, `locals` and `bt --user`. `show` lists the parts: `operands` (the stopped line's variables and paths, evaluated as `print` would; `Session::source_line_operands`), `locals` (the selected frame's arguments and locals), and `bt` or `bt:<n>` (at most `n`, default 8, of the program's own frames, with every other frame counted by origin in `bt_hidden`). CLI and JSON lines: `continue --show operands,locals,bt:4`; `ferros rpc` and structured JSON lines: `{"show": ["operands", "locals", "bt:4"]}`. In `ferros rpc` the bundle rides on the `stopped` event the resume leads to; a terminal stop has none. A resume without these options answers byte for byte as before.

In the v1 view the bundle adds `operands` (`Variable[]`, each named by its path), `frames` (`Frame[]`, each at its full-stack index), `bt_hidden` (the `backtrace` `hidden` object) and `locals` (`Variable[]` with `children_handle`) to the `stop` object; each is absent when not asked for.

`view: agent` (`--view agent`) sends a compact record instead of the v1 `stop`. Every field but `reason` is omitted when empty; there is no `terminal` (an `exited` or `killed` reason says it), `pc` (except for a `"fault"` whose `fault_address` is the `pc`), `thread_id` or `location`. `function` drops the program's crate prefix, `at` is `file:line` (relative to ferros's working directory when the file is inside it), and `source_line` is trimmed. `operands` is an object from each path to its value, in source order. `locals` rows are `{"name", "value", "type"?, "h"?}`: `type` in Rust-source style (`Vec<i64>`), `h` the stop-qualified handle (`"7.1"` is handle 1 of stop 7) that `expand_value` and `print` take, and `stale_handle` once the session has left that stop. `notices` is the v1 list. Locals named on the stopped line come first; locals the compiler made for desugared syntax (names starting with `__`, the `iter` of a `for` loop) are left out and named in `hidden`. `frames` rows are `{"index", "function"?, "at"?}`. With `full` (`--full`) rows keep `address` and `scope`, and the record keeps `pc` and `thread_id`.

```json
{"reason":"breakpoint","breakpoint_id":1,"function":"scenarios::run_vec_invariant","at":"src/main.rs:95","source_line":"black_box((idx, running_sum, window_max, violations));","stop":5,"operands":{"idx":"1","running_sum":"20","window_max":"15","violations":"0"},"locals":[{"name":"running_sum","value":"20","type":"i64"},{"name":"items","value":"[5, 15, 25]","type":"Vec<i64>","h":"5.3"}],"hidden":["iter"]}
```

`ferros-mcp`'s resume tools ask for `show: ["operands", "locals"]` unless the call names `show` (`[]` for the stop alone), and pass `view` and `full` through. The golden token benchmark (`crates/ferros-tests/tests/native/token_budget.rs`) keeps the agent-view panic and loop sessions at least five times smaller than their v1 sessions.

#### Notices ([#1452](https://github.com/JamalLyons/ferros/issues/1452))

A warning that goes with a message instead of failing it is an entry of one list, `notices`, whatever it is about: `[{ "code": string, "message": string }]`. The list is on `launched` and `attached` (about the process), on a `stop` in the v1 and the agent view (about the stop, and about its variables when it brings `locals` or a `delta`), and on the `locals` reply. A warning about the process that is found later is on the next `stop` or `locals` reply. It is absent when there is nothing to say, and was added after v1 shipped. A new warning gets a code here, never a field of its own.

- `code`: one of `"source_stale"`, `"no_variable_info"`, `"unverified_compiler"`, `"source_not_found"`, `"error_capture_capped"`, `"error_sites_untrapped"`, `"error_chain_uncertain"`. The list is open: a client accepts a code it does not know and shows its `message`.
- `message`: one line of text for a person, complete without the code. Its wording may change; the code does not.

| `code` | On | Meaning |
|---|---|---|
| `source_stale` | `stop` | The source file changed after the program was built, so `source_line` may not be the line that was compiled. |
| `no_variable_info` | `locals`, `stop` | The build of the frame's function has no variable information: an empty list does not mean that the function has no variables. |
| `unverified_compiler` | `launched`, `attached`, `stop`, `locals` | The program or a library has code from a Rust release newer than the last one ferros was verified with, so a standard library value may show as raw fields. |
| `source_not_found` | `stop` | The build recorded the source file without its directory (Cargo's `trim-paths`), and no file was found for it, so `source_line` is `null`. |
| `error_capture_capped` | `failure_report`, `error_chains`, `catch` | The recording of errors passed up with `?` ended (at 256 passes through `?`, after many errors inside libraries, or at one that could not be read): a later one is not in `error_chain`. |
| `error_sites_untrapped` | `failure_report`, `error_chains`, `catch` | Ferros does not watch every place where `?` can pass an error up, because there are too many, a trap could not be set, or the main executable has no debug information for Rust code of its own: an error passed up at one of the others is not seen. |
| `error_chain_uncertain` | `failure_report`, `error_chains` | The program's own code was built with optimization, or ferros cannot tell, and the error chain is short or empty (with `error_chains`: whatever the list has). The compiler can remove a `?` in such a build, so that does not prove that no error was passed up. It does not say that one was removed: that looks the same as `return Err(..)`. |

`source_stale` compares modification times: the file of the stop's position against the image (program or library) that holds its code, as that image was when ferros read its symbols. Its message names both files. A file saved without a change therefore counts as changed, and an edit made before the image file was last written (a program copied or signed again after the edit) is not seen. A stop without a source position, or in a file recorded under a relative path that no source map leads from, has no `source_line` and no such notice. The terminal UI's Source pane also makes its own check, for the frame selected.

`no_variable_info` is about the frame's function, not the program: its crate, or the source file for another language, has debug information in which no function has a variable or a type (`Session::no_variable_info`). An inlined function is judged by its own crate. Any unit of a crate shows that it has variable information, because one whose functions have no variables looks the same either way; only a crate without a single argument, variable or result outside inlined calls cannot be told apart, so the message asks for the Cargo setting only "if" the profile sets less. It names the crate by its root file, the same text for every unit of the crate, and by name when the build recorded it (an incremental build, Cargo's default for workspace crates, does not). It names no setting for the toolchain's own crates, which no profile changes. Code that its image has no debug information for can be a crate built with `debug = 0` (Cargo's release default) or std, C or system code, and the image does not say which, so that message names the setting only "if Cargo built this code" with less. The dynamic loader, where a launched program first stops, gets no notice. A variable that was optimized out is listed with its reason and is no such case. An error that names no variable (`print`, `query`, `watch`, a breakpoint condition, a DAP `evaluate`) ends with the same message.

`unverified_compiler` ([#1403](https://github.com/JamalLyons/ferros/issues/1403)) compares the release each compilation unit names in its debug information with `NEWEST_VERIFIED` (`crates/ferros-core/src/values/release.rs`). It is about the compiler, not about a value: most releases change no layout. Only a later minor release counts. A point release of a verified one does not, and a beta or nightly counts as the release it becomes, so one of a newer release gets the notice also when the nightly check passes with it. Units that name no rustc release (C code, a toolchain that hides its version) say nothing. The message names the image, the compiler and the newest verified release.

`source_not_found` ([#1406](https://github.com/JamalLyons/ferros/issues/1406)) comes with the first stop in a file, once per process. Its message names every local path tried, or says that there is none to try, and why the map beside the program was not used. It is about paths a build replaced: a relative path, one under `/cargo/`, or one that a source map matches. A missing file under any other absolute path has no notice, because `location.file` is already the path tried. When a source map leads to a file that exists, every `file` ferros sends is that file, and `source_stale` is about it (`ferros_core::symbols::SourceMap`; the map is applied where a path leaves the debug info, not in a front end). The same place resolves `..` in a recorded path with the file system, so every `file` is spelled without it when the directories in the path exist. The terminal UI leaves the notice out when its Source pane finds the file under the program's own directories.

It comes once per process, for the first such image: again after a relaunch, never again for another image, value or stop. Ferros looks at an image once it has read that image's debug information for another reason, since no value prints without it, so the check adds no work to a start. That is why the message that carries it varies: `launched` when a breakpoint was set before the start, as after a relaunch or in an editor, else the first stop in the program's code; after an attach, the first `locals` or stop. A library loaded later is looked at when a breakpoint, a stack trace or a value first needs its debug information. `print` carries no notices, so after an attach a `print` does not show it.

The three `error_` codes ([#1532](https://github.com/JamalLyons/ferros/issues/1532)) come from `Notice::for_error_catch` (what `Requester::error_catch_status` says) and `Notice::for_short_error_chain` (what `Requester::is_own_code_optimized` says). `Notice::for_error_chains` gives all that go with a list of recorded errors, also after the program has ended. `catch err` and `catch err chains` send them; the [failure report](#failure-report-1532) will.

Every front end shows the same text. The REPL prints a line `note: <message>` after the message it goes with. The terminal UI logs that line in its Console, and `ferros dap` sends it as an `output` event of the `console` category: before `stopped`, and after the response to `launch`, `attach` or the `variables` of a `Locals` scope. Those two are transcripts that read every stop on their own, so they show each notice once per session. `ferros-mcp` passes the JSON on.

The type is `ferros_controller::Notice`, which every front end and `ferros-protocol` share: `Requester::process_notices`, `StopDetails::notices` and `Requester::frame_notices`. An error about a name that is no variable takes its explanation from `Requester::lookup_notices`, which never uses up a notice that is sent once.

#### Delta stops and pinned expressions ([#1275](https://github.com/JamalLyons/ferros/issues/1275))

Stepping line by line in a function where most locals stay unchanged does not need to resend every local on every stop. `continue`, `next`, `step` and `finish` accept `--delta` (RPC/MCP `"delta": true`), optional `--base <stop>` (RPC/MCP `"base": <n>`), and `--full` (RPC/MCP `"full": true`). The controller (`crates/ferros-controller/src/observe/`) keeps a bounded LRU cache of rendered frame snapshots keyed by cross-stop `FrameKey` (`thread`, `cfa`, and DWARF scope DIE or symbol name; [ADR 0004](../adr/0004-delta-identity.md), default capacity 16 frames, cleared on restart/detach/kill). Variables are keyed by `(frame, name, image_id, die_offset)` so lexical shadowing disambiguates with `#<n>` instead of reporting a false mutation, and register/stack transitions stay in `changed`.

When a cached baseline matches, a v1 `--delta` stop adds `delta`:

- `base`: `u64` — the stop generation the delta was computed against.
- `changed`: `[{"path", "old", "new", "children_handle"?}]` — changed variables, or changed depth-1 fields (`var.field`) for structs/tuples/enums with at most 16 `ChildKind::Fields` fields and an unchanged variant; deeper changes, collections, pointers and variant changes fall back to the changed parent with its fresh handle.
- `new`: newly in-scope `Variable[]` (omitted when empty).
- `gone`: `string[]` of variables that left scope (omitted when empty).
- `same`: `string[]` of in-scope variables whose value did not change since `base` (so a value that failed to change stays visible).

In `--view agent`, delta fields sit at the top level of `AgentStop`: `function` is omitted (same frame as `base`), `line` replaces `at` when the source file is unchanged, `changed` maps each path to `"<old>-><new>"` (or `{"old", "new", "h"}` when expandable), and `new`, `gone` and `same` are omitted when empty:

```json
{"reason":"single_step","line":263,"source_line":"step_count += 1;","stop":12,"base":3,"changed":{"acc":"10->13"},"same":["step_count","delta","threshold","checksum","phase"]}
```

Whenever a baseline cannot be used — `first_stop` (new frame or LRU eviction), `thread_switched`, `restarted`, `base_mismatch` (wrong `base` or memory/register write since `base`), `missing_cfa`, or `explicit_full` (`--full`) — the stop returns full `locals` and sets `delta_fallback` to that `snake_case` reason while refreshing the cached snapshot.

`pin <path>` (structured `{"path": "..."}`), `unpin <id | path>` (`{"id": 1}` or `{"path": "..."}`) and `pins` manage pinned expressions. Active pins are evaluated on every non-terminal stop and attached in `pins` (`[{"id", "path", "value", ...}]` in v1, `[{"path", "value", "h"?}]` in agent view), even when unchanged in delta mode; out-of-scope pins report `<unavailable: not in scope>`. `ferros-mcp` resume tools accept `delta` and `base` (omitting the default `show: ["operands", "locals"]` when `delta: true` unless `show` is explicitly given).

#### 2. `Error` (`error`) and Stable Error Codes

| Field | Type | Description |
|---|---|---|
| `code` | `string` | Stable `snake_case` machine-readable error code. |
| `message` | `string` | Human-readable error message (`Display` of `DebuggerError` or command error). |
| `detail` | `object \| null` | Optional structured metadata (`pid`, `breakpoint_id`, `thread_id`, `os_code`, `path`, `remedy`, `skipped`, `reason`). `remedy` is the code's next step in plain words (`ErrorCode::remedy`), set for the codes that have one; [`docs/guide/error-codes.md`](../guide/error-codes.md) lists them. In batch `--json` mode, non-lifecycle commands after a terminal stop (`exited` or `killed`) are skipped together with one `not_attached` error carrying `skipped` (list of skipped command strings) and `reason` (`"exited"` or `"killed"`). |

```json
{
  "code": "not_stopped",
  "message": "Process must be stopped for this operation",
  "detail": {
    "remedy": "The program is running. Send `interrupt`, or wait for a `stopped` event, then retry the command."
  }
}
```

**Stable Error Code Mapping:**

Session methods return `DebuggerError`. `From<BackendError>` turns `BackendError::PermissionDenied` into `DebuggerError::PermissionDenied` and wraps every other backend error as `DebuggerError::Backend(..)`; the `BackendError` rows below match that wrapped value.

| Error `code` | Source (`DebuggerError`, `DebuggerError::Backend(BackendError)`, `SourceLookupError`, CLI/RPC) | JSON-RPC `code` |
|---|---|---|
| `parse_error` | Malformed JSON line on stdin | `-32700` |
| `invalid_request` | Missing/invalid envelope or JSON-RPC fields | `-32600` |
| `unknown_command` | Unknown command or RPC method | `-32601` |
| `invalid_argument` | `DebuggerError::InvalidArgument`, `DebuggerError::FrameNotFound`, bad CLI/command args, path parse error | `-32602` |
| `unsupported_version` | Request `version` other than `1` | `-32602` |
| `not_attached` | `DebuggerError::NotAttached` | `-32001` |
| `not_stopped` | `DebuggerError::NotStopped` | `-32002` |
| `already_attached` | `DebuggerError::AlreadyAttached` | `-32003` |
| `not_running` | `DebuggerError::NotRunning` | `-32004` |
| `process_not_found` | Reserved; no error maps here (a missing process is `not_found`) | `-32005` |
| `not_found` | `BackendError::NotFound` (a process, thread, or program the backend could not find) | `-32022` |
| `thread_not_found` | `DebuggerError::ThreadNotFound` | `-32006` |
| `no_thread_selected` | `DebuggerError::NoThreadSelected` | `-32007` |
| `breakpoint_not_found` | `DebuggerError::BreakpointIdNotFound` | `-32008` |
| `permission_denied` | `DebuggerError::PermissionDenied` | `-32009` |
| `source_lookup` | `DebuggerError::SourceLookup` (`InvalidLine`, `UnknownFile`, `AmbiguousFile`, etc.) | `-32010` |
| `no_debug_info` | `DebuggerError::NoDebugInfo` | `-32011` |
| `image_mapping` | `DebuggerError::ImageMapping` | `-32012` |
| `symbol_load` | `DebuggerError::SymbolLoad` | `-32013` |
| `resource_exhausted` | `DebuggerError::ResourceExhausted` | `-32014` |
| `backend_unsupported` | `BackendError::Unsupported` | `-32015` |
| `stop_pending` | `BackendError::StopPending` | `-32016` |
| `cleanup_failed` | `BackendError::DetachCleanup`, `BackendError::KillCleanup` | `-32017` |
| `os_error` | `BackendError::Os` | `-32018` |
| `io_error` | `DebuggerError::Io` | `-32019` |
| `invalid_state` | `BackendError::InvalidState` | `-32020` |
| `stale_handle` | `DebuggerError::StaleHandle`, expired stop-scoped frame or value-tree handle | `-32021` |
| `internal_error` | `DebuggerError::ControllerStopped`, unexpected controller/channel failure, or an error variant this build does not map | `-32603` |

#### 3. `Breakpoint` (`breakpoint`)

Mirrors `LogicalBreakpoint`, `BreakpointLocation`, and `BreakpointSite` (`crates/ferros-core/src/session/breakpoints.rs` and `location.rs`).

| Field | Type | Description |
|---|---|---|
| `id` | `u64` | `LogicalBreakpointId::raw()` (1-based). |
| `location` | `object` | `{ "kind": "line", "file": string, "line": u32 }` \| `{ "kind": "function", "function": string }` \| `{ "kind": "address", "address": string }`. |
| `enabled` | `bool` | Whether the breakpoint is enabled (armed once resolved if pending). `false` after a failed re-arm may leave some sites still trapping. |
| `hit_count` | `u64` | Total stops across its sites while enabled. |
| `pending` | `string \| null` | `null` when resolved; reason string when unresolved. |
| `sites` | `BreakpointSite[]` | Resolved traps: `{ "address": string, "function": string \| null, "file": string \| null, "line": u32 \| null, "image"?: string }`. `image` (added by #598) is the loader path of the library holding a site and is absent for a site in the main executable. |

```json
{
  "id": 2,
  "location": {
    "kind": "function",
    "function": "demo::compute"
  },
  "enabled": true,
  "hit_count": 1,
  "pending": null,
  "sites": [
    {
      "address": "0x100003e10",
      "function": "demo::compute",
      "file": "/Users/dev/demo/src/main.rs",
      "line": 40
    }
  ]
}
```

#### 4. `Frame` (`frame`)

Built from `StackFrame` (`crates/ferros-core/src/types/stack.rs`). `StackFrame::parameters` is intentionally omitted: `locals` carries argument values. `selected` is session state (`selected_frame == index`), not a `StackFrame` field.

| Field | Type | Description |
|---|---|---|
| `id` | `string` | `FrameId::as_u128()` formatted as `0x`-prefixed lowercase hex. |
| `index` | `usize` | 0-based logical frame index, innermost first (includes inline frames). |
| `thread_id` | `u64` | `ThreadId::raw()`. |
| `kind` | `string` | `"physical"` or `"inlined"`. |
| `physical_frame_id` | `string \| null` | Parent physical `FrameId` hex string when `kind == "inlined"`, else `null`. |
| `inline_depth` | `u8 \| null` | 0-based inline depth when `kind == "inlined"`, else `null`. |
| `pc` | `string` | Program counter (`0x...`). |
| `sp` | `string` | Stack pointer (`0x...`). |
| `fp` | `string` | Frame pointer (`0x...`). |
| `return_address` | `string \| null` | Caller PC (`0x...`), `null` for outermost frame. |
| `function` | `string \| null` | `SymbolName::display_name()`, `null` when unsymbolicated. |
| `symbol_source` | `string \| null` | `"debug_info"` or `"symbol_table"`. |
| `language` | `string \| null` | `"rust"`, `"c++"`, `"c"`, or `"unknown"`. |
| `location` | `object \| null` | `{ "file": string, "line": u32 \| null, "column": u32 \| null }`. |
| `status` | `string` | `"complete"`, `"cfi_fallback"`, or `"instruction_analysis"`. |
| `origin` | `string` | `"user"`, `"std"`, `"dependency"`, or `"unknown"`: whose code the frame runs, from its function name and source path (`StackFrame::origin`). |
| `selected` | `bool` | `true` if this frame is currently selected. |

```json
{
  "id": "0x7f1a0000000000018a9b000000001000",
  "index": 0,
  "thread_id": 259,
  "kind": "physical",
  "physical_frame_id": null,
  "inline_depth": null,
  "pc": "0x100003e20",
  "sp": "0x16fdfea00",
  "fp": "0x16fdfea40",
  "return_address": "0x100003f04",
  "function": "demo::compute",
  "symbol_source": "debug_info",
  "language": "rust",
  "location": {
    "file": "/Users/dev/demo/src/main.rs",
    "line": 42,
    "column": 13
  },
  "status": "complete",
  "origin": "user",
  "selected": true
}
```

#### 5. `Variable` (`variable`)

Grounded in `values::Variable`, the crate-internal `ValueFormatter` (`crates/ferros-core/src/values/format.rs`; `test_util::ValueFormatter` with the `test-util` feature), `values::Static`, and the lazy value-tree API ([#450](https://github.com/JamalLyons/ferros/issues/450)).

| Field | Type | Description |
|---|---|---|
| `name` | `string` | Variable name, field/index label, or qualified static name. |
| `type_name` | `string \| null` | DWARF/Rust type name, or `null` when unknown. |
| `value` | `string` | Summary rendered by `ValueFormatter` / pretty-printers (or `<unavailable: reason>`). For a stdlib type from a rustc release older than `OLDEST_SUPPORTED` (`values/release.rs`), the older-release note is appended to `value`. |
| `available` | `bool` | `false` when the value could not be read (`Unavailable`). |
| `unavailable_reason` | `string \| null` | Diagnostic reason when `available == false`; for a child node, from `ValueNode::unavailable` (#805). |
| `address` | `string \| null` | Target runtime address (`0x...`) when the location is `ValueLocation::Memory`; `null` otherwise. |
| `scope` | `string \| null` | `"argument"`, `"local"`, `"static"`, or `null` for child nodes. `values::Variable` records it as `VariableKind` (#454); value-tree work ([#450](https://github.com/JamalLyons/ferros/issues/450)/[#455](https://github.com/JamalLyons/ferros/issues/455)) must keep it. |
| `children_handle` | `u64 \| null` | Stop-scoped lazy expansion handle from [#450](https://github.com/JamalLyons/ferros/issues/450); `null` for leaves, invalidated on resume or memory/register writes. |
| `has_children` | `bool` | `true` when expanding `children_handle` yields fields, elements, or pointees. |

```json
{
  "name": "items",
  "type_name": "alloc::vec::Vec<i32, alloc::alloc::Global>",
  "value": "vec![10, 20, 30]",
  "available": true,
  "unavailable_reason": null,
  "address": "0x16fdfea18",
  "scope": "local",
  "children_handle": 4,
  "has_children": true
}
```

#### 6. `Output` (`output`)

Emitted as an `"output"` event (and forwarded to DAP Debug Console) from captured debuggee streams ([#453](https://github.com/JamalLyons/ferros/issues/453)).

| Field | Type | Description |
|---|---|---|
| `stream` | `"stdout" \| "stderr"` | Target stream that produced the bytes. |
| `text` | `string` | UTF-8 lossy-decoded chunk. |

```json
{
  "stream": "stderr",
  "text": "warning: retry 1\n"
}
```

---

### Additional Response and Event Payloads

Every other `type` and `event` listed in the Command Set table uses these fields:

- **`launched` / `attached`:** `{ "pid": u32, "pending_breakpoints": Breakpoint[], "notices"?: Notice[] }` ([Notices](#notices-1452); event `"launched"` or `"attached"` at session start; `run` after exit returns response `type: "launched"`).
- **`continued` (event):** `{ "all_threads": bool, "thread_id": u64 | null }`.
- **`exited` (event):** `{ "reason": "exited" | "killed", "exit_code": i32 | null, "signal": i32 | null, "detail"?: string, "signal_name"?: string }`. `detail` and `signal_name` are those of the `stop` (added after v1 shipped).
- **`output_dropped` (event):** `{ "bytes": u64 }` (program output dropped at this point in the stream to keep the controller queue within its memory bound).
- **`log` (event):** `{ "breakpoint_id": u64, "thread_id": u64, "text": string, "dropped_before": u64 }` (a logpoint hit; the program did not stop; [#594](https://github.com/JamalLyons/ferros/issues/594)). A `breakpoint` object adds `"condition"` and `"log_message"` strings when set, and a breakpoint stop whose condition could not be evaluated says why in `detail`.
- **`log_report` (event):** `{ "breakpoint_id": u64, "hits": u64, "series"?: [{ "path", "first", "last": string, "distinct": usize, "distinct_capped"?: bool, "runs"?: [{ "value": string, "count": u64 }] }], "samples"?: [{ "hit": u64, "thread_id": u64, "text": string }], "samples_dropped"?: u64 }` (the hits of a `collect` logpoint since its last report). It is sent at the next stop or exit, and also when a breakpoint is edited while the program runs, so one run can send several: add them up.
- **`status`:** `{ "state": "not_started" | "stopped" | "running" | "exited", "pid": u32 | null, "ownership": "launched" | "attached" | null, "selected_thread": u64 | null, "at_entry": bool, "last_stop": Stop | null }`.
- **`quit`:** `{ "action": "killed" | "detached" | "detached_suspended" | "none", "pid": u32 | null }` (also the answer to `detach`; only `detach --suspended` gives `detached_suspended`).
- **`breakpoint_deleted`:** `{ "id": u64 }`.
- **`breakpoint_toggled`:** `{ "id": u64, "enabled": bool }`.
- **`breakpoints_list`:** `{ "breakpoints": Breakpoint[] }`.
- **`catch`:** `{ "panic": bool, "err"?: "off" | "on" | "record", "discarded_chains"?: usize, "notices"?: Notice[] }`. All but `panic` were added after v1 shipped; a ferros without `catch err` sends none of them. `discarded_chains` is how many recorded chains a `catch err record` discarded, because it began a new recording; absent for none. `notices` comes with an answer about `err` and says what it does not see in the current program, also at an `exec` stop.
- **`error_chains`** (command `catch err chains`): `{ "recording": "never" | "not_run" | "on" | "ended" | "off", "total": usize, "chains": [{ "number": usize, "thread_id": u64, "error_chain": object[], "omitted_locals"?: usize }], "empty_reason"?: string, "notices"?: Notice[] }` (`ferros_protocol::payloads::ErrorChains`, added after v1 shipped). `error_chain` is that of a [failure report](#failure-report-1532). `chains` has the last ones in the order they started, `number` counts from 1, and `total` is how many there are, so `total` minus the length of `chains` were left out. `omitted_locals` counts the variables of the chain's first function that are not in `locals`. `empty_reason` is there exactly when `chains` is empty and never says that there was no error. `recording`: `never` (not turned on in this run), `not_run` (on, and the program has not run since; each launch and `exec` begins a new recording), `on`, `ended` (after 256 passes through `?`, of which an error uses one for each function that passes it on, after many errors inside libraries, or at one that could not be read), `off` (turned off later). At an `exec` stop it is the recording of the old program until the new one runs, and `notices` is about that program too.
- **`step_filter`:** `{ "step_filter": "off" | "std" | "deps" }`.
- **`signals`** (command `handle`): `{ "signals": [{ "signal": i32, "name": string | null, "action": "stop" | "pass" }] }`: the signal named, or every signal that passes.
- **`registers`:** `{ "thread_id": u64, "architecture": "arm64" | "x86_64" | string, "pc": string, "sp": string, "fp": string, "lr": string | null, "status_name": "cpsr" | "flags", "status": string, "general": [{ "name": string, "value": string }] }`.
- **`memory`:** `{ "address": string, "length": usize, "hex": string }` (lowercase hex byte string, trap bytes hidden).
- **`disassembly`** (command `disassemble`): `{ "pc": string | null, "instructions": [{ "address": string, "bytes": string, "mnemonic": string, "operands": string, "branch_target"?: string, "symbol"?: string, "symbol_offset"?: u64, "location"?: { "file": string, "line": u32 | null, "column": u32 | null } }] }`. `pc` is the selected frame's; `bytes` is lowercase hex in memory order with trap bytes hidden; `symbol_offset` is absent when the name came from debug information rather than the symbol table.
- **`threads_list`:** `{ "selected_thread": u64 | null, "threads": [{ "index": usize, "thread_id": u64, "selected": bool, "name"?: string, "stop_reason"?: { "reason": StopReason, "pc"?: string, "breakpoint_id"?: u64, "signal"?: i32, "signal_name"?: string, "queued": bool } }] }`. `name` is absent for an unnamed thread. `stop_reason` is present for each thread that stopped on its own in the current stop: with several threads stopped together (two workers at one breakpoint), each has its own, and `queued` marks a stop a later `continue` reports without the program running (its breakpoint conditions not judged yet). A thread that is only suspended has none.
- **`thread_selected`:** `{ "index": usize | null, "thread_id": u64 | null }`.
- **`backtrace`:** `{ "thread_id": u64, "frames": Frame[], "stop"?: u64, "hidden"?: { "user"?: u64, "std"?: u64, "dependency"?: u64, "unknown"?: u64 } }`. `hidden` is present only when an `origin` filter was given and counts the frames it left out (zero counts omitted); every returned frame keeps its full-stack `index`.
- **`frame_selected`:** `{ "frame": Frame }`.
- **`images_list`:** `{ "images": [{ "path": string, "load_address": string, "role": "main_executable" | "library", "build_id": { "kind": "known", "value": string } | { "kind": "unknown" | "absent" } }] }`.
- **`help`:** `{ "commands": [{ "name": string, "aliases": string[], "summary": string, "help": string | null }] }`.
- **`locals`:** `{ "frame_index": usize, "variables": Variable[], "stop"?: u64, "notices"?: Notice[] }` ([Notices](#notices-1452)).
- **`print`:** `{ "path": string, "is_static": bool, "static_name": string | null, "variable": Variable }`.
- **`globals`:** `{ "filter": string | null, "statics": [{ "file_address": string, "address": string | null, "variable": Variable }] }`.
- **`value_children` (for `expand_value`):** `{ "handle": u64, "start": usize, "total": usize | null, "children": Variable[] }` (Rust type `ferros_protocol::payloads::ValueChildrenPage`; the wire `type` is `value_children`). Accepts CLI syntax `"<handle> [start [count]]"` or structured `{ "handle": u64, "start"?: usize, "count"?: usize }`; an expired or unknown handle fails with `stale_handle`.
- **`async_tasks_list` (for `tasks`):** `{ "runtime": string | null, "tasks": [{ "id": u64, "state": "running" | "scheduled" | "idle" | "complete" | "other", "thread_id": u64 | null, "address": string, "future": { "type_name": string, "function": string, "address": string } | null, "name"?: string, "spawn_location"?: { "file": string, "line": u32 | null, "column": u32 | null } }], "diagnostic"?: string }`. `name` and `spawn_location` are omitted when unknown (including every task on stable Tokio); `diagnostic` is omitted when every task list found was read.
- **`async_task_chains` (for `tasks --chains`, or `tasks` with `{"chains": true}`):** `{ "runtime": string | null, "groups": [{ "ids": [u64], "state": string, "function"?: string, "at"?: "file:line", "root"?: string }], "diagnostic"?: string, "stop"?: u64 }`. Tasks with the same state, root future type and await chain (coroutine type, state and `.await` position of every frame) form one group, ordered by lowest id. `function` and `at` describe the innermost `.await` in the program's own code (else the innermost frame); `at` is relative to the directory `ferros` runs in when the file is inside it; `root` is the root future's function when it differs from `function`.
- **`async_backtrace` (for `async_backtrace`, `task`, and `bt --async`):** `{ "task_id": u64, "frames": [{ "index": usize, "function": string, "coroutine_type": string, "state": { "kind": "unresumed" | "returned" | "panicked" | "other" } | { "kind": "suspended", "index": u32 }, "await_location"?: { "file": string, "line": u32 | null, "column": u32 | null }, "address"?: string, "polling"?: true }] }`. `await_location` is omitted when unknown, `address` is omitted when the coroutine is held in registers, and `polling` is omitted when `false`.

### Failure report ([#1532](https://github.com/JamalLyons/ferros/issues/1532))

`failure_report` is what one run of a test came to, in one line (`ferros_protocol::FailureReport`; the design is [failure-report-and-catch-err.md](failure-report-and-catch-err.md)). No command writes one yet: `ferros test --report` will ([#1534](https://github.com/JamalLyons/ferros/issues/1534)). It grows as the rest of v1 does: ignore an unknown field, and treat an unknown `outcome` as a test that is not known to have passed.

| Field | Type | Description |
|---|---|---|
| `version`, `kind` | `1`, `"failure_report"` | |
| `test` | `string` | The test's name; for `no_test_matched`, the filter. |
| `outcome` | `string` | `"passed"`, `"panicked"`, `"returned_err"`, `"timed_out"`, `"crashed"` or `"no_test_matched"`. |
| `exit_code` | `i32 \| null` | The status the test program exited with. `null` when it did not exit by itself (a signal, a timeout) or that is not known. It is not the status of `ferros` itself, which is `124` after a timeout. |
| `duration_ms` | `u64 \| null` | How long the program ran; `null` when not measured. |
| `attempts` | `u32` | Reserved for repeated runs. |
| `stop` | agent `stop` | Where the program stopped: the record of `view: agent`, unchanged. |
| `error_chain` | `object[]` | The last error passed up with `?`, outwards from the first place that is proven to have passed on the same one. That is where the error is from only as far as it is proven: in optimized code each `?` is a chain of its own, so the chain can start at an outer function, and a `match` starts a new one. `{ "error": string, "type"?: string, "frames": [{ "omitted_before"?: n, "function"?: string, "at"?: "file:line" }], "locals"?: AgentValue[] }`. Where a `?` converted the error, a new entry starts. `omitted_before` is how many functions are left out before that frame; on the very first frame it means that the error is from further in, and there are no `locals`. `locals` are the variables of the function in the first frame. |
| `threads` | `object[]` | `{ "thread_id": u64, "name"?: string, "frames": AgentFrame[] \| null, "bt_hidden"?: object }`: the program's own frames, `null` when the stack could not be read. What a thread waits for, or who holds a lock, is not known and has no field. |
| `task_chains` | `async_task_chains` | As the answer to `tasks --chains`. |
| `output_tail` | `string` | The end of the program's output, at most 4 KiB. Absent when there was none or it was not captured. |
| `notices` | `Notice[]` | [Notices](#notices-1452). |
| `omitted` | `object` | What was left out to keep the report small: `output` (`true` when the start of the output is missing) and a count for each list: `chain_locals`, `threads`, `thread_frames`, `task_groups`, `tasks`, `stop_frames`, `stop_values`, `notices`. `chain_locals` counts those that were not recorded too. |
| `truncated` | `bool` | `true` when anything is missing or shortened, here or already when it was recorded. |

`exit_code` and `duration_ms` are always there. Every other field after them is absent when it is empty, so a passing report is one short line:

```json
{"version":1,"kind":"failure_report","test":"storage::tests::ok_case","outcome":"passed","exit_code":0,"duration_ms":38}
```

A value that could not be read is `<unavailable: reason>`, as in a `Variable`. A text that is too long loses its middle, and `[<n> bytes cut]` stands there, with the number of bytes that are missing from the whole text. A reader that cuts a report once more with `FailureReport::truncate` does not know that number any more where the earlier mark goes as well, and `[some bytes cut]` stands there. Two operands or changes whose paths a cut made equal would be one key of their object, so the later one is left out and counted in `stop_values`.

**Size.** `FailureReport::to_line` never writes more than 2,000 tokens (`o200k_base`), whatever the values are. Each list and text has a limit: 8 frames in the error chain (the first one and the last seven), 16 threads, 8 frames of a thread, 12 groups of tasks with 16 ids, 12 frames and 24 entries of each list of variables in `stop`, 16 `locals`, 8 notices. If the report is still too long, things go in this order until it fits:

1. The start of the output, down to about 500 tokens, then the middle of long texts.
2. The variables of `stop`, then those of the error chain.
3. Outer frames of threads and groups of tasks, down to three each, then the other frames of a thread but the innermost one. Only then whole threads, down to three: the one that is missing can be the one that holds the lock.
4. The rest of the output, then the rest of the tasks and threads.
5. The outer frames of `stop`, and the frames of the error chain between the first and the last one.
6. The middle of every other text, and the notices of `stop`.
7. Only if that is not enough, the middle of: the notices, then the error at the start of the chain and the `detail` of `stop` (a panic's message), then the test's name. The `outcome` stays.

`ferros-protocol` has no tokenizer. It counts with an upper bound that follows from how the tokenizer works (`failure_report::estimated_tokens`), about 2.5 times the real number for plain text. So a report can lose something although it has fewer than 2,000 tokens: of plain output, about 2.5 KiB stay when there is little else. `crates/ferros-tests/tests/portable/failure_report.rs` checks the bound and the limit with the tokenizer itself.

### Cross-surface consistency ([#669](https://github.com/JamalLyons/ferros/issues/669))

The REPL, batch `--json`, interactive JSON lines, `ferros rpc` and `ferros dap` agree on four points:

1. **Detach policy: a launched process can be detached everywhere.** `detach` (REPL, `--json`, `ferros rpc`) releases a launched process as well as an attached one, and it keeps running, as DAP's `disconnect` with `terminateDebuggee: false` does and as gdb and lldb do. `Session::detach_with` works on either ownership: it restores every trap, then the backend releases the task. Ending the session another way still differs by ownership: `quit`, the end of input and DAP's default `disconnect` kill a launched process and detach an attached one. Leaving the process stopped (`detach --suspended`, DAP's `suspendDebuggee`) needs a process that stays stopped after ferros exits: an attached one, or a launch in a session of its own (DAP launches with `ProcessGroup::NewSession`, #535). A CLI launch is in a new group of ferros's own session (`ProcessGroup::New`, for terminal job control), so once ferros exits the kernel would send that orphaned, stopped group `SIGHUP` and end the program. `--suspended` is therefore refused for it with `invalid_argument`. A detached launch whose output ferros captured (`--json`, `ferros rpc`, `--capture-output`, DAP) keeps running after ferros exits: on detach the platform's `OutputHandoff` gives each pipe to a reader that outlives ferros (on macOS a `/bin/cat` in its own process group, reading into `/dev/null`), so later writes do not fail with `SIGPIPE` or `EPIPE` and are discarded (#749). One that shares ferros's terminal keeps writing to it.
2. **Continue response: one rule per execution model, not per command.** Batch `--json` (`--batch`, `-c`) runs one command at a time to completion, so `continue`, `run` from entry, `next`, `step`, `finish` and `stepi` answer `type: "stop"`. The interactive loops (JSON lines without a script, `ferros rpc`) must keep serving `interrupt`, `status` and breakpoint edits while the program runs, so the same commands answer `type: "status"` (`state: "running"`, `at_entry: false`) at once and the stop follows as a `stopped` or `exited` event; DAP likewise answers `continue`/`next`/`stepIn`/`stepOut` at once and sends a `stopped` event. These are not unified: answering `stop` in the loops would block the loop until the program stops, and dropping the `stop` answer from batch mode would leave a script with no reply that carries the stop. "One stop record per stop" holds in both: in batch mode the stop is the response and no `stopped` event; in the loops it is the event. Clients tell the two apart by the mode they started, never per command.
3. **Address format: one per surface.** JSON contract v1 (`--json`, `ferros rpc`) writes every address unpadded (`"0x100003f40"`, `ferros_protocol::HexAddress`). DAP pads every address it writes to 16 digits (`instructionPointerReference`, register `value`s: `"0x0000000100003f40"`, `crates/ferros/src/dap/inspect.rs` `address`), the fixed width DAP clients' disassembly and register views line up on, and the form the REPL's register, memory and backtrace text uses. The REPL's stop line (`stopped: ... at 0x100003f40`) uses the JSON form. A value's summary text (a pointer printed inside a value) is the engine's and is the same on every surface.
4. **Payload naming.** The `value_children` response payload is `ferros_protocol::payloads::ValueChildrenPage`: a page of a node's children. `ferros_core::values::ValueChildren` stays the engine's "this node has children" descriptor (handle, kind, count). Only the Rust type was renamed; the wire `type` (`value_children`, from `ResponseData::ValueChildren`) and the fields are unchanged, so no golden file changed and contract v1 stays at `version: 1`.

`crates/ferros-tests/tests/native/cli_json.rs` (`detach_releases_a_launched_program_which_runs_on`, `continue_answers_stop_in_batch_and_status_then_stopped_interactively`), `dap.rs` (`disconnect_without_terminate_leaves_a_launched_program_running`) and `dap_inspect.rs` (16-digit `instructionPointerReference` and registers) hold these.

---

## JSON-Lines and JSON-RPC Stdio Framing

Both machine CLI modes share the same `ferros-protocol` response, event, and error types and enable debuggee stdio capture by default:

### 1. `--json` Batch and Interactive JSON-Lines

- **Batch / command mode (`ferros launch --json --batch <FILE>` / `-c <CMD>` or `ferros attach --json ...`):**
  - Prints the initial `"launched"` or `"attached"` event on stdout.
  - Runs each command in order without prompts. Emits interleaved `"output"` / async events as they occur, followed by one `"response"` or `"error"` JSON line per command.
  - Exits with status `1` if any command failed, `0` otherwise.
- **Interactive JSON-lines mode (`ferros launch --json <prog>` or `ferros attach --json <pid>` with no `--batch`/`--command`):**
  - Reads one JSON request line per `\n` from stdin via a dedicated reader thread (`crates/ferros/src/rpc/`).
  - Writes one JSON envelope line per `\n` to stdout (one loop owns stdout, so asynchronous events never interleave mid-line with responses).
  - Requests (`interrupt`, `status`, `break`, `kill`) can arrive and execute while the target is running. Resuming commands answer `status` (`state: "running"`) at once; their stop is a `stopped` or `exited` event (section 3).

### 2. JSON-RPC 2.0 Stdio Loop (`ferros rpc`)

Owner decision 2 puts the JSON-RPC stdio loop under the `--json` work; its entry point is the `ferros rpc` subcommand, not a `--json` flag value. `--json` alone selects JSON-lines.

Invoked as `ferros rpc launch [options] <program> [args...]` or `ferros rpc attach <pid>` ([#457](https://github.com/JamalLyons/ferros/issues/457)):

- **Framing:** Newline-delimited JSON-RPC 2.0 objects on stdin and stdout (one JSON object per `\n`-terminated line).
- **Requests:** `{ "jsonrpc": "2.0", "id": 1, "method": "break", "params": { "args": "main.rs:10" } }` (or `"params"` matching structured command arguments).
- **Success response:** `{ "jsonrpc": "2.0", "id": 1, "result": { "version": 1, "type": "breakpoint", "data": { ... } } }`.
- **Error response:** `{ "jsonrpc": "2.0", "id": 1, "error": { "code": -32008, "message": "No breakpoint with id 99", "data": { "version": 1, "code": "breakpoint_not_found", "detail": { "breakpoint_id": 99 } } } }`.
- **Asynchronous notifications (no `id`):** `{ "jsonrpc": "2.0", "method": "event/stopped", "params": { "version": 1, ...Stop... } }`, and similarly `event/launched`, `event/attached`, `event/continued`, `event/exited`, `event/output`, `event/output_dropped`, `event/breakpoint`, `event/log`, `event/log_report`.
- **Resilience:** Malformed JSON on stdin returns a `-32700` Parse Error response (`id: null`) and keeps the session alive.

### 3. As implemented ([#457](https://github.com/JamalLyons/ferros/issues/457))

Both interactive framings are one loop in `crates/ferros/src/rpc/` (`wire.rs` holds the two framings). A reader thread sends stdin lines over a channel; the loop owns the controller and stdout, and between requests writes the controller's queued events, so every output line is one whole object.

- **Requests:** JSON lines take `args` as the CLI string or `{"args": "..."}`; JSON-RPC takes `params` as `{"args": "..."}`, `["..."]`, `[]` or absent. Either takes the structured objects of [Structured arguments](#structured-arguments) for `break`, `delete`, `enable`, `disable`, `memory`, `disassemble`, `backtrace`, `print` and `expand_value`; `wire.rs` passes such an object on unparsed and the command decodes it. `method`/`command` is any command name or alias; the reply names the canonical command.
- **Resuming commands** (`continue`, `run` from the entry stop, `next`, `step`, `finish`, `stepi`) resume and answer at once with a `status` payload (`state: "running"`, `at_entry: false`; batch `--json` answers `stop` instead, see [Cross-surface consistency](#cross-surface-consistency-669)). Their stop is reported once, as a `stopped` or `exited` event after the answer (no request is waiting on it, per "One stop record per stop").
- **`interrupt` while running** is answered with the `stop` it caused when that stop arrives (the stop is not also an event); while stopped it answers `status`.
- **`kill`, `quit` and `detach`** answer with their `stop` / `quit` payload; the `exited` the controller publishes for them is not repeated as an event. The end of stdin releases the process as `quit` does, with no reply, and an `interrupt` still waiting for its stop gets none either.
- **Breakpoint edits during a step:** while a `next`, `step`, `finish` or `stepi` started by the loop is still running, `break`, `delete`, `enable` and `disable` fail at once with `not_stopped`. The loop's controller is spawned with `StepEditPolicy::Reject` (`ControllerOptions::step_edits`), so it refuses such an edit (`DebuggerError::EditDuringStep`) instead of holding it until the step stops (see Live breakpoint edits): the loop would wait for that answer, serving no `interrupt` or `quit` meanwhile, and a step over a call that blocks may never stop. Send `interrupt` first, or wait for the step's `stopped` event. Under `continue`, edits work while the program runs.
- **Order:** events published before a request line is served (a stop that arrived meanwhile) are written before that request's reply; events a request caused before its stop (`continued`, output drained by a kill) precede its reply; a stop published after the request follows the reply.
- **JSON-RPC notifications** (no `id`) run and get no reply, not even an error, including a notification rejected for bad `params`. A notification never owns a stop: the stop or exit an `interrupt` or `kill` notification causes is written as a `stopped` or `exited` event. `"id": null` is a request answered with `id: null`. A non-integer, non-string id is `invalid_request` (`-32600`) with `id: null`, as is any invalid request whose notification status cannot be told (no `"jsonrpc": "2.0"`).
- **Exit status:** `0` unless reading stdin, writing stdout, or the final release failed; failed requests are reported in band only. `SIGTERM` and `SIGHUP` release the process as `quit` does, write nothing more, and exit with 143 and 129, in every CLI front end but the terminal UI and in `ferros dap` ([#1389](https://github.com/JamalLyons/ferros/issues/1389)).

---

## First DAP Scope (`ferros dap`)

`ferros dap` runs as a subcommand of the signed `ferros` binary so macOS debugging entitlements work out of the box. It uses standard DAP `Content-Length: <bytes>\r\n\r\n<UTF-8 JSON>` framing over stdin/stdout (with an optional `--port <PORT>` TCP listener for adapter debugging) and hand-written `serde` structs in `crates/ferros-protocol/src/dap/`.

### Capabilities Reported in `initialize`

`capabilities()` in [`crates/ferros/src/dap/lifecycle.rs`](../../crates/ferros/src/dap/lifecycle.rs) is the source of this table. Every boolean is sent, the `false` ones too.

| Capability | Value | Notes |
|---|---|---|
| `supportsConfigurationDoneRequest` | `true` | Client finishes initial breakpoints before execution begins. |
| `supportsFunctionBreakpoints` | `true` | Maps to `BreakpointLocation::Function`. |
| `supportsTerminateRequest` | `true` | Maps to `kill` (`SIGKILL`). Not a graceful shutdown. |
| `supportsEvaluateForHovers` | `true` | Evaluates `values::Path` expressions in a frame ([#460](https://github.com/JamalLyons/ferros/issues/460)). |
| `supportsSingleThreadExecutionRequests` | `false` | `continue` resumes all threads; `next`/`stepIn`/`stepOut` step the requested thread while suspending peers. |
| `supportsConditionalBreakpoints` | `true` | A value condition, `<path> <op> <literal>`, on a source or function breakpoint. |
| `supportsHitConditionalBreakpoints` | `true` | `<n>`, `== <n>`, `>= <n>` or `% <n>`. |
| `supportsLogPoints` | `true` | `logMessage` on a source breakpoint; the program does not stop. |
| `supportsDataBreakpoints` | `false` | `setDataBreakpoints` is not implemented. The engine has watchpoints (REPL and terminal UI `watch`). |
| `supportsSetVariable` | `false` | Inspection is read-only. |
| `supportsSetExpression` | `false` | Inspection is read-only. |
| `supportsRestartRequest` | `false` | There is no `restart` request. |
| `supportsStepBack` | `false` | No reverse debugging. |
| `supportsDisassembleRequest` | `true` | Fixed-width backward decoding from `instructionOffset`; unreadable rows are `invalid` placeholders ([#1008](https://github.com/JamalLyons/ferros/issues/1008)). |
| `supportsReadMemoryRequest` | `false` | Not implemented (`memory` in the other front ends). |
| `supportsWriteMemoryRequest` | `false` | Not implemented. |
| `supportsSteppingGranularity` | `false` | DAP stepping is by source line (`stepi` in the other front ends). |
| `supportsExceptionInfoRequest` | `true` | Describes the current stop's panic (`exceptionId: "rust-panic"`, `breakMode: "always"`), error passed up with `?` (`"error_propagated"`, `breakMode: "always"`), signal or fault (`"signal"`/`"fault"`, `breakMode: "unhandled"`), with the `stopped` event's `text` as `description` ([#592](https://github.com/JamalLyons/ferros/issues/592)). |
| `supportSuspendDebuggee` | `true` | `disconnect` with `suspendDebuggee` detaches the process and leaves it job-control stopped ([#531](https://github.com/JamalLyons/ferros/issues/531)). A launched one too ([#535](https://github.com/JamalLyons/ferros/issues/535)): `launch` starts it in a session of its own (`ProcessGroup::NewSession`), so the adapter's exit does not orphan its group and the kernel sends it no `SIGHUP`. |
| `exceptionBreakpointFilters` | `[{"filter": "rust-panic", "label": "Rust panic"}]` | Maps to `Controller::set_break_on_panic` ([#592](https://github.com/JamalLyons/ferros/issues/592)). |
| `breakpointModes` | `[{"mode": "hardware", "label": "Hardware", "description": "...", "appliesTo": ["source"]}]` | A source or function breakpoint with `mode: "hardware"` is a hardware execution breakpoint (`Session::set_hardware_breakpoint`, [#1088](https://github.com/JamalLyons/ferros/issues/1088)); an unknown mode is reported unverified. |

There is no adapter capability for paging `variables`: `supportsVariablePaging` is a client capability sent in `initialize`. The adapter always honours `start` and `count`, and an omitted or zero `count` returns every child, as the spec requires. Values with children, and the Statics scope, report their child count in `indexedVariables` or `namedVariables` so a client can page.

### Requests and Events by Epic Task

#### 1. Transport, Lifecycle, Threads, and Events ([#458](https://github.com/JamalLyons/ferros/issues/458))

- **Requests:**
  - `initialize`: returns the capability table above (each capability whose request a later task adds stays `false` until that task) and emits the `initialized` event once ready for configuration requests.
  - `launch`: parses `program`, `args`, `cwd`, `env`, `stopOnEntry`, `signals` (`{ "SIGCHLD": "stop" | "pass" }`; `attach` takes it too); enables stdio capture (`StdioCapture`), launches stopped at entry, and holds release until `configurationDone`.
  - `attach`: attaches by `pid`. The process stops wherever it was (there is no entry point) and stays stopped through configuration; `configurationDone` resumes it. `stopOnEntry` applies to `launch` only.
  - `configurationDone`: finishes startup configuration; resumes if `stopOnEntry` is false, or emits `stopped` (`reason: "entry"`) if `stopOnEntry` is true.
  - `threads`: queries controller thread list and maps `ThreadId::raw()` to DAP `Thread { id: i64, name }`.
  - `disconnect`: ends debug session (kills launched target if `terminateDebuggee` is true/default, otherwise detaches it, launched or attached, as the CLI's `detach` does; with `suspendDebuggee` the detached target stays stopped, state `T`, until something sends it `SIGCONT`, whether it was attached or launched). The program's remaining `output`, its `exited` and `terminated` are written before the response.
  - `terminate`: kills the launched target with `SIGKILL` (same as `kill`; there is no graceful shutdown in Phase 3).
  - Any unsupported request returns a DAP response with `success: false` and a clear error `message`.
- **Events:**
  - `initialized`: emitted after `initialize` response.
  - `stopped`: emitted on entry (if `stopOnEntry`) and whenever the controller reports a non-terminal stop (`allThreadsStopped: true`, `threadId` set when known).
  - `continued`: emitted when execution resumes. `allThreadsContinued: true` for `continue` and `run` from entry; for `next`/`stepIn`/`stepOut`, `allThreadsContinued: false` with `threadId` set to the stepped thread, since peers stay suspended.
  - `exited`: emitted with `exitCode` on `StopEvent::Exited`. `StopEvent::Killed` has no exit code, so it emits no `exited` event, only `terminated`, after a `console` output line with its `detail` when it has one.
  - `terminated`: emitted after process exit/kill and stdio drain.
  - `output`: emitted for captured debuggee output (`category: "stdout" | "stderr"`, `output: text`).

#### 2. Breakpoints and Execution Control ([#459](https://github.com/JamalLyons/ferros/issues/459))

Requires [#449](https://github.com/JamalLyons/ferros/issues/449), [#452](https://github.com/JamalLyons/ferros/issues/452), and [#458](https://github.com/JamalLyons/ferros/issues/458).

- **Requests:**
  - `setBreakpoints`: DAP sends the complete breakpoint list for one `Source.path`. The adapter diffs that list against the controller's existing `LogicalBreakpoint`s for that path—removing deleted lines and adding new `file:line` breakpoints (the DAP `column` is ignored: `BreakpointLocation::Line` has no column) (using the controller's live interrupt-apply-resume path if running)—and returns each DAP `Breakpoint` with `id`, `verified`, resolved `line`, and `message` if pending.
  - `setFunctionBreakpoints`: replaces function breakpoints by diffing `LogicalBreakpoint`s for `BreakpointLocation::Function` and returning `verified` status.
  - `setExceptionBreakpoints`: `filters: ["rust-panic"]` turns break-on-panic on, `filters: []` (editors send this unconditionally during startup) turns it off; any other filter is rejected and changes nothing. Kept across launches and applied to each new controller; refused while a step runs, like a breakpoint edit ([#592](https://github.com/JamalLyons/ferros/issues/592)).
  - `continue`: resumes all threads and emits `continued`.
  - `next`: calls explicit-`ThreadId` `step_over` ([#449](https://github.com/JamalLyons/ferros/issues/449)) for `arguments.threadId`.
  - `stepIn`: calls explicit-`ThreadId` `step_into` ([#449](https://github.com/JamalLyons/ferros/issues/449)) for `arguments.threadId`.
  - `stepOut`: calls explicit-`ThreadId` `step_out` ([#449](https://github.com/JamalLyons/ferros/issues/449)) for `arguments.threadId`.
  - `pause`: sends controller `interrupt`; emits `stopped` with `reason: "pause"`.
- **Events:**
  - `breakpoint`: emitted with `reason: "changed"` when pending breakpoints resolve at launch/image load, or the program is replaced (`exec`).
- **Stop-reason mapping (`StopEvent` → DAP `stopped.reason`):**
  - `StopEvent::Breakpoint` → `"breakpoint"` (`hitBreakpointIds` holds the single id `breakpoint_hit()` returns: the lowest enabled id at that pc)
  - `StopEvent::SingleStep` → `"step"`
  - `StopEvent::Interrupted` → `"pause"`
  - `StopEvent::Signal` / `StopEvent::Fault` → `"exception"` (with `text` naming the signal, `"signal 11 (SIGSEGV)"`, or saying what the fault could not access or that the stack is used up)
  - `StopEvent::Panic` → `"exception"` (with `text` `"panic: <message>"`, or `"panic"` without a decoded message)
  - `StopEvent::ErrorPropagated` → `"exception"` (with `text` `"error passed up with ?: <error>"`, or without the error when it could not be read). No DAP request turns these stops on.
  - `StopEvent::Watchpoint` → `"data breakpoint"` (an editor cannot set a watchpoint, so this server does not reach it)
  - `StopEvent::Exec` → `"exec"` (with `text` `"new program <path>"` when the path is known)
  - Initial `stopOnEntry` stop → `"entry"`
  - `StopEvent::Other` → `"pause"`, with the raw reason string in `text`
  - `StopEvent::Exited` and `StopEvent::Killed` send no `stopped` event (see Events above)

As implemented ([#459](https://github.com/JamalLyons/ferros/issues/459)):

- `crates/ferros/src/dap/breakpoints.rs` keeps a table of the client's breakpoints with stable DAP ids. Breakpoints set before `launch`/`attach` are reported unverified (`"the program has not started"`), then set on the new controller once the process is stopped at its start; each that changed is reported with a `breakpoint` event (`reason: "changed"`) after the `launch` response. A source line asked for again keeps its id and traps. At each stop, a breakpoint whose resolution changed is reported with a `breakpoint` event before `stopped`.
- A breakpoint whose `condition`, `hitCondition` or `logMessage` does not parse is reported unverified with a message and never set.
- **Breakpoint edits during a step:** while a `next`, `stepIn` or `stepOut` the adapter started is still running, `setBreakpoints` and `setFunctionBreakpoints` fail at once (`success: false`, `"cannot 'setBreakpoints' while a step runs; wait for its stop or send 'pause' first"`). The reason is the rpc loop's (see Breakpoint edits during a step there): the adapter's controller uses `StepEditPolicy::Reject`, since a held edit would leave the server thread waiting, serving no `pause` or `disconnect`. The controller decides: the step ends at its stop, even one not yet forwarded; under `continue`, edits work while the program runs.
- **A removal that fails:** the response still lists only the breakpoints asked for, and the edits that succeeded stay applied. The breakpoint whose trap could not be removed keeps its DAP id: the failure is written to the Debug Console (an `output` event) and the breakpoint is announced with a `breakpoint` event (`reason: "new"`), both after the response, so a later `hitBreakpointIds` names an id the client knows. If reading the breakpoints back after the edit fails, the response reports what the edit returned and the failure goes to the Debug Console.
- `next`, `stepIn` and `stepOut` use `ResumeMode::StepOverThread`, `StepIntoThread` and `StepOutThread` (`Session::step_over_for` and relatives) for `arguments.threadId`; the selected thread is not changed first.
- `stopped` carries `description`, the function and `file:line` of the stop as the REPL prints it, and, for a breakpoint stop, `hitBreakpointIds` with the client's id. A stop that names no thread (a pause) names the last focus thread.
- `pause` while stopped does nothing (the controller's `interrupt` is a no-op then).

#### 3. Stack, Scopes, Variables, and Evaluate ([#460](https://github.com/JamalLyons/ferros/issues/460))

Requires [#449](https://github.com/JamalLyons/ferros/issues/449), [#450](https://github.com/JamalLyons/ferros/issues/450), and [#458](https://github.com/JamalLyons/ferros/issues/458).

- **Stop-scoped handle table:** All DAP `frameId` (`i64`) and `variablesReference` (`i64`, > 0) handles are allocated per stop and invalidated on any resume/step. Any request presenting a stale handle from an earlier stop returns `success: false` (`stale_handle`), never stale data.
- **Requests:**
  - `stackTrace`: queries explicit-`ThreadId` `stack_trace_with_registers` (backed by the per-stop stack cache from [#449](https://github.com/JamalLyons/ferros/issues/449)), applies `startFrame`/`levels` slicing, assigns stop-scoped `i64` frame IDs mapped to `FrameId`, and returns `StackFrame` entries with `source` (`SourceLocation::file`), `line`, `column`, `instructionPointerReference` (`pc`), and `presentationHint: "subtle"` for unsymbolicated frames. Inlined frames are ordinary DAP frames whose `name` ends in ` [inlined]`, matching `backtrace`; `"label"` is not used.
  - `scopes`: for a `frameId`, returns three DAP `Scope` entries with stop-scoped `variablesReference` handles:
    1. **Locals** (`presentationHint: "locals"`, `expensive: false`): frame arguments and local variables.
    2. **Statics** (`expensive: true`): main-executable statics (`Session::statics`).
    3. **Registers** (`presentationHint: "registers"`, `expensive: false`): registers for that frame. Frame 0 uses named `Registers`; deeper frames have only `FrameRegisters`, an array indexed by DWARF register number, so #460 adds a per-architecture DWARF-number-to-name table for this scope.
  - `variables`: expands a `variablesReference` handle (scope root or lazy value-tree node from [#450](https://github.com/JamalLyons/ferros/issues/450)), honoring `start` and `count` paging for collections (`Vec`, slices, maps, structs, enums) and returning child `Variable` entries with `name`, `value`, `type`, and nested `variablesReference` (`0` for leaves).
  - `evaluate`: `handle <signal> [stop | pass]` runs that command, also while the program runs. Any other expression: parses `arguments.expression` with `values::Path` in the context of `arguments.frameId` (locals first, then static fallback, identical to `print <path>`), returning `result`, `type`, and an expandable `variablesReference` if the resulting value has children. Supports `"hover"`, `"watch"`, and `"repl"` contexts without mutating target state.

As implemented ([#460](https://github.com/JamalLyons/ferros/issues/460)):

- `crates/ferros/src/dap/handles.rs` holds the stop-scoped table. Ids come from one counter that is never reset, so an id is never reused. The table belongs to the engine stop named by the controller's `Status::stop_generation`, which every stop raises (internal ones that publish no event included), so ids of an earlier stop are stale however events are ordered. It is also cleared when a process starts, when `continue` or a step resumes, and on every `continued` and end of the process the server forwards. The server forwards pending controller events before it serves each request, so a request never runs ahead of a published stop. A stale id fails with a message starting `stale_handle:`; `variablesReference: 0` fails as an invalid reference.
- The handlers (`crates/ferros/src/dap/inspect.rs`) use typed controller requests that name a thread and frame explicitly, so the session's selected thread and frame are never changed: `StackTrace`, `ThreadRegisters`, `FrameRegisters`, `FrameNodes`, `StaticNodes`, `ExpandValue` and `EvaluateNode` (`crates/ferros-controller/src/`). `StaticNodes` takes `start` and `count` and reads only that slice (`Session::statics_page`); the Statics scope reports the total as `namedVariables`, and statics already built in a stop are reused.
- `stackTrace` unwinds enough frames to cover `startFrame + levels` (an omitted `levels` is one 256-frame page, the `backtrace` default), rounded up to whole 256-frame pages and capped at 4096 frames. `totalFrames` is that unwind's length when it finished short of its budget, and is omitted when the unwind filled the budget so a client keeps paging; a page past 4096 frames is empty. A frame without a symbol is named `??`.
- The Registers scope of frame 0 lists the thread's registers in the order and with the names of the `registers` command (`pc`, `sp`, `fp`, `lr`, `cpsr`, `x0`..`x28`). A caller frame lists the registers its unwind recovered (`pc`, `sp`, `fp`, `lr`, then `x0`..`x28`), named from their AArch64 DWARF numbers; on another architecture they are named `r<N>` by DWARF number.
- A value with children reports its count as `indexedVariables` (elements, map entries) or `namedVariables` (fields, a pointee); `variables` honours `filter`, `start` and `count`; an omitted or zero `count` returns every child, fetched from the engine `values::tree::MAX_PAGE` at a time.
- `evaluate` without a `frameId` uses the selected thread and frame.
- `initialize` refuses `linesStartAt1: false` and `columnsStartAt1: false`.

#### 4. Disassembly ([#1008](https://github.com/JamalLyons/ferros/issues/1008))

- `disassemble` (`crates/ferros/src/dap/disassemble.rs`): the first row is at `memoryReference + offset + instructionOffset * width`, where `width` is the fixed instruction length (4 bytes on arm64; an instruction set without a fixed length is refused), and each row is one `width` further on, so rows before the address need no backward decoding. `memoryReference` is a stack frame's `instructionPointerReference` (hex) or a decimal address.
- The response always has `instructionCount` rows (at most 16384). A row whose memory cannot be read, or that lies outside the address space, is `{"address", "instruction": "??", "presentationHint": "invalid"}`. Rows are decoded with the controller's `Disassemble` request, 4096 at a time; a range the target cannot read is halved until each unreadable instruction stands alone. Only a backend (read) error makes a placeholder; any other error fails the request.
- A decoded row has `address` (16 padded hex digits), `instructionBytes` (spaced lowercase hex, trap bytes hidden), `instruction` (mnemonic and operands), `symbol` (the function's display name) and, with debug information, `location`, `line` and `column`.

---

## Out of Scope for Phase 3

The following items were excluded from Phase 3 ([#362](https://github.com/JamalLyons/ferros/issues/362)). Several shipped later, among them the terminal UI, conditional breakpoints, logpoints, hardware breakpoints, watchpoints and async debugging. What v0.1 leaves out is in [Known issues](../guide/known-issues.md).

- **Terminal UI:** Out of Phase 3. It is a later epic in `crates/ferros/src/tui/` ([`docs/design/tui.md`](tui.md)). The parked `crates/ferros-ui` crate is deleted.
- **Custom desktop GUI:** Out of scope.
- **Full Rust expression evaluation:** Operators, function calls, and MIR interpretation wait for the `ferros-mir` epic; Phase 3 evaluates `values::Path` only.
- **Advanced breakpoints:** Conditional breakpoints, hit-count conditions, logpoints, hardware breakpoints, and data breakpoints/watchpoints.
- **DAP inspection/mutation extras:** `setVariable`, `setExpression`, `readMemory`, `writeMemory`, `restart`, and `stepBack`.
- **Target `stdin` forwarding from editors/RPC:** Launched debuggees in JSON/RPC/DAP modes use `StdioSpec::Null` or `--stdin FILE`; interactive terminal input stays `--terminal` in the plain REPL.
- **TCP transport for JSON-RPC:** `ferros rpc` is stdio-only (`ferros dap` allows optional `--port` for adapter debugging).
- **Linux and Windows backends:** `ferros-core` and `ferros-protocol` stay OS-neutral, while macOS remains the only implemented backend in Phase 3.
- **Async task/future debugging:** Phase 4 (depends on Phase 2 and a separate future epic).
