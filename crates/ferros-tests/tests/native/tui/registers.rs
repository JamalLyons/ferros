//! Real-process pty tests for pane 8 (Registers): frame 0's `pc` is the stop address the
//! Console's `:regs` prints, `x` shows it in decimal, and a step marks the moved `pc` (`docs/design/tui.md`, section 2).

use ferros_tests::fixture;
use ferros_tests::tui_screen::TIMEOUT;

use super::run;

#[test]
fn registers_pc_matches_the_consoles_regs_and_x_shows_it_in_decimal()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("tick_body");
        let mut tui = ferros_tests::tui_screen::TuiScreen::launch_running(
            &tag,
            &fixture,
            &[&format!("break loop_counter.rs:{line}"), "continue"],
        );
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);

        // The Console's `:regs` names the stop address.
        tui.send_keys(b"7");
        tui.wait_for(r"\[7 Console\]", TIMEOUT);
        tui.send_keys(b":regs\r");
        tui.wait_for(r"\bx28 +0x", TIMEOUT);
        // The Console follows its end; `g` scrolls back to the command and its `pc` line.
        tui.send_keys(b"g");
        tui.wait_for(r"\(ferros\) regs", TIMEOUT);
        let (_, row) = tui.wait_for(r"\bpc +0x[0-9a-f]{16}\b", TIMEOUT);
        // The row starts with the pane's border: take the 18 characters after `pc`'s padding.
        let pc: String = row.split_once("pc ").map_or_else(
            || panic!("no pc value in {row:?}\n{}", tui.dump()),
            |(_, rest)| rest.trim_start().chars().take(18).collect(),
        );

        // Hide the Console behind Output (one tab group at this size), then open Registers:
        // the only `pc` row on screen is the pane's.
        tui.send_keys(b"6");
        tui.wait_for(r"\[6 Output\]", TIMEOUT);
        assert!(
            tui.find("(ferros) regs").is_none(),
            "the Console is still shown\n{}",
            tui.dump()
        );
        tui.send_keys(b"8");
        tui.wait_for(r"\[8 Registers\]", TIMEOUT);
        tui.wait_for(&format!(r"\bpc +{pc}\b"), TIMEOUT);
        tui.wait_for(r" hex ", TIMEOUT);

        let value = u64::from_str_radix(pc.trim_start_matches("0x"), 16).expect("hex pc");
        tui.send_keys(b"x");
        tui.wait_for(&format!(r"\bpc +{value}\b"), TIMEOUT);
        tui.wait_for(r" dec ", TIMEOUT);

        // A step moves pc: frame 0 at the next stop marks it with the changed glyph, not only
        // color. The step can stop in a frame inlined into `tick`; `d` goes back to frame 0.
        tui.send_keys(b"n");
        tui.wait_for(r"STOPPED +step", TIMEOUT);
        tui.send_keys(b"d");
        tui.wait_for(r"#0 ", TIMEOUT);
        tui.wait_for(r"• pc +\d", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
