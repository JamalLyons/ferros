# shipyard

A small, readable demo program for Ferros's TUI and README recording (`docs/design/tui.md`, section 8).

It is a standalone Cargo workspace (`[workspace]` in `tools/demo/Cargo.toml`) with no dependency on any Ferros crate, so it builds and debugs like a user's project. The root Ferros workspace lists its members explicitly and ignores `tools/demo/`.

## Build and run

```sh
cargo build --manifest-path tools/demo/Cargo.toml
cargo run --manifest-path tools/demo/Cargo.toml -- tools/demo/orders.csv
```

After the first dependency fetch, the workspace builds offline using the committed `Cargo.lock`:

```sh
cargo build --manifest-path tools/demo/Cargo.toml --offline
```

Running against `orders.csv` prints the standard batch subtotal, loads `libshipyard_tax.dylib` to compute tax and grand total, and then panics while pricing the rush batch on order `1042` (`quantity must be positive, got -3`).

## What each part demonstrates

| Part | Where | What it demonstrates in Ferros |
|---|---|---|
| `Order`, `Item`, `Customer`, `HashMap<String, Money>` | `src/pricing.rs`, `src/main.rs` | Rust-aware value inspection: structs, `enum Customer { Retail, Wholesale { tier } }`, `Vec<Item>`, `String`, `Option<String>`, `HashMap` |
| `price_all` (`rayon::par_iter().map(price_order).sum()`) | `src/pricing.rs` | Multi-threaded stops in rayon workers, Threads pane, and stepping over parallel work with `next` |
| `format!` + `#[inline(always)] apply_discount` | `src/pricing.rs` | Std step filter skipping `core::fmt` and landing in an `[inlined]` frame |
| `total` line in `price_order` | `src/pricing.rs` (`// order total`) | Conditional breakpoints (`if total > 5000`) and logpoints (`log "order {order.id} total={total}"`) |
| `libshipyard_tax.dylib` (`shipyard_tax::rate_for`) | `tax/src/lib.rs`, `compute_tax` in `src/main.rs` | Pending breakpoint that resolves dynamically when `dlopen` loads the plugin |
| Order `1042` with `qty = -3` | `orders.csv`, `assert!(item.qty > 0, ...)` in `src/pricing.rs` | `catch panic` stop with panic message, frame walk up to `price_order`, and inspecting `order.items[2].qty` |

## Tape comment markers

Function breakpoints in the recording tape use function names (`price_order`, `apply_discount`, `shipyard_tax::rate_for`). The two `file:line` breakpoints are located via short comment markers so nothing hard-codes line numbers:

- `// order total` in `src/pricing.rs` — after `apply_discount`, where `order` and `total` are both in scope
- `// parallel batch` in `src/main.rs` — the `price_all(&standard, &prices)` call for stepping over rayon

## Plugin resolution

`shipyard` loads `$SHIPYARD_TAX_PLUGIN` when it is set. Otherwise it loads the newer of:

- the copy next to the `shipyard` executable (`target/debug/libshipyard_tax.dylib`, built by `cargo build`)
- the copy `build.rs` compiles into `OUT_DIR`, which a binary copied or run from elsewhere still finds
