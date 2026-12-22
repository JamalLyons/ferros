`shard-stall` compacts the 64 shards of a store concurrently on a Tokio runtime, but it never finishes:

```sh
cargo run
```

hangs without printing anything.

Expected `shards=64 rows=5441 dropped=1154` and a clean exit. The same code finished on a smaller store with 32 shards.
