`session-gaps` counts per-user sessions in a click log (`clicks.csv`, one `user,timestamp` per line, in arrival order). It panics:

```sh
cargo run
```

```
thread 'main' panicked at src/lib.rs: attempt to subtract with overflow
```

A small hand-written log did not panic, so the problem depends on the input.
