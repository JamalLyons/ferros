`latency-window` reports the mean latency over the last 4 samples, but the number is wrong.

```sh
cargo run -- 10 20 30
```

prints `mean of last 3 samples: 10.00 ms`; the mean of 10, 20 and 30 is 20.00. With more than 4 samples the result is also wrong.
