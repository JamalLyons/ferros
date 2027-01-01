//! Integration test fixtures and harness helpers for Ferros.

#![warn(missing_debug_implementations)]

pub mod arm64;
#[cfg(target_os = "macos")]
pub mod bad_call;
#[cfg(target_os = "macos")]
pub mod cargo_program;
pub mod control;
#[cfg(target_os = "macos")]
pub mod corpus;
#[cfg(target_os = "macos")]
pub mod dap_client;
pub mod fixture;
#[cfg(target_os = "macos")]
pub mod float_registers;
pub mod generated;
pub mod golden;
#[cfg(target_os = "macos")]
pub mod harness;
pub mod host_policy;
#[cfg(target_os = "macos")]
mod isolation;
#[cfg(target_os = "macos")]
pub mod line_tables;
#[cfg(target_os = "macos")]
pub mod missed_caller;
#[cfg(target_os = "macos")]
pub mod newer_compiler;
#[cfg(target_os = "macos")]
pub mod parent_paths;
#[cfg(target_os = "macos")]
pub mod question_marks;
#[cfg(target_os = "macos")]
pub mod relative_paths;
#[cfg(target_os = "macos")]
pub mod residual;
pub mod scratch;
#[cfg(target_os = "macos")]
pub mod script;
#[cfg(target_os = "macos")]
mod staging;
#[cfg(target_os = "macos")]
pub mod stale_source;
#[cfg(target_os = "macos")]
pub mod stripped;
#[cfg(target_os = "macos")]
pub mod symbols;
#[cfg(any(target_os = "macos", test))]
mod toolchain_dir;
#[cfg(target_os = "macos")]
pub mod transcript;
#[cfg(target_os = "macos")]
pub mod tui_screen;
#[cfg(target_os = "macos")]
pub mod two_versions;
#[cfg(target_os = "macos")]
pub mod variable_info;

pub use fixture::{Fixture, MarkerError, find_marker, marker_names};
