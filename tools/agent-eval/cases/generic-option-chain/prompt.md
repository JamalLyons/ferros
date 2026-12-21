`generic-option-chain` resolves layered configuration settings where a `None` entry in the primary layer disables the setting instead of falling back to defaults. `cache_ports` is disabled in the primary layer, yet it still resolves from `default`:

```sh
cargo run
```

prints:

```
retries: Ok(2) (from override)
cache_ports: Ok(2) (from default)
metrics_ports: Ok(1) (from default)
```

Expected `cache_ports: disabled`.
