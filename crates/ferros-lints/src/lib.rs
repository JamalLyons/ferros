//! Workspace platform-boundary and layering lints for Ferros.
//!
//! Static checks live under `tests/` (`platform_boundary.rs` and `core_layers.rs`) so
//! `just check-boundary` runs without compiling `ferros-tests` or building any fixture.

#![forbid(unsafe_code)]
