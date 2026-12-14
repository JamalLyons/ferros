# 0003. Pure-Rust ARM64 disassembler (`exarmo-aarch64`) in `ferros-core::arch`

- Status: Accepted
- Date: 2026-12-14
- Accepted: owner decision 2026-12-14
- Tracking: [#865](https://github.com/JamalLyons/ferros/issues/865) (sub-issue of [#864](https://github.com/JamalLyons/ferros/issues/864))
- Related: [Epic #864](https://github.com/JamalLyons/ferros/issues/864) (Ratatui TUI — third release, criterion C1), [#866](https://github.com/JamalLyons/ferros/issues/866) (engine `Disassemble` implementation), [#867](https://github.com/JamalLyons/ferros/issues/867) (REPL/JSON `disassemble`), [#868](https://github.com/JamalLyons/ferros/issues/868) (TUI disassembly pane), [ADR 0001](0001-object-file-boundary.md)

## Context

Epic [#864](https://github.com/JamalLyons/ferros/issues/864) adds disassembly to the engine ([#866](https://github.com/JamalLyons/ferros/issues/866)), REPL/JSON/RPC ([#867](https://github.com/JamalLyons/ferros/issues/867)), and TUI ([#868](https://github.com/JamalLyons/ferros/issues/868)). The workspace has no disassembler today: `crates/ferros-core/src/arch/arm64.rs` and `arm64_frame.rs` only decode the narrow subset of instructions needed for software breakpoints, call-return prediction, and prologue/epilogue unwinding.

Any disassembler choice must satisfy four repository constraints:

1. **Workspace `unsafe` policy**: `Cargo.toml` sets `unsafe_code = "forbid"` workspace-wide; only `crates/ferros-macos` permits `unsafe`. A C-FFI binding crate introduces `unsafe` FFI and a C toolchain build dependency (`cc` / `bindgen`).
2. **License and dependency policy (`deny.toml`)**: `just deny` checks all features across all targets against the `deny.toml` allowlist (`Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `0BSD`, `ISC`, `BSL-1.0`, `Unlicense`, `Unicode-3.0`, `Zlib`, `Apache-2.0 WITH LLVM-exception`) and denies yanked crates, advisories, and non-crates.io sources.
3. **Architecture vs. OS boundary ([ADR 0001](0001-object-file-boundary.md))**: `ferros-core` is strictly platform-neutral and format-neutral — no OS crate (`mach2`, `libproc`, `libc`), no OS `cfg`, no object-file parser. CPU instruction decoding is architecture knowledge, not OS or object-file knowledge, and belongs alongside `Arch` so every implementation compiles on every host.
4. **Output parity ([#866](https://github.com/JamalLyons/ferros/issues/866))**: Disassembly of a fixture function must match `objdump`/`lldb` mnemonics and operands, including resolved PC-relative targets (`bl`, `b.cond`, `adrp`, literal `ldr`) and modern Apple Silicon / ARMv8.x instructions (including PAC instructions such as `pacibsp`, `autibsp`, `retab`, and `blraa`).

## Options considered

### A. `exarmo-aarch64` (`0.4.0`) in `ferros-core/src/arch/`

A pure-Rust, `#![no_std]`, `#![deny(unsafe_code)]` AArch64 disassembler maintained by Vector35 (Binary Ninja's team, and the official pure-Rust successor to `bad64`), generated directly from Arm's machine-readable A64 ISA specification (2026-09 release).

- **ISA coverage and formatting**: Covers the full A64 ISA including ARMv8.x, PAC, Advanced SIMD, floating-point, SVE, and SME. `Instruction::at(address)` resolves PC-relative branch and address targets directly, and exposes separate `mnemonic().name()`, positional `operands()`, `branch()` control-flow metadata, and a structured token stream useful for TUI syntax highlighting.
- **Dependencies and build**: Depends only on `exarmo-core` (`0.4.0`, which has zero dependencies). No C compiler, no `bindgen`, no `libc`, no FFI. MSRV is `1.91.1` (workspace is pinned to `1.100`).
- **License**: Both `exarmo-aarch64` and `exarmo-core` are `Apache-2.0`, which is already in `deny.toml`.
- **Cost**: Larger generated Rust source (~9.2 MB) than hand-written decoders; AArch64-only (a future `x86_64` backend will pair a separate pure-Rust x86_64 decoder behind `Arch`).

### B. `yaxpeax-arm` (`0.5.0`) in `ferros-core/src/arch/`

A pure-Rust ARMv7/ARMv8 decoder (`0BSD` license, already in `deny.toml`) with smaller source (~1.3 MB) and good ARMv8/PAC/NEON coverage.

- **Formatting gap**: `Display for Instruction` formats `Operand::PCOffset` as `$+0x...` / `$-0x...` without taking an instruction address, so matching `objdump`/`lldb` PC-relative target addresses would require maintaining a custom operand formatter on top of `yaxpeax-arm`.
- **Other trade-offs**: SVE/SVE2 remain on its 1.0 checklist; depends on `yaxpeax-arch` (`0BSD`, which contains internal `unsafe`) and `bitvec` (`MIT` plus four transitive `MIT` crates).

### C. `bad64` (`0.13.0`)

Rust FFI bindings (`bad64-sys`, `Apache-2.0`) to Binary Ninja's C ARM64 disassembler.

- **Not chosen**: The author has archived and deprecated `bad64` / `bad64-sys`, explicitly recommending migration to `exarmo`. It also requires a C compiler (`cc` + `bindgen`) and C FFI `unsafe`.

### D. `capstone` (`0.14.0`)

Rust FFI bindings (`capstone-sys`, `MIT`, bundling the `BSD-3-Clause` C Capstone library) supporting both ARM64 and x86_64.

- **Not chosen**: Bundles ~56 MB of C source, requires a C compiler (`cc`) at build time, and brings C FFI `unsafe` into `ferros-core` for a single architecture we can decode in pure Rust.

## Decision

Accepted. Option A. Owner decision 2026-12-14.

1. **Crate**: Use **`exarmo-aarch64`** (`0.4.0`, depending only on `exarmo-core` `0.4.0`) as the ARM64 disassembler in `ferros-core`.
2. **Boundary placement**: Instruction decoding lives in **`crates/ferros-core/src/arch/`** behind the existing `Arch` trait (per [ADR 0001](0001-object-file-boundary.md), instruction decoding is architecture knowledge, not OS or object-file knowledge).
   - `Arch` exposes a portable decoding method returning Ferros's own decoded-instruction type (bytes, mnemonic, operands, optional branch target); no `exarmo_aarch64` types appear in `ferros-core` or `ferros-controller` public APIs so the decoder remains replaceable behind `Arch`.
   - `Arm64` delegates to `exarmo-aarch64`. `X86_64` returns unsupported until an x86_64 decoder is needed.
   - `Session::disassemble` (in `crates/ferros-core/src/session/`, [#866](https://github.com/JamalLyons/ferros/issues/866)) reads target memory, masks software-breakpoint trap bytes with original bytes from `BreakpointStore`, calls `self.backend.arch()`, and attaches symbol+offset and source lines from `self.symbols`.
3. **License and policy check (`deny.toml`)**:
   - `exarmo-aarch64` `0.4.0`: `Apache-2.0` (crates.io, `#![deny(unsafe_code)]`, `#![no_std]`, MSRV `1.91.1`).
   - `exarmo-core` `0.4.0`: `Apache-2.0` (crates.io, zero runtime dependencies, MSRV `1.91.1`).
   - Both crates match the existing `Apache-2.0` entry in `deny.toml` (`licenses.allow`), come from `crates.io`, add no OS dependencies (`libc`, `mach2`, `libproc`) and no object-file parsers, and require no `deny.toml` changes.

No code moves in the pull request that records this decision. [#866](https://github.com/JamalLyons/ferros/issues/866) adds `exarmo-aarch64` to `crates/ferros-core/Cargo.toml`, implements `Arch` disassembly and `Session::disassemble`, and verifies `just deny` against the updated `Cargo.lock`.

## Consequences

Once [#866](https://github.com/JamalLyons/ferros/issues/866) implements this decision:

- `ferros-core` keeps `#![forbid(unsafe_code)]`, remains strictly platform-neutral and format-neutral, and compiles on every host without a C toolchain.
- `crates/ferros-lints/tests/platform_boundary.rs` and `core_layers.rs` require no exceptions: `arch` already sits below `backend`, `symbols`, and `session`, and `exarmo-aarch64` pulls in no forbidden OS or container crates.
- `Arch` encapsulates `exarmo-aarch64`, so downstream surfaces (`Session::disassemble`, `Controller`, `ferros-protocol`, REPL, RPC, DAP, and TUI) depend only on Ferros's own instruction types.
- Adding x86_64 disassembly later plugs a pure-Rust x86_64 decoder into `crates/ferros-core/src/arch/x86_64.rs` behind the same `Arch` method.
