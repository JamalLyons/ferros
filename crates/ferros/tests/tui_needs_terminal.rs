//! `ferros launch --tui` and `ferros attach --tui` refuse to start without a terminal
//! on stdin and stdout, before anything is launched or attached.
//!
//! Nextest gives the child pipes, never a terminal, so every case here is the refusal.
//! The pty tests that draw the TUI live in `ferros-tests` (`tests/native/tui/`).

use std::process::{Command, Stdio};

/// Run `ferros <args>` with stdin from /dev/null and stdout and stderr captured.
fn ferros(args: &[&str]) -> std::process::Output
{
    Command::new(env!("CARGO_BIN_EXE_ferros"))
        .args(args)
        .env("FERROS_LOG_FILE", std::env::temp_dir().join("ferros-tui-needs-terminal.log"))
        .stdin(Stdio::null())
        .output()
        .expect("run ferros")
}

#[test]
fn tui_without_a_terminal_fails_with_a_clear_error()
{
    // The program does not exist: the refusal comes before the launch would fail.
    let cases: Vec<Vec<&str>> = vec![
        vec!["launch", "--tui", "/nonexistent/ferros-tui-program"],
        vec!["attach", "--tui", "1"],
    ];
    for args in cases {
        let output = ferros(&args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert!(stderr.contains("--tui needs a terminal"), "{args:?}: {stderr}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
    }
}

#[test]
fn tui_with_json_is_a_clap_conflict()
{
    let output = ferros(&"launch --tui --json x".split(' ').collect::<Vec<_>>());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr.contains("cannot be used with"), "{stderr}");
}
