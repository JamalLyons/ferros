# ferros-tests

The test contract is [`README.md`](README.md): harness API, fixtures, markers, one area per module. Root [`AGENTS.md`](../../AGENTS.md) Rule and "Writing an integration test" bind here.

Targets: `tests/native/` (one binary, macOS only), `tests/exceptions.rs` and `tests/images.rs` (own binaries), `tests/portable/` (`backend_mock`, `unwind_eh_frame`, `public_enums`, `error_code_page`). `tests/replay_common/` holds a scenario both `native/replay.rs` and `portable/backend_mock/replay.rs` include; `traces/` holds checked-in backend traces ([Replaying a recorded trace](README.md#replaying-a-recorded-trace)). A failing harness test saves its backend traces under `target/<profile>/ferros-traces/` (or `FERROS_RECORD_DIR`).

Off macOS only `portable` runs (everything else compiles empty and passes):
```sh
cargo nextest run -p ferros-tests --test portable
```
