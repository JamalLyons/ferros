//! The scripted backend and object format from `ferros-core`, re-exported so an embedder's
//! tests can drive a [`Controller`](crate::Controller) with no process and no direct
//! `ferros_core` import. Built with the `test-util` feature.

pub use ferros_core::backend::mock::{MockBackend, MockCall, MockCallKind, MockStop, arm64_registers};
pub use ferros_core::objfile::mock::{MockObjectFile, MockObjectFormat, MockObjectImage};
