`tokio-lost-sender` runs jobs concurrently on a Tokio runtime and prints the sum of their doubled results, but it never finishes:

```sh
cargo run
```

hangs indefinitely instead of exiting.

Expected `total = 200` and a clean exit.
