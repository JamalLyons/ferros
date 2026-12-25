//! `ferros launch --tui` on a pseudo-terminal, read as a screen grid (`docs/design/tui.md`,
//! T4). The driver is [`ferros_tests::tui_screen`]; assertions look at one row or one match,
//! never at a whole screen, pids, thread ids, addresses or times.
#![cfg(target_os = "macos")]

mod async_tasks;
mod attach;
mod breakpoints;
mod console;
mod default_on;
mod disasm;
mod exit;
mod gutter;
mod images;
mod launcher;
mod look;
mod memory;
mod mouse;
mod open_file;
mod output;
mod panics;
mod registers;
pub(crate) mod restore;
mod run_control;
mod source;
mod stack;
mod statusbar;
mod stdin;
mod stop_at_main;
mod threads;
mod threads_names;
mod variables;
mod watch;
mod watchpoints;
mod workflows;

use ferros_tests::harness::{self, TestContext};
use ferros_tests::tui_screen::{ROWS, Stdout, TIMEOUT, TuiScreen};
use ferros_tests::{fixture, transcript};

/// Runs `body` under [`harness::run`] after `ferros` is built and signed (the build can
/// outlast the harness deadline on a cold runner).
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// `stty -a` flags a cooked terminal with echo has set.
const COOKED: &[&str] = &["icanon", "echo", "isig", "icrnl", "opost"];

/// What the restore writes: leaving the alternate screen, mouse capture and bracketed paste.
const RESTORE: &[(&str, &str)] = &[
    ("alternate screen off", "\x1b[?1049l"),
    ("mouse capture off", "\x1b[?1000l"),
    ("bracketed paste off", "\x1b[?2004l"),
];

#[test]
fn launch_shows_the_program_stopped_at_entry_in_the_status_bar()
{
    run(|t| {
        let tag = t.tag();
        let tui = TuiScreen::launch(&tag, &fixture!("loop_counter"));

        let (row, line) = tui.wait_for(r"STOPPED", TIMEOUT);
        assert_eq!(row, 0, "the state is in the status bar, the top row\n{}", tui.dump());
        assert!(
            line.contains("at entry"),
            "no stop reason beside the state: {line:?}\n{}",
            tui.dump()
        );
        assert!(
            line.contains("ferros-fixture-loop_counter"),
            "the status bar does not name the program: {line:?}\n{}",
            tui.dump()
        );
        // The hints line is the bottom row and names the quit key.
        let hints = tui.row(ROWS - 1);
        assert!(
            hints.contains("quit"),
            "the bottom row is not the hints line: {hints:?}\n{}",
            tui.dump()
        );
    });
}

#[test]
fn q_quits_kills_the_launch_and_leaves_the_terminal_in_cooked_mode_with_echo()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("loop_counter"));
        tui.wait_for(r"STOPPED", TIMEOUT);

        tui.send_keys(b"qy");
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());
        // The release line is printed on the normal screen after the terminal is restored.
        tui.wait_for(r"^killed process \d+$", TIMEOUT);

        let modes = tui.terminal_modes();
        for flag in COOKED {
            assert!(
                modes.has(flag),
                "`{flag}` is off after quitting:\n{}\n{}",
                modes.text(),
                tui.dump()
            );
        }
        let raw = tui.raw_output();
        for (what, sequence) in RESTORE {
            assert!(
                raw.contains(sequence),
                "{what} ({sequence:?}) was never written\n{}",
                tui.dump()
            );
        }
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "a tagged process outlived the quit\n{}",
            tui.dump()
        );
    });
}

#[test]
fn tui_with_stdout_not_a_terminal_fails_before_launching()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch_with(&tag, &fixture!("loop_counter"), Stdout::Null);

        let status = tui.wait_exit();
        assert!(
            !status.success(),
            "ferros succeeded without a terminal stdout\n{}",
            tui.dump()
        );
        // The error goes to stderr, which is still the pty.
        tui.wait_for(r"--tui needs a terminal", TIMEOUT);
        assert!(
            tui.find("launched process").is_none(),
            "the program was launched anyway\n{}",
            tui.dump()
        );
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "a tagged process is still running\n{}",
            tui.dump()
        );
    });
}

#[test]
fn command_lines_run_before_the_first_stop_is_shown()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("tick_body");
        let tui = TuiScreen::launch_running(&tag, &fixture, &[&format!("break loop_counter.rs:{line}"), "continue"]);

        // The startup `continue` stopped at the breakpoint: not the entry stop.
        let (row, _) = tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        assert_eq!(row, 0, "the stop is in the status bar\n{}", tui.dump());
        assert!(tui.find("at entry").is_none(), "the entry stop is shown\n{}", tui.dump());
    });
}
