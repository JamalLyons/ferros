`step-accumulator` simulates a sequence of account events (deltas, fees, streak bonuses, EMA, and drawdown), but the final summary is wrong:

```sh
cargo run
```

prints `balance=241 ema=194 peak=241 max_drawdown=2 total_fees=16`.

Expected `balance=166 ema=154 peak=184 max_drawdown=29 total_fees=16`.
