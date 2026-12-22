# 0004. Frame and variable identity across stops for delta reporting

- Status: Accepted
- Date: 2026-12-21
- Accepted: owner decision 2026-12-22
- Tracking: [#1273](https://github.com/JamalLyons/ferros/issues/1273), [#1274](https://github.com/JamalLyons/ferros/issues/1274) (sub-issues of [#1259](https://github.com/JamalLyons/ferros/issues/1259))
- Related: [Epic #1259](https://github.com/JamalLyons/ferros/issues/1259) (More debugging insight per token for coding agents, criterion C6), [#1268](https://github.com/JamalLyons/ferros/issues/1268) (stop generation on stop and stop-scoped payloads), [#1272](https://github.com/JamalLyons/ferros/issues/1272) (stop bundle and agent view), [#1274](https://github.com/JamalLyons/ferros/issues/1274) (owner acceptance), [#1275](https://github.com/JamalLyons/ferros/issues/1275) (delta stops and pinned expressions), [ADR 0001](0001-object-file-boundary.md)

## Context

In the baseline audit for epic [#1259](https://github.com/JamalLyons/ferros/issues/1259), stepping 20 lines with `locals` cost ~11.7k tokens because ~90% of each `locals` response was unchanged from the previous stop. Delta stops ([#1275](https://github.com/JamalLyons/ferros/issues/1275)) aim to cut that session to ~1.4k tokens (~52 tokens per step) by reporting only what changed since a named base stop.

Two prerequisites already exist in the codebase:

1. **Stop generation**: [#1268](https://github.com/JamalLyons/ferros/issues/1268) exposed `Session::stop_generation` on `Stop` (`stop: Option<u64>` in `crates/ferros-protocol/src/stop.rs`), giving every stop a monotonic id that a delta can cite as its `base`.
2. **Old/new wire convention**: `WatchpointHit` (`crates/ferros-protocol/src/watchpoint.rs`, attached to `Stop.watchpoint` in `crates/ferros-protocol/src/stop.rs`) already reports a changed value as formatted `old` and `new` strings.

What is missing is a stable **frame identity** and **variable identity** that survive stepping:

- `FrameId::from_parts(thread, depth, inline_depth, pc, sp)` (`crates/ferros-core/src/types/stack.rs`) hashes `pc` and `sp`. Because `pc` changes on every step (and `sp` can move during prologues, epilogues, or dynamic stack allocations), `FrameId` changes on every stop and cannot match "the same frame" across stops.
- `Session::frame_variables_for` (`crates/ferros-core/src/session/variables.rs`) returns a flat `Vec<Variable>` per stop. Rust code routinely shadows local names (`let x = ...; let x = ...;`), and optimized or unoptimized code moves variables between registers, stack slots, and constants across instructions.
- `ValueHandle` (`crates/ferros-core/src/values/tree.rs`, `crates/ferros-core/src/session/value_tree.rs`) is scoped to one `stop_generation` and invalidated on resume or any target memory/register write, so handles cannot act as cross-stop keys.

Any design must also preserve the crate boundary ([ADR 0001](0001-object-file-boundary.md)): `ferros-core` remains platform-neutral, format-neutral, and stateless across stops, while `ferros-controller` owns the cross-stop snapshot cache and diffing. All protocol additions must be additive to contract v1 (`skip_serializing_if`, opt-in `--delta`).

## Options considered

### 1. Frame identity across stops

- **Option 1A — Reuse `FrameId` or `(thread, sp)`**: Rejected. `FrameId` hashes `pc` and `sp`, so it never matches across a step. `(thread, sp)` fails whenever `sp` shifts within a frame (prologue/epilogue, stack-passed arguments, `alloca`) and cannot distinguish inline frames that share one physical `sp`.
- **Option 1B — `(thread, function, cfa)` with inline scope**: Chosen.
  - `FrameRegisters::cfa()` (`crates/ferros-core/src/types/stack.rs`) already exposes the Canonical Frame Address computed by the unwinder from DWARF CFI or frame-record unwind hints (`crates/ferros-core/src/symbols/unwind/mod.rs`). Unlike `sp`, a physical frame's CFA is constant for the lifetime of the call and distinguishes recursive invocations of the same function on the same thread.
  - Pairing `thread` (`ThreadId`), `cfa` (`Address`), and the frame's function/scope identity uniquely identifies both physical frames and synthesized inline frames without changing `FrameId`'s existing UI semantics.

### 2. Variable identity across stops

- **Option 2A — `(frame_key, name)`**: Rejected. Rust lexical shadowing (`let x = parse(s); let x = x + 1;`) produces two distinct bindings with the same name in the same function. Name-only keying would conflate a shadowing binding with a mutation of the outer binding.
- **Option 2B — `(frame_key, address)`**: Rejected. Register-located variables, constant-folded values, ZSTs, and temporarily optimized-out variables have `address: None`, and a variable spilled from a register to the stack (or promoted back) would look like `gone` + `new` instead of a single variable.
- **Option 2C — `(frame_key, name, die_offset)`**: Chosen. `Variable::die_offset()` (`crates/ferros-core/src/values/scope.rs`) already exposes the section-relative `.debug_info` offset of the variable's DIE (using the abstract DIE when no concrete instance exists) as a format-neutral `u64`. Each lexical binding has its own DIE offset, and storage location (`ValueLocation`) is excluded from the key so register/stack/constant transitions preserve identity.

### 3. Diff granularity for composite values

- **Option 3A — Flat top-level summary diff only (depth 0)**: Simple and cheap, but mutating one field of a medium struct reprints the entire struct's `old` and `new` summaries on every step.
- **Option 3B — Recursive full-tree diff**: Rejected. Automatically expanding nested structs, pointers, and collections on every step would trigger unbounded target memory reads and risk the same context floods epic [#1259](https://github.com/JamalLyons/ferros/issues/1259) is fixing (such as the 160k-token `HashMap` expansion).
- **Option 3C — Bounded shallow diff (depth 1 for small structs/tuples/enums) with parent + handle fallback**: Chosen. Gives field-level `state.count: 1 -> 2` diffs for ordinary structs while capping per-step reads and falling back to the changed parent with its fresh `ValueHandle` for deeper or collection/pointer changes.

## Decision

Accepted. Owner decision 2026-12-22 ([#1274](https://github.com/JamalLyons/ferros/issues/1274)).

### 1. Frame key (`FrameKey`)

Cross-stop frame identity is a new value type separate from `FrameId` (`FrameId` keeps its existing `from_parts` semantics):

```text
FrameKey = {
    thread: ThreadId,
    cfa: Address,
    scope: FrameScopeId,
}
```

- **`thread`**: `StackFrame.thread`.
- **`cfa`**: `FrameRegisters::cfa()` for the frame's physical owner. If `cfa()` is `None` (for example, before prologue setup, in a frameless leaf without CFI, or in an unannotated system frame), no `FrameKey` is formed and delta mode falls back to full output rather than guessing with `sp` or `fp`.
- **`scope`**:
  - When DWARF is present for the frame: `(image_id: ImageId, scope_die_offset: u64)` where `scope_die_offset` is the `.debug_info` offset of the frame's `DW_TAG_subprogram` (for `FrameKind::Physical`) or `DW_TAG_inlined_subroutine` (for `FrameKind::Inlined`), paired with `inline_depth: u8` (`0` for physical, `depth + 1` for inlined). Stepping into or out of an inlined callee changes `scope`, producing a distinct `FrameKey` and triggering full output for the new frame.
  - When DWARF is absent: `(image_id: Option<ImageId>, symbol: String)` from `StackFrame.symbol` (raw symbol name if present, else display name). If a frame has neither DWARF nor a symbol name, no `FrameKey` is formed and delta mode falls back to full output.

### 2. Variable key (`VariableKey`), shadowing, and register-located variables

```text
VariableKey = {
    frame: FrameKey,
    name: String,
    image_id: ImageId,
    die_offset: u64,
}
```

- **Shadowing**: Distinct bindings with the same source name have distinct `die_offset` values from `Variable::die_offset()`. Entering a shadowing block keeps the outer binding in `same` (if still in scope) or moves it to `gone` (if out of range) and reports the inner binding in `new`, rather than misreporting a mutation. If two simultaneously visible bindings in a delta share a `name`, the renderer disambiguates them with a compact deterministic suffix (such as `#<n>` in outer-to-inner scope order); unshadowed names render bare.
- **Register-located and moving variables**: Storage location (`ValueLocation`: register, stack, constant, composite, or unavailable) is not part of `VariableKey`. A variable that lives in a register, moves between registers and stack slots across DWARF location-list ranges, or transitions to/from `<unavailable: optimized out>` keeps its `VariableKey` and appears in `changed` (`old` -> `new`) rather than `gone` + `new`.
- **Inlined copies**: Because `FrameKey` includes both the physical `cfa` and the inline `scope` DIE offset, variables in separate inlined copies of the same function have distinct `VariableKey`s even when `Variable::die_offset()` falls back to the abstract DIE.
- **Pinned expressions** ([#1275](https://github.com/JamalLyons/ferros/issues/1275)): Pinned paths (`pin <path>`) live in a separate namespace keyed by `(frame: FrameKey, canonical_path: String)` so they never collide with local variable names.

### 3. When to send full output instead of a delta

Delta output is opt-in (`--delta` in REPL/JSON-lines, `delta: true` in RPC/MCP). Even when requested, the controller sends **full** output (with a machine-readable fallback reason) in all of the following cases:

| Condition | Fallback reason | Rationale |
|---|---|---|
| First stop in a `FrameKey` (no cached snapshot, including stepping into a callee, entering/leaving an inline frame, or LRU eviction) | `first_stop` | No baseline exists for this frame. |
| Stopping thread differs from the base stop's thread | `thread_switched` | A thread switch during stepping is a context change; the caller needs the new thread's full frame state. |
| Process restarted, re-launched, or re-attached | `restarted` | Target addresses, CFAs, and stop history reset; the controller clears its snapshot cache on process end/launch/attach. |
| Requested `base` stop does not match the cached snapshot for this `FrameKey` (evicted, unknown, future, different frame, or target memory/registers were written since `base`) | `base_mismatch` | Returning full output instead of an error keeps the agent moving in one turn and re-establishes a valid baseline. |
| Current frame has no `FrameKey` (`cfa()` is `None` or unnamed without DWARF) | `missing_cfa` | Never diff across an uncertain frame identity. |
| Caller passed `--full` (`full: true`) | `explicit_full` | Explicit escape hatch; also refreshes the cached snapshot for subsequent `--delta` stops. |

The controller keeps a bounded LRU cache of rendered snapshots keyed by `FrameKey` (default capacity: 16 frames, cleared on restart/detach/kill) so memory stays bounded during deep recursion or long sessions.

### 4. Keeping unchanged-but-wrong values visible (`same`)

Omitting unchanged variables completely risks hiding a bug where a value *failed* to change (for example, a counter stuck at `0` or a flag that stayed `false`). Every delta response therefore reports five fields:

- `base`: `u64` — the stop generation this delta is computed against.
- `changed`: list of `{ path, old, new, handle? }` — values whose rendered text changed since `base` (matching `WatchpointHit.{old, new}`), carrying a fresh per-stop `ValueHandle` when the new value has expandable children.
- `new`: list of newly in-scope variables (rendered as compact rows with fresh handles).
- `gone`: list of variable names that left scope since `base`.
- `same`: `[names]` — ordered list of in-scope variable names whose values did not change since `base`.

Listing unchanged names in `same` costs ~1–2 tokens per variable while reminding the caller that each variable is still in scope and still holds its value from `base`. Pinned expressions (`pin <path>`) are always reported with their current value (even when unchanged), and `--full` always returns every value in full.

### 5. Diff depth limit and parent-with-handle fallback

Delta computation never dereferences pointers or scans collections automatically:

- **Depth 0 (summary comparison)**: Every in-scope variable's top-level formatted summary (`ValueNode.summary`) is compared against its `base` snapshot. If the summary is identical, the variable goes into `same`.
- **Depth 1 (bounded field diff)**: When a variable's summary changed and its children are `ChildKind::Fields` (struct, tuple, union, or active enum variant with the same discriminant) with at most **16** fields, the controller compares the depth-1 field summaries and reports only the changed fields as `var.field: old -> new` (each with its own fresh `ValueHandle` if expandable).
- **Fallback to changed parent with handle**: In all other cases — changes deeper than depth 1, structs with more than 16 fields, enum variant changes, collections (`ChildKind::Elements`, `ChildKind::Entries`), or pointers/references (`ChildKind::Pointee`) — the controller stops descending and reports the **changed parent** (`var: old -> new`) together with its fresh per-stop `ValueHandle` (for example `"h": "7.1"` from [#1272](https://github.com/JamalLyons/ferros/issues/1272)) so the caller can inspect nested detail on demand with `expand_value`.

No code changes in the pull request that records this decision. [#1275](https://github.com/JamalLyons/ferros/issues/1275) implements the controller snapshot cache, delta wire types, `--delta` / `--full` flags, and `pin`/`unpin`/`pins`.

## Consequences

Once [#1275](https://github.com/JamalLyons/ferros/issues/1275) implements this decision:

- **Boundary preserved**: `ferros-core` stays stateless across stops and requires at most a format-neutral accessor for a frame's scope DIE offset; `ferros-controller` owns the bounded snapshot cache and diffing; `ferros-protocol` adds optional fields with `skip_serializing_if` so contract v1 stays intact.
- **Bounded per-step cost**: Automatic delta computation performs no pointer chasing and no full-collection scans, keeping step latency and token usage predictable.
- **Known limitation (deep heap mutations)**: A mutation inside a large heap collection beyond its formatted summary preview (for example, element 500 of a `Vec`) leaves the top-level summary unchanged, so that variable appears in `same`. Callers tracking a specific deep element use `pin <path>` or a hardware watchpoint (`watch`).
- **Safe degradation**: Unwinders without CFI/CFA, thread switches, restarts, and stale bases all fall back cleanly to full output rather than producing silent mis-diffs or extra error round-trips.
