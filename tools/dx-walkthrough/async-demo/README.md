# dx-async-demo

Standalone Tokio 1.x program for the Phase 4 async debugging checks in [`../CHECKLIST.md`](../CHECKLIST.md) (section 11). Kept separate from [`../demo/`](../demo/README.md) so `dx-demo` stays dependency-free and offline-buildable.

```sh
cargo build --manifest-path tools/dx-walkthrough/async-demo/Cargo.toml
tools/dx-walkthrough/async-demo/target/debug/dx-async-demo
```

Pass `--current` to run on Tokio's current-thread runtime instead of a 2-worker multi-thread runtime. To also test `tokio_unstable` spawn locations, rebuild with:

```sh
RUSTFLAGS="--cfg tokio_unstable" cargo build --manifest-path tools/dx-walkthrough/async-demo/Cargo.toml
```

## Markers

Find line numbers with `rg -n 'BP-ASYNC-' tools/dx-walkthrough/async-demo`; never hard-code line numbers.

| Marker | Function | What is there |
|---|---|---|
| `BP-ASYNC-LEAF` | `parked_leaf` | Innermost `.await` of each parked task (`index` = `0`/`1`, `scaled` = `0`/`10`) |
| `BP-ASYNC-OUTER` | `parked_outer` | Outer `.await` calling `parked_leaf` |
| `BP-ASYNC-RUNNING` | `inspect_point` | Running task stop (`tag` = `7`) while two `parked_outer` tasks are `idle` |
| `BP-ASYNC-STEP-BEFORE` | `step_across_await` | Line before a pending `.await` (`seed` = `10`) |
| `BP-ASYNC-STEP-AWAIT` | `step_across_await` | Pending `rx.await` woken by another task (`received` = `42`) |
| `BP-ASYNC-STEP-AFTER` | `step_across_await` | Line after `rx.await` (`total` = `52`) |
| `BP-ASYNC-FINISH-IN` | `inner_work` | Inside an awaited `async fn` (`input` = `5`, `doubled` = `10`) |
| `BP-ASYNC-FINISH-CALL` | `outer_caller` | `.await` call site where `finish` from `inner_work` returns |
| `BP-ASYNC-FINISH-AFTER` | `outer_caller` | Line after `inner_work(input).await` (`result` = `11`) |
