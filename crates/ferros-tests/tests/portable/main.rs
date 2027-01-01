//! Portable `ferros-tests` suites that launch no real process and run on every OS
//! (issue #1307).
//!
//! One binary instead of one per suite: each test binary links `ferros-core`, so merging
//! `backend_mock`, `unwind_eh_frame`, `public_enums`, `error_code_page` and `failure_report`
//! avoids four extra links on every engine edit. Run one module with
//! `cargo nextest run -p ferros-tests --test portable <module>::`.
//!
//! None of these modules needs `harness::run`, fixtures, a debugger entitlement or a
//! macOS gate.

#![cfg_attr(
    test,
    allow(clippy::string_slice, reason = "tests slice text they built; a panic fails the test")
)]

mod backend_mock;
mod error_code_page;
mod failure_report;
mod public_enums;
mod unwind_eh_frame;
