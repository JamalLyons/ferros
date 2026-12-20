`lru-refresh` is a 2-entry LRU cache. A key that was just written gets evicted:

```sh
cargo run -- set a 1 set b 2 set a 3 set c 4 get a get b
```

prints `a missing` and `b = 2`. `a` was written after `b`, so `b` is the least recently used key and should be the one evicted; expected `a = 3` and `b missing`.
