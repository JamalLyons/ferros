//! Real-process pty test for the panic strip: `P` turns catch panic on, `:continue` runs into
//! the `panics` fixture's panic (the `c` key arrives with #830), and the `panicked` strip shows the fixture's message, the
//! user's line and the unwind hint (`docs/design/tui.md`, T4).

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

#[test]
fn p_then_continue_stops_on_the_panic_with_the_panicked_strip_and_the_users_frame()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("panics");
        let line = fixture.marker_line("formatted_panic");
        let mut tui = TuiScreen::launch(&tag, &fixture);
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);

        tui.send_keys(b"P");
        tui.wait_for(r"catch panic: on", TIMEOUT);
        // The `c` key is #830's; `:continue` resumes the same way.
        tui.send_keys(b":continue\r");

        let (title, _) = tui.wait_for(r"panicked", TIMEOUT);
        let (message, _) = tui.wait_for(r"│ boom 7 +│", TIMEOUT);
        assert_eq!(message, title + 1, "the message is the strip's first line\n{}", tui.dump());
        let (place, _) = tui.wait_for(
            &format!(r"at \S*panics\.rs:{line} · thread \d+ · c lets the panic unwind"),
            TIMEOUT,
        );
        assert_eq!(place, title + 2, "the place is the strip's second line\n{}", tui.dump());
        tui.wait_for(r"stopped: panic \(catch panic is on; P turns it off\)", TIMEOUT);
        // The stack starts at the user's panicking frame: the panic machinery is folded.
        let (row, frame) = tui.wait_for(&format!(r"▶ \d+ +\S+ +panics\.rs:{line}│"), TIMEOUT);
        assert!(
            tui.row(row - 1).contains("[3 Stack]"),
            "the user's frame is not the Stack's first row: {frame:?}\n{}",
            tui.dump()
        );
        assert!(
            tui.find("panic_fmt").is_none(),
            "the panic machinery is listed above the user's frame\n{}",
            tui.dump()
        );

        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
