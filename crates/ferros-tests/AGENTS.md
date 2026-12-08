# ferros-tests

The test contract is [`README.md`](README.md): harness API, fixtures, markers, one area per module. Root [`AGENTS.md`](../../AGENTS.md) Rule and "Writing an integration test" bind here.

Targets: `tests/native/` (one binary, macOS only), `tests/exceptions.rs` and `tests/images.rs` (own binaries), `tests/backend_mock/`, `tests/unwind_eh_frame.rs`. `tests/replay_common/` holds a scenario both `native/replay.rs` and `backend_mock/replay.rs` include; `traces/` holds checked-in backend traces ([Replaying a recorded trace](README.md#replaying-a-recorded-trace)). A failing harness test saves its backend traces under `target/<profile>/ferros-traces/` (or `FERROS_RECORD_DIR`).

Off macOS only these run (everything else compiles empty and passes):
```sh
cargo nextest run -p ferros-tests --test backend_mock --test unwind_eh_frame
```
