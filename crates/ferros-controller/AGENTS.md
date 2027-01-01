# ferros-controller map

The `Controller` front ends (REPL, JSON-lines, `ferros rpc`, `ferros dap`) hold instead of a `Session`. Depends on `ferros-core` only; no platform crate depends on it. Root [`AGENTS.md`](../../AGENTS.md) Conventions bind here: `just check-boundary` holds this crate to core's rules (no OS crate, no OS `cfg`, no `unsafe`, no object-file format). This file only says where each file is. Module docs carry the contracts.

Open first: `src/lib.rs` (policy, events, and the `ferros-core` types the API exposes), then `src/handle.rs` (`Controller`).

Dropping a `Controller` kills a launched program and detaches a stopped attached one; a running attached program is interrupted and detached by `Session`'s drop. `Requester::shutdown` does the same from another thread.

## `src/`
- `lib.rs`: crate docs (policy, events, captured output, shutdown), the "Core types in this API" list that `platform_boundary.rs` checks the CLI's `ferros_core` imports against, and the re-exports.
- `types.rs`: `Target`, `ControllerOptions`, `ResumeMode`, `Released`, `BreakpointEdits`, `Status`, `SessionTask` (`test-util`), `Request`, `Stamped`, `Response`, `ControllerEvent`, `RunOutcome`.
- `handle.rs`: `Controller`, `Interrupter`, `Requester`, and the request channel. `with_session` is `test-util` only.
- `worker.rs`: worker thread that owns `Session`.
- `inspect.rs`: typed inspect and edit payloads (`RenderedValue`, `Evaluation`, `StopDetails`), and the page of recorded error chains a `Request::ErrorChains` gets.
- `notices.rs`: `Notice` and `NoticeCode`, the warnings that go with a message (the process, a stop, a frame's variables), the stale-source and variable-information checks, the texts about an error recording (`Notice::for_error_catch`, `Notice::for_short_error_chain`), `MissingSources` (one notice per source file not found), `Compiler` (the once-per-process compiler notice), and the worker's store of what tests add. `NoticePlace` is `test-util` only.
- `observe/`: cross-stop frame snapshot cache, delta diffing, and pinned expressions (`mod.rs`, `diff.rs`, `pins.rs`, `tests.rs`).
- `events.rs`: bounded event queue.
- `stdio.rs`: reader threads for captured program output (`Output`, `OutputStream`). The traits a platform implements (`StdioCapture`, `StreamProbe`) are in `ferros-core/src/backend/capture.rs` and re-exported here.
- `breakpoints.rs`: breakpoint edits, and setting what panics and errors do (`SetBreakOnPanic`, `SetErrorCatch`), while the target runs.
- `deadline.rs`: the time limit of a run (`Request::ResumeWithDeadline`, `Controller::run_until_stop_or_deadline`); the worker acts on it between its waits (`Worker::meet_deadline`).

## Snapshots
- `public-api.txt` and `public-api.default.txt`: this crate's public API, checked by `just public-api`.
