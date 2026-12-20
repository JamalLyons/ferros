`duration-units` turns durations into seconds. Single units are right, combined ones are not:

```sh
cargo run -- 90s 15m 2h 1h30m
```

prints `90s = 90s`, `15m = 900s`, `2h = 7200s`, but `1h30m = 11400s`; expected `1h30m = 5400s`.
