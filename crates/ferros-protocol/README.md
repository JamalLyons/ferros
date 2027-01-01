# ferros-protocol

Serde types for JSON contract v1 between the Ferros engine and machine front ends
(`--json` JSON-lines, the `ferros rpc` JSON-RPC loop, and the types the DAP server builds on).
The contract is specified in [`docs/design/interface-layer.md`](../../docs/design/interface-layer.md)
("JSON Contract v1").

## Contents

- `envelope`: `Request` (input line), `Response`, `Event`, `ErrorEnvelope`, and `Message`
  (any output line, told apart by `kind`). Every envelope carries `"version": 1`.
- `stop`: the `stop` object, built from `ferros_core::StopEvent` and enriched with the
  controller's `StopDetails`.
- `error`: the `error` object (`code`, `message`, `detail`) and `ErrorCode`, the stable
  `snake_case` codes with their JSON-RPC numbers, mapped from `DebuggerError` / `BackendError`.
- `breakpoint`, `frame`, `variable`: the other core objects, built from `LogicalBreakpoint`,
  `StackFrame` and the controller's `RenderedValue`.
- `failure_report`: the `failure_report` record of one test run. `to_line` keeps it within 2,000 tokens
  (`failure_report/truncate.rs` has the limits and the order, `failure_report/tokens.rs` the count).
- `payloads`: every other response and event payload (`status`, `registers`, `threads_list`,
  `continued`, `exited`, `output`, ...).
- `open`: how these types read a message from a newer ferros: unknown fields are ignored, and an
  unknown reason, event, error code or other listed value becomes `Unrecognized` with its text.
- `hex`: addresses and frame ids as `0x`-prefixed lowercase hex, never padded.
- `dap`: hand-written Debug Adapter Protocol serde types (`message`, `requests`, `events`, `breakpoints`, `inspect`) served by `ferros dap` (`crates/ferros/src/dap/`).

The crate depends only on `ferros-core`, `ferros-controller`, `serde` and `serde_json`, and holds no OS or
object-file knowledge. Golden JSON unit tests (`src/tests/`) pin every field name; a change
that breaks one is a contract change and needs a `version` bump. The CLI wires these types
in `crates/ferros/src/rpc/` (`--json` and `ferros rpc`) and `crates/ferros/src/dap/` (`ferros dap`).

## License

Licensed under the Apache License, Version 2.0. See the [repository](https://github.com/jamallyons/ferros) for details.
