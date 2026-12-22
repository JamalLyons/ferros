`bin-balance` applies a recorded shift of warehouse movements to 5,000 bins, then audits the bins against the journal. The audit does not balance:

```sh
cargo run
```

```
movements posted: 9075
units on hand: 1156542
units by journal: 1156486
bins out of balance: 1
```

Every bin should hold what the journal says, so the two unit counts should be equal and no bin should be out of balance.
