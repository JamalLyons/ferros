# 0002. A thin `ferros-sdk` facade crate for host-native Controller construction

- Status: Accepted
- Date: 2026-12-08
- Accepted: owner decision 2026-12-08
- Tracking: [#649](https://github.com/JamalLyons/ferros/issues/649) (sub-issue of [#648](https://github.com/JamalLyons/ferros/issues/648))
- Related: [Epic #648](https://github.com/JamalLyons/ferros/issues/648), [#667](https://github.com/JamalLyons/ferros/issues/667) (implementation), [#661](https://github.com/JamalLyons/ferros/issues/661) (fallible `Controller::spawn` and `wait_for_stop`), [#666](https://github.com/JamalLyons/ferros/issues/666) (`ferros-macos` embedder surface), [ADR 0001](0001-object-file-boundary.md)

## Context

Embedding Ferros today requires wiring multiple crates by hand. Even after `ferros-controller` re-exported every `ferros-core` type named in its API ([#651](https://github.com/JamalLyons/ferros/issues/651)), an embedder who wants a host-native `Controller` still has to:

- Depend on both `ferros-controller` and a `cfg(target_os = "macos")`-gated `ferros-macos`.
- Gate the call site on `#[cfg(target_os = "macos")]` because `ferros-macos` compiles as an empty crate off macOS.
- Construct the session (`ferros_macos::new_session()`), pass it to `Controller::spawn` or `Controller::spawn_capturing`, and separately construct `Box::new(ferros_macos::PipeCapture::new())` when capturing child output.

Meanwhile, the workspace enforces strict layering boundaries (`just check-boundary` and `crates/ferros-lints/tests/platform_boundary.rs`):

- `ferros-core`, `ferros-controller`, and `ferros-protocol` are strictly platform-neutral and format-neutral: no OS dependency, no `cfg(target_os)`, and no platform crate dependency.
- `ferros-macos` depends only on `ferros-core`, not on `ferros-controller`. The stdio capture traits (`StdioCapture`, `StreamProbe`) live in `ferros-core::backend` specifically so a platform crate does not need to depend on `ferros-controller`.
- `crates/ferros/src/platform.rs` is the only file outside platform and test crates allowed to switch on `cfg(target_os)`, and it serves the CLI binary rather than library embedders.

Epic [#648](https://github.com/JamalLyons/ferros/issues/648) (criterion C3) calls for a single call that gives an embedder a host-native `Controller` (backend, object format, target runtime, and stdio capture when requested), without breaking the platform boundary or forcing embedders to change imports when a future `ferros-linux` or `ferros-windows` crate lands.

## Options considered

### A. Thin facade crate `ferros-sdk`

Add a small workspace member `crates/ferros-sdk` that depends on `ferros-controller` unconditionally and on the host platform crate via `[target.'cfg(target_os = "macos")'.dependencies]` (and later `ferros-linux` / `ferros-windows`). It re-exports `ferros_controller::*` and exposes host-native constructors that wire the platform backend, object format, target runtime, and stdio capture, returning `DebuggerError::Backend(BackendError::Unsupported(...))` on unsupported operating systems.

- **Embedder DX**: One dependency (`ferros-sdk`), one import root, no `cfg(target_os)` in caller code, and no caller changes when new OS backends arrive.
- **Boundaries**: `ferros-core`, `ferros-controller`, and `ferros-macos` keep their exact existing dependency graphs and rules. `ferros-sdk` becomes the library counterpart to `crates/ferros/src/platform.rs`, and `platform.rs` can delegate host session and stdio-capture creation to it.
- **Cost**: One additional workspace crate (`crates/ferros-sdk/`), its `public-api` snapshot, and publishing metadata ([#670](https://github.com/JamalLyons/ferros/issues/670)).

### B. Host factory in `ferros-macos` (`ferros_macos::new_controller`)

Add `ferros-controller` as a dependency of `ferros-macos` and expose `ferros_macos::new_controller(...)` beside `ferros_macos::new_session()`.

- **Embedder DX**: Embedders still depend on `ferros-macos` (and `ferros-controller`, unless `ferros-macos` re-exports it), still write `#[cfg(target_os = "macos")]` around the call because `ferros-macos` is empty off macOS, and must change dependencies and imports per OS when `ferros-linux` lands.
- **Boundaries**: `ferros-core` and `ferros-controller` remain platform-neutral, but every platform crate now depends on `ferros-controller` and duplicates the controller factory.

### C. Host factory in `ferros-controller` (`Controller::native`)

Add `ferros-macos` as a target-gated dependency of `ferros-controller` (directly or behind a default feature) and expose `Controller::native(...)` there.

- **Embedder DX**: One dependency (`ferros-controller`) and no new crate.
- **Boundaries**: Directly breaks `ferros-controller`'s platform-neutral guarantee in `AGENTS.md` and `platform_boundary.rs`. Consumers that only want a portable `Controller` (for example with `MockBackend` or `ReplayBackend`) would have to opt out of default features or pull in platform crates.

## Decision

Accepted. Option A. Owner decision 2026-12-08.

Add a thin facade crate **`ferros-sdk`** (`crates/ferros-sdk`) as the recommended library entry point for embedders.

### Public surface of `ferros-sdk`

1. **Re-exports**: Re-export `ferros_controller::*` (which already re-exports every `ferros-core` type named in `Controller`'s API) so an embedder depends only on `ferros-sdk`.
2. **Constructors**:
   ```rust
   /// Spawn a host-native [`Controller`] with default [`ControllerOptions`] and
   /// inherited stdio (no output capture).
   pub fn native() -> ferros_controller::Result<Controller>;

   /// Spawn a host-native [`Controller`] with custom [`ControllerOptions`] and
   /// inherited stdio (no output capture).
   pub fn native_with(options: ControllerOptions) -> ferros_controller::Result<Controller>;

   /// Spawn a host-native [`Controller`] with custom [`ControllerOptions`] and
   /// host stdio capture (`ControllerEvent::Output`).
   pub fn native_capturing(options: ControllerOptions) -> ferros_controller::Result<Controller>;

   /// Construct a host-native [`Session`] (backend, object format, and target runtime).
   pub fn native_session() -> ferros_controller::Result<Session>;

   /// Construct a host-native [`StdioCapture`] implementation.
   pub fn native_stdio_capture() -> std::io::Result<Box<dyn StdioCapture>>;
   ```
   (`Controller::spawn` and `Controller::spawn_capturing` become fallible in [#661](https://github.com/JamalLyons/ferros/issues/661), so `native`, `native_with`, and `native_capturing` return `ferros_controller::Result<Controller>` — mapping thread-spawn errors into `DebuggerError` alongside backend initialization errors.)
3. **Unsupported platforms**: On operating systems without a platform crate, `native`, `native_with`, `native_capturing`, and `native_session` return `Err(DebuggerError::Backend(BackendError::Unsupported(...)))` naming `std::env::consts::OS`, and `native_stdio_capture` returns `Err(io::Error::new(io::ErrorKind::Unsupported, ...))`. The crate still compiles on every OS.
4. **No `unsafe`, no OS API calls**: `ferros-sdk` only selects and wires the host platform crate via `cfg(target_os)`. It inherits `unsafe_code = "forbid"` from the workspace and contains no OS FFI or object-file format code.

No code moves in the pull request that records this decision. [#667](https://github.com/JamalLyons/ferros/issues/667) creates `crates/ferros-sdk/`, wires its example and tests, and updates `crates/ferros/src/platform.rs` where it can share `native_session` / `native_stdio_capture`.

## Consequences

Once [#667](https://github.com/JamalLyons/ferros/issues/667) implements this decision:

- `ferros-core`, `ferros-controller`, and `ferros-protocol` remain strictly platform-neutral and format-neutral; `ferros-macos` remains independent of `ferros-controller`.
- `just check-boundary` (`crates/ferros-lints/tests/platform_boundary.rs`) continues to forbid `cfg(target_os)` and platform crate dependencies in `ferros-core`, `ferros-controller`, `ferros-protocol`, and all of `ferros` outside `src/platform.rs`, while permitting `ferros-sdk` as the library host-selection facade (still with `unsafe_code = "forbid"`).
- Embedders need a single dependency (`ferros-sdk`) and a single call (`ferros_sdk::native()?` or `ferros_sdk::native_capturing(...)`) with no `cfg(target_os)` in their code.
- Adding a future `ferros-linux` or `ferros-windows` crate adds one target-gated dependency and `cfg(target_os)` branch inside `ferros-sdk` without breaking embedder code or dependencies.
- `ferros-sdk` joins the workspace crates tracked by `just public-api` and the release metadata pass in [#670](https://github.com/JamalLyons/ferros/issues/670).
