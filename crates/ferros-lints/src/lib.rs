//! Workspace platform-boundary and layering lints for Ferros.
//!
//! Static checks live under `tests/` (`platform_boundary.rs`, `core_layers.rs` and `docs_invariants.rs`) so
//! `just check-boundary` runs without compiling `ferros-tests` or building any fixture.

#![forbid(unsafe_code)]
