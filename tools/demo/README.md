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

## Recording the demo

`demo.tape` is the README GIF as a [VHS](https://github.com/charmbracelet/vhs) 2 tape (`brew install vhs`; it needs only `ffmpeg`). Render it from the workspace root:

```sh
just demo          # target/demo/demo.gif, demo.webm and demo.txt
just demo bless    # after a deliberate TUI or tape change: rewrite demo.golden.txt
```

`just demo` builds `ferros` and shipyard, signs `ferros`, fills the tape's `{{LINE:<file>:<marker>}}` placeholders from the comment markers above (`scripts/fill-lines.sh`), renders at 120×34, and then:

- compares the final TUI screen (`scripts/final-screen.sh`, with the pid, addresses and thread numbers masked) with `demo.golden.txt`, so a re-run that would look different fails;
- fails, after killing them, if any shipyard process of this worktree is still running.

The tape waits on the screen (`Wait+Screen /STOPPED +breakpoint 3 /`), never on time; its `Sleep`s only pace the video. The order of the logpoint lines in Output depends on rayon's scheduling, so the tape ends on a screen without them.

What it shows: a `file:line` breakpoint on the parallel batch, a logpoint on every order total, a pending breakpoint in the `dlopen`'ed plugin; a step into the `#[inline(always)]` `apply_discount` on one order and a finish back out; the logpoints streaming into Output; the plugin breakpoint resolving and stopping; a conditional breakpoint (`if order.id == 1042`) in a rayon worker; `:expand order.items[2].qty` through `order: &Order`; catch panic; and a clean quit.

The published copy is `assets/demo.gif`, in the root README. After a re-render, copy it over:

```sh
cp target/demo/demo.gif assets/demo.gif
```

`assets/demo-clip.mp4` is a silent clip of about 20 seconds for social posts: one uncut stretch of `demo.webm` at its recorded speed, from the inlined `apply_discount` frame to the caught panic, padded to 1280×720. Cut it again after a re-render, and check that it still ends before the quit prompt, because the times move a little between renders:

```sh
ffmpeg -y -ss 15.2 -i target/demo/demo.webm -t 19.8 -an \
  -vf "pad=1280:720:(ow-iw)/2:(oh-ih)/2:color=0x0e1113,format=yuv420p" \
  -c:v libx264 -crf 18 -preset slow -movflags +faststart assets/demo-clip.mp4
```

### Async clip

`assets/async-clip.mp4` is the same kind of silent clip for async: on [`dispatch`](capture/dispatch/src/main.rs), one `n` crosses a pending `.await`, then the Async Tasks view shows an order still waiting for a bench and its await chain. Like the website captures, it uses a release build of `ferros` on `PATH` ([how](capture/README.md#record-again)):

```sh
mkdir -p target/demo
cargo build --manifest-path tools/demo/capture/dispatch/Cargo.toml
sh tools/demo/scripts/fill-lines.sh tools/demo/async-clip.tape tools/demo/capture/dispatch > target/demo/async-clip.tape
vhs target/demo/async-clip.tape
ffmpeg -y -i target/demo/async-clip.webm -an \
  -vf "pad=1280:720:(ow-iw)/2:(oh-ih)/2:color=0x0e1113,format=yuv420p" \
  -c:v libx264 -crf 18 -preset slow -movflags +faststart assets/async-clip.mp4
```

Tokio's scheduler picks which two orders get a bench. If the last task is not a waiting one, the tape fails or ends on the wrong frame: render it again. The tape skips the moment the Tokio frame is selected, because its source path shows a home directory; watch the whole clip before publishing it.

The website does not use these videos. Its player, charts and terminal captures come from [`capture/`](capture/README.md).
