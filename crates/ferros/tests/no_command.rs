//! A bare `ferros` without a terminal keeps clap's usage failure (exit 2, help on stderr,
//! nothing on stdout), so scripts see a predictable error; on a terminal it opens the
//! launcher or prints a quickstart instead (#1138; the pty tests are in `ferros-tests`,
//! `tests/native/tui/default_on.rs`).
//!
//! Nextest gives the child pipes, never a terminal.

use std::process::{Command, Stdio};

#[test]
fn bare_ferros_without_a_terminal_is_a_usage_error()
{
    let output = Command::new(env!("CARGO_BIN_EXE_ferros"))
        .env("FERROS_LOG_FILE", std::env::temp_dir().join("ferros-no-command.log"))
        .stdin(Stdio::null())
        .output()
        .expect("run ferros");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr.contains("Usage: ferros"), "{stderr}");
    assert!(output.stdout.is_empty(), "{output:?}");
}
