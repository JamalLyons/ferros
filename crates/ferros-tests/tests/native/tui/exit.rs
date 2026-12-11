//! Real-process pty tests for the exited state (`docs/design/tui.md`, "States, pending work
//! and errors", T4): a program that runs to its end shows `□ EXITED code <n>` with its own
//! exit code, the panes say `program exited`, the hints offer `r relaunch`, and `r`
//! launches it again stopped at entry.

use ferros_tests::tui_screen::{ROWS, TIMEOUT, TuiScreen};
use ferros_tests::{fixture, harness};

use super::run;

#[test]
fn exit_code_runs_to_its_exit_shows_the_code_and_r_relaunches()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("exit_code");
        let mut tui = TuiScreen::launch(&tag, &fixture);
        tui.wait_for(r"■ STOPPED  at entry", TIMEOUT);

        tui.send_keys(b"c");
        // The fixture calls `std::process::exit(7)`.
        let (row, _) = tui.wait_for(r"□ EXITED  code 7", TIMEOUT);
        assert_eq!(row, 0, "the exit is in the status bar\n{}", tui.dump());
        let hints = tui.row(ROWS - 1);
        assert!(
            hints.contains("r relaunch") && hints.contains("q quit"),
            "the hints do not offer relaunch and quit: {hints:?}\n{}",
            tui.dump()
        );

        tui.send_keys(b"r");
        tui.wait_for(r"relaunched process \d+ \(stopped at entry\)", TIMEOUT);
        tui.wait_for(r"■ STOPPED  at entry", TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"□ EXITED  code 7", TIMEOUT);

        // Nothing is left to kill: `q` quits at once.
        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "a tagged process outlived the quit\n{}",
            tui.dump()
        );
    });
}

#[test]
fn source_says_program_exited_after_an_exit_at_a_breakpoint_line()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("exit_code");
        let line = fixture.marker_line("before_exit");
        let break_at = format!("break exit_code.rs:{line}");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);

        tui.send_keys(b"c");
        tui.wait_for(r"□ EXITED  code 7", TIMEOUT);
        // The last stop's file stays, titled as exited.
        tui.wait_for(r"exit_code\.rs · program exited", TIMEOUT);

        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
