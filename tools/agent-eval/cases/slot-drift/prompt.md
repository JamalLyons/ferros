`slot-drift` simulates a build farm whose jobs share a pool of 96 slots. When every job has finished, some slots were never given back:

```sh
cargo run
```

```
events: 9909
succeeded: 8992 gave up: 8
slots still in use: 36
```

Expected `slots still in use: 0`, with the other two lines unchanged. With 500 jobs instead of 9,000 it does end at 0.
