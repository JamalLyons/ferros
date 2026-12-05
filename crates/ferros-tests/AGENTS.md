# ferros-tests

The test contract is [`README.md`](README.md): harness API, fixtures, markers, one area per module. Root [`AGENTS.md`](../../AGENTS.md) Rule and "Writing an integration test" bind here.

Targets: `tests/native/` (one binary, macOS only), `tests/exceptions.rs` and `tests/images.rs` (own binaries), `tests/backend_mock/`, `tests/unwind_eh_frame.rs`, `tests/platform_boundary.rs`, `tests/core_layers.rs`.

Off macOS only these run (everything else compiles empty and passes):
```sh
cargo nextest run -p ferros-tests --test backend_mock --test unwind_eh_frame --test platform_boundary --test core_layers
```
