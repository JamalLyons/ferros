//! Integration tests that debug real fixture processes, one module per area.
//!
//! One binary instead of one per area: each test binary links `ferros-core` and
//! `ferros-macos`, so a single binary keeps an engine change to one link (issue #294).
//! Run one area with `cargo nextest run -p ferros-tests --test native <area>::`. Each module keeps
//! its own `#![cfg(target_os = "macos")]`.
//!
//! `tests/exceptions.rs` stays a separate binary: two of its tests count this process's
//! whole IPC space and would see the ports of tests in other modules. `tests/images.rs`
//! does too: it clears and counts `ferros-macos`'s process-wide mapped UUID cache.

#![cfg_attr(
    test,
    allow(clippy::string_slice, reason = "tests slice text they built; a panic fails the test")
)]

mod async_futures;
mod async_stepping;
mod async_tokio;
mod async_tokio_unstable;
mod backtrace;
mod breakpoints;
mod cargo_targets;
mod catch_err;
mod child_processes;
mod cli;
mod cli_json;
mod cli_rpc;
mod code_writes;
mod conditional_breakpoints;
mod dap;
mod dap_async;
mod dap_breakpoints;
mod dap_inspect;
mod dap_panics;
mod dap_zed;
mod deadlines;
mod debuginfo;
mod disassemble;
mod dlopen_breakpoints;
mod error_codes;
mod error_remedies;
mod error_returns;
mod exit_watcher;
mod fixture_staging;
mod fixtures;
mod frames;
mod generated_programs;
mod hardware_breakpoints;
mod harness;
mod launch_errors;
mod lifecycle;
mod live_breakpoints;
mod macos_crate;
mod mcp;
mod memory_reads;
mod no_debug_info;
mod non_ascii_input;
mod non_local_exits;
mod panics;
mod parent_paths;
mod process_group;
mod process_list;
mod recording;
mod repl_pty;
mod replay;
mod resign;
mod sdk;
mod setup;
mod shared_lib_breakpoints;
mod signal_tracing;
mod single_step;
mod smoke;
mod source_breakpoints;
mod stdio_capture;
mod stdio_pty;
mod stepping;
mod stop_at_main;
mod symbols;
mod symbols_index;
mod threads_names;
mod threads_stops;
mod token_budget;
mod tui;
mod types;
mod universal_images;
mod values;
mod values_collections;
mod values_dyn;
mod values_enums;
mod values_ffi_strings;
mod values_maps;
mod values_misc;
mod values_newtypes;
mod values_paths;
mod values_query;
mod values_release;
mod values_shared;
mod values_statics;
mod values_std;
mod values_sync;
mod values_tree;
mod watchpoints;
