`tier-lookup` prints the pricing tier for request rates. Small rates work, but most others never finish:

```sh
cargo run -- 50       # prints "50/day -> tier 0"
cargo run -- 5000     # hangs, uses 100% CPU
```

Expected `5000/day -> tier 2` (5000 is at or above 100 and 1000, below 10000).
