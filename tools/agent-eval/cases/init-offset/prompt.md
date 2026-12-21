`init-offset` calibrates a series of raw millivolt sensor readings using a fixed zero-point offset and rational scale, but every output reading is too high:

```sh
cargo run
```

prints `calibrated: [120, 150, 180, 210, 240]`.

A raw reading equal to the 40 mV zero point should calibrate to `0`; expected `calibrated: [0, 30, 60, 90, 120]`.
