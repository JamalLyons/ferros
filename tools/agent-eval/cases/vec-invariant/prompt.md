`vec-invariant` prices a batch of 2,500 orders and checks that no priced total exceeds its gross amount, but the invariant check fails:

```sh
cargo run
```

prints `invariant failed: 3 of 2500 orders exceed gross amount` and exits 1.

Expected every order's priced total to stay at or below its gross amount (with bulk loyalty rebates reducing the total further), and `cargo run` to exit 0.
