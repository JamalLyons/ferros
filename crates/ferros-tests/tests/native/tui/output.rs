//! Real-process pty tests for Pane 6 (Output): stdout/stderr marks, follow mode, and
//! responsiveness during a burst (`docs/design/tui.md`, T4).

use std::time::{Duration, Instant};

use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};
use ferros_tests::{fixture, harness};

use super::run;

#[test]
fn output_pane_focus_shows_empty_state_and_an_empty_pane_keeps_following()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("stdio_streams"));
        tui.wait_for(r"STOPPED", TIMEOUT);

        // Focus pane 6 (Output): becomes the active tab in the 120x34 medium layout.
        tui.send_keys(b"6");
        tui.wait_for(r"\[6 Output\]", TIMEOUT);
        tui.wait_for(r"\(no output yet\)", TIMEOUT);
        let (border_row, _) = tui.wait_for(r"follow ━*┛", TIMEOUT);

        // With nothing to scroll, `k` and `g` leave follow mode on; `G` keeps it on.
        tui.send_keys(b"kg");
        tui.send_keys(b"G");
        let (row, _) = tui.wait_for(r"follow ━*┛", TIMEOUT);
        assert_eq!(row, border_row, "the follow label stays on the Output border\n{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn stdio_streams_shows_stdout_and_stderr_with_marks()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("stdio_streams"));
        tui.wait_for(r"STOPPED", TIMEOUT);

        tui.send_keys(b"6");
        tui.wait_for(r"\[6 Output\]", TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"EXITED", TIMEOUT);

        tui.wait_for(r"  out: last line", TIMEOUT);
        tui.wait_for(r"! err: last line", TIMEOUT);

        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn stdio_burst_keeps_ui_responsive_within_one_second()
{
    // Asserts a wall-clock window: no other timing or spinner test on this Mac runs meanwhile.
    let _timing = harness::exclusive_timing();
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("stdio_burst"));
        tui.wait_for(r"STOPPED", TIMEOUT);

        tui.send_keys(b"6");
        tui.wait_for(r"\[6 Output\]", TIMEOUT);
        tui.send_keys(b"c");

        let pressed = Instant::now();
        tui.send_keys(b"z");
        tui.wait_for(r"\[6 Output\] zoomed", Duration::from_secs(1));
        assert!(
            pressed.elapsed() < Duration::from_secs(1),
            "key took {:?} during output burst\n{}",
            pressed.elapsed(),
            tui.dump()
        );

        tui.wait_for(r"EXITED", TIMEOUT);
        tui.wait_for(r"! err: before the stop", TIMEOUT);
        tui.wait_for(r"  out: after the stop", TIMEOUT);

        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// Output and logpoint lines written while the `-c` startup lines run the program
/// (#958) are in the Output pane, the logpoint line first, when the first stop shows.
#[test]
fn output_written_during_startup_lines_is_shown_before_the_first_stop()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("stdio_streams");
        let before = fixture.marker_line("before_first_lines");
        let after = fixture.marker_line("after_first_lines");
        let logpoint = format!("break stdio_streams.rs:{before} log \"about to write\"");
        let breakpoint = format!("break stdio_streams.rs:{after}");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&logpoint, &breakpoint, "continue"]);
        tui.wait_for(r"STOPPED +breakpoint 2", TIMEOUT);

        tui.send_keys(b"6");
        tui.wait_for(r"\[6 Output\]", TIMEOUT);
        let (log, _) = tui.wait_for(r"◆ log 1: about to write", TIMEOUT);
        let (out, _) = tui.wait_for(r"  out: first line", TIMEOUT);
        let (err, _) = tui.wait_for(r"! err: first line", TIMEOUT);
        // stdout and stderr are separate pipes read by separate threads, so the order
        // between them is not fixed; the logpoint runs before either write.
        assert!(log < out && log < err, "Output lines out of order\n{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
