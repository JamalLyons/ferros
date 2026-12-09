# Example programs to debug

Two small programs to practice on. Both keep running until you stop them, which makes them convenient for attaching as well as launching.

## Available Programs

1. **`test_target`**: Full-featured test program with threads, signal handling, and complex loops.
2. **`simple_test`**: Minimal test program with loops and simple function calls.

## Building the Programs

```bash
# Build the full-featured test program
cargo build -p ferros --example test_target

# Build the simple test program
cargo build -p ferros --example simple_test
```

The compiled binaries will be located at:
```
target/debug/examples/test_target
target/debug/examples/simple_test
```

## Running with Ferros

Either way you get a `(ferros)` prompt; type `help` to see the commands.

### Launch it under Ferros

```bash
cargo run -p ferros -- launch target/debug/examples/test_target
```

### Or start it yourself and attach

```bash
# Terminal 1: Run the test program
cargo run -p ferros --example test_target

# Terminal 2: Attach with Ferros
cargo run -p ferros -- attach $(pgrep -f test_target)
```

## Program Descriptions

### `test_target` (Full-featured)
- **Long-running loop**: Runs continuously until interrupted (Ctrl+C).
- **Function calls**: Nested function calls (`process_value`, `validate_result`).
- **Variable manipulation**: Counter and accumulator variables that update over time.
- **Memory allocation**: Periodically allocates heap memory (vectors, strings).
- **Thread spawning**: Spawns a background worker thread.
- **Signal handling**: Handles SIGINT gracefully.

### `simple_test` (Minimal)
- **Loop execution**: Runs a periodic loop with small sleeps.
- **Function calls**: Calls helper functions (`add_to_sum`, `clamp_result`).
- **Variable state**: Counter and accumulator variables.
- **Memory allocation**: Simple heap allocations.

## License

Licensed under the Apache License, Version 2.0. See the [repository](https://github.com/jamallyons/ferros) for details.
