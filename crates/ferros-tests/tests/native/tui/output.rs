//! Real-process pty tests for Pane 6 (Output): stdout/stderr marks, follow mode, and
//! responsiveness during a burst (`docs/design/tui.md`, T4).

use std::time::{Duration, Instant};

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

#[test]
fn output_pane_focus_shows_empty_state_and_follow_toggles_on_scroll()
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

        // Scrolling up pauses follow mode (border loses the `follow` label).
        tui.send_keys(b"k");
        tui.wait_for(r"━━━━━━━━━━━━━━┛", TIMEOUT);
        assert!(
            !tui.row(border_row).contains("follow"),
            "follow indicator should disappear from row {border_row} after scrolling up\n{}",
            tui.dump()
        );

        // `G` jumps to the tail and re-enables follow mode.
        tui.send_keys(b"G");
        tui.wait_for(r"follow ━*┛", TIMEOUT);

        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

// Blocked on run-control keys (#830) to continue past the entry stop.
#[test]
#[ignore = "needs run-control keys (#830)"]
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

// Blocked on run-control keys (#830) to continue past the entry stop.
#[test]
#[ignore = "needs run-control keys (#830)"]
fn stdio_burst_keeps_ui_responsive_within_one_second()
{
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
