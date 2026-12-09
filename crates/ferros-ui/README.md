# ferros-ui

A terminal user interface (TUI) for the Ferros debugger. It is parked: it does not compile against the current engine, and the root `Cargo.toml` excludes it from the workspace.

The first version was written with `ratatui` against an older engine interface, the `Debugger` trait, which has since been replaced by `Session`. Until the TUI is rebuilt, `ferros launch` and `ferros attach` open the line-oriented prompt in `crates/ferros` instead.

## Planned Rebuild

The rebuild will drive the engine through `Controller`, like the other front ends. Planned:

- **Views**:
  - Overview / status panel
  - CPU registers table
  - Thread list and navigation
  - Memory regions inspection
  - Source code and breakpoint gutter
  - Process stdout/stderr capture panel
- **Architecture**:
  - Tokio async runtime driving event loop and background stream capture
  - Synchronous `ratatui` terminal rendering using cached snapshot state to prevent blocking the async runtime
  - Clean terminal restoration on shutdown

## License

Licensed under the Apache License, Version 2.0. See the [repository](https://github.com/jamallyons/ferros) for details.
