# ferros-tests

The test contract is [`README.md`](README.md): harness API, fixtures, markers, one area per module. Root [`AGENTS.md`](../../AGENTS.md) Rule and "Writing an integration test" bind here.

Targets: `tests/native/` (one binary, macOS only), `tests/exceptions.rs` and `tests/images.rs` (own binaries), `tests/portable/` (`backend_mock`, `unwind_eh_frame`, `public_enums`, `error_code_page`, `failure_report`). `tests/replay_common/` holds a scenario both `native/replay.rs` and `portable/backend_mock/replay.rs` include; `traces/` holds checked-in backend traces ([Replaying a recorded trace](README.md#replaying-a-recorded-trace)). A failing harness test saves its backend traces under `target/<profile>/ferros-traces/` (or `FERROS_RECORD_DIR`).

Off macOS only `portable` runs (everything else compiles empty and passes):
```sh
cargo nextest run -p ferros-tests --test portable
```

`src/generated/` is the generated-program check: `program.rs` (generator, also included by `build.rs`), `compare.rs`, `baseline.rs`, `compiler_errors.rs`, `command.rs` (`just generated-check`). `src/corpus/` is `just corpus`; `corpus/` holds its lock files and demo workspace. Both drive ferros through `src/script.rs`, and `src/bin/ferros-check.rs` is their binary, built only with the feature `check-commands`.
