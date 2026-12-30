# Architecture decision records

Records of design choices. An **Accepted** record is an owner decision. A **Proposed** record is not a rule. [`AGENTS.md`](../../AGENTS.md) is the source of truth for how to change the repository, and [`docs/guide/architecture.md`](../guide/architecture.md) describes the engine as it is.

| Record | Status | Tracking | Decision |
|---|---|---|---|
| [0001-object-file-boundary](0001-object-file-boundary.md) | Accepted (2026-11-22) | [#193](https://github.com/JamalLyons/ferros/issues/193) | Format-neutral image/object-file trait in `ferros-core`. Mach-O implementation only in `ferros-macos`. DWARF stays in core. |
| [0002-host-controller-facade](0002-host-controller-facade.md) | Accepted (2026-12-08) | [#649](https://github.com/JamalLyons/ferros/issues/649) | Thin `ferros-sdk` facade crate re-exporting `ferros-controller::*` with `native()`, `native_with(options)`, `native_capturing(options)`, `native_session()`, and `native_stdio_capture()`. |
| [0003-disassembler](0003-disassembler.md) | Accepted (2026-12-14) | [#865](https://github.com/JamalLyons/ferros/issues/865) | Pure-Rust `exarmo-aarch64` (`Apache-2.0`) behind `Arch` in `ferros-core/src/arch/`; no decoder types in public API. |
| [0004-delta-identity](0004-delta-identity.md) | Accepted (2026-12-22) | [#1273](https://github.com/JamalLyons/ferros/issues/1273), [#1274](https://github.com/JamalLyons/ferros/issues/1274) | Cross-stop frame key (`thread`, `cfa`, scope DIE) and variable key (`frame`, `name`, DIE offset), full-output fallbacks, `same` list, and depth-1 diff with parent handle fallback. |
| [0005-failure-report-and-catch-err](0005-failure-report-and-catch-err.md) | Accepted (2026-12-29) | [#1527](https://github.com/JamalLyons/ferros/issues/1527) | One-shot `failure_report` (`ferros test --report`, MCP `debug_test`, controller deadline) and `catch err` (`Result::from_residual` stop/record with per-thread `FrameKey` chains). |
