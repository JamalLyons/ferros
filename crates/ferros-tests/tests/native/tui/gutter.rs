//! Real-process pty tests for breakpoints from the Source gutter (`b`/`F9`) on `dlopen_lib`:
//! `b` on a blank line inside `main` previews where the breakpoint lands, says so on the
//! message line and marks the line it slid to; `b` again deletes it; lines with code carry a
//! dim `·` (`docs/design/tui.md`, keymap and E3).
//!
//! `dlopen_lib/main.rs` has a blank line right above the `symbol_name` marker, inside `main`.

use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};
use ferros_tests::{Fixture, fixture};

use super::run;

/// The source text of the `symbol_name` line, as the pane shows it.
const SYMBOL_TEXT: &str = r#"let symbol = CString::new\("dlopen_lib_entry"\)"#;

fn in_main(fixture: &Fixture, marker: &str) -> u32
{
    fixture.marker_line_in("dlopen_lib/main.rs", marker)
}

/// `ferros launch --tui` on `dlopen_lib` stopped at breakpoint 1 on `before_dlopen`, with
/// Source's cursor moved down to the blank line above `symbol_name`. Returns the screen and
/// the blank line.
fn on_the_blank_line(tag: &ferros_tests::harness::Tag, fixture: &Fixture) -> (TuiScreen, u32)
{
    let stop = in_main(fixture, "before_dlopen");
    let code = in_main(fixture, "symbol_name");
    let blank = code - 1;
    let mut tui = TuiScreen::launch_running(tag, fixture, &[&format!("break dlopen_lib/main.rs:{stop}"), "continue"]);
    tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
    // Lines that can take a breakpoint carry a dim dot before any is set there.
    tui.wait_for(&format!(r"· +{code}  +{SYMBOL_TEXT}"), TIMEOUT);
    for _ in stop..blank {
        tui.send_keys(b"j");
    }
    tui.wait_for(&format!(r"› {blank}  *(│|┃|$)"), TIMEOUT);
    (tui, blank)
}

#[test]
fn b_on_a_blank_line_sets_the_breakpoint_on_the_next_code_line_and_b_again_deletes_it()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let code = in_main(&fixture, "symbol_name");
        let (mut tui, blank) = on_the_blank_line(&tag, &fixture);

        tui.send_keys(b"b");
        tui.wait_for(
            &format!(r"line {blank} has no code: breakpoint 2 will be at line {code}"),
            TIMEOUT,
        );
        tui.wait_for(&format!(r"● +{code}  +{SYMBOL_TEXT}"), TIMEOUT);
        tui.send_keys(b"5");
        tui.wait_for(&format!(r"● +2  main\.rs:{code} "), TIMEOUT);
        tui.send_keys(b"1");

        // The cursor is still on the blank line: `b` again removes the breakpoint there.
        tui.send_keys(b"b");
        tui.wait_for(r"breakpoint 2 deleted", TIMEOUT);
        tui.wait_for(&format!(r"· +{code}  +{SYMBOL_TEXT}"), TIMEOUT);
        tui.send_keys(b"5");
        tui.wait_for(r"\[5 Breakpoints", TIMEOUT);
        assert!(
            tui.find(&format!("main.rs:{code}")).is_none(),
            "toggling twice left a breakpoint\n{}",
            tui.dump()
        );

        // `F9` (`ESC [ 2 0 ~`) is the same key, from any pane.
        tui.send_keys(b"\x1b[20~");
        tui.wait_for(&format!(r"breakpoint 3 will be at line {code}"), TIMEOUT);

        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

// Continuing to the slid breakpoint needs the continue key (#830).
#[test]
#[ignore = "needs run-control keys (#830)"]
fn a_breakpoint_set_from_a_blank_line_stops_the_next_continue_on_its_code_line()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let code = in_main(&fixture, "symbol_name");
        let (mut tui, blank) = on_the_blank_line(&tag, &fixture);

        tui.send_keys(b"b");
        tui.wait_for(&format!(r"line {blank} has no code"), TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 2", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{code}  +{SYMBOL_TEXT}"), TIMEOUT);

        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
