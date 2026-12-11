//! Real-process pty test for pane 3 (Stack): a stop in the inlined `scaled` of
//! `inlined_calls` shows `[inlined]`, and `u` moves Source's `▶` to the caller line
//! (`docs/design/tui.md`, T4).

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

#[test]
fn an_inlined_stop_is_marked_and_u_moves_the_source_cursor_to_the_caller()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("inlined_calls");
        let in_scaled = fixture.marker_line("in_scaled");
        let call_scaled = fixture.marker_line("call_scaled");
        let break_at = format!("break inlined_calls.rs:{in_scaled}");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);

        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(r"\[inlined\]", TIMEOUT);
        let (inlined_row, _) = tui.wait_for(&format!(r"▶ +{in_scaled} "), TIMEOUT);

        // `u` selects the caller from Source, which has focus.
        tui.send_keys(b"u");
        let (caller_row, _) = tui.wait_for(&format!(r"▶ +{call_scaled} "), TIMEOUT);
        assert_ne!(caller_row, inlined_row, "▶ did not move\n{}", tui.dump());
        let inlined = tui.row(inlined_row);
        assert!(
            !inlined.contains(&format!("▶ {in_scaled}")) && !inlined.contains(&format!("▶  {in_scaled}")),
            "▶ is still on the inlined line: {inlined:?}\n{}",
            tui.dump()
        );

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
