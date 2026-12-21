`map-err-entry` reconciles 3,000 service accounts against an adjustment log. Every account should end with a valid balance, but the audit fails:

```sh
cargo run
```

prints `audit failed: 1 error entry in 3000 accounts` and exits 1.

Expected `ok: 3000 accounts reconciled` and exit 0.
