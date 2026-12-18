//! Real-process pty test for stopping at `main` in the TUI (#1139): `launch --tui
//! --stop-at-main` shows the first stop in `main` with no breakpoint left in the gutter,
//! and `:start` after the program exited relaunches it and runs it to `main` again.

use ferros_tests::fixture;
use ferros_tests::tui_screen::{Look, TIMEOUT, TuiScreen};

use super::run;

#[test]
fn stop_at_main_and_start_stop_in_main_without_a_breakpoint()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("hello");
        let line = fixture.marker_line("hello_print");
        let mut tui = TuiScreen::launch_looking(&tag, &fixture, &Look::default().arg("--stop-at-main"));
        tui.wait_for(r"■ STOPPED  breakpoint 1", TIMEOUT);
        let (_, row) = tui.wait_for(&format!(r"▶ +{line}  "), TIMEOUT);
        assert!(!row.contains('●'), "the run-to breakpoint is gone: {row:?}\n{}", tui.dump());

        tui.send_keys(b":c\r");
        tui.wait_for(r"□ EXITED  code 0", TIMEOUT);

        tui.send_keys(b":start\r");
        tui.wait_for(r"■ STOPPED  breakpoint 2", TIMEOUT);
        let (_, row) = tui.wait_for(&format!(r"▶ +{line}  "), TIMEOUT);
        assert!(!row.contains('●'), "{row:?}\n{}", tui.dump());
        tui.wait_for(r"no breakpoints: :break", TIMEOUT);
        tui.send_keys(b"7");
        tui.wait_for(r"\(ferros\) start", TIMEOUT);
        tui.wait_for(r"stopped: breakpoint 2 at ", TIMEOUT);
        tui.send_keys(b":breakpoints\r");
        tui.wait_for(r"no breakpoints", TIMEOUT);

        tui.send_keys(b":quit\r");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
