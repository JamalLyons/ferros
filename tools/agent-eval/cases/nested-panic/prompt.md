`nested-panic` rolls up scored ledger entries into four quartile buckets, but panics on the sample batches:

```sh
cargo run
```

```
thread 'main' panicked at src/lib.rs:46:5:
index out of bounds: the len is 4 but the index is 4
```

Expected `buckets: [400, 350, 500, 650]`.
