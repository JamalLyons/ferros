//! Real-process pty tests of the TUI's mouse (`docs/design/tui.md`, "Mouse"; decision 8):
//! capture is on by default and a click focuses the pane under the pointer; `--no-mouse`
//! never writes a mouse-capture sequence.

use ferros_tests::fixture;
use ferros_tests::tui_screen::{Look, TIMEOUT, TuiScreen};

use super::run;

/// Every sequence crossterm's `EnableMouseCapture` and `DisableMouseCapture` write: the
/// press, drag and any-motion modes and the urxvt and SGR encodings, each on and off.
const CAPTURE: &[&str] = &[
    "\x1b[?1000h",
    "\x1b[?1002h",
    "\x1b[?1003h",
    "\x1b[?1015h",
    "\x1b[?1006h",
    "\x1b[?1000l",
    "\x1b[?1002l",
    "\x1b[?1003l",
    "\x1b[?1015l",
    "\x1b[?1006l",
];

/// An SGR-encoded left press at the 0-based `row` and `col`, as a terminal sends it.
fn left_press(row: u16, col: u16) -> Vec<u8>
{
    format!("\x1b[<0;{};{}M", col + 1, row + 1).into_bytes()
}

#[test]
fn mouse_capture_is_on_by_default_and_a_click_on_a_tab_focuses_its_pane()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("loop_counter"));
        tui.wait_for(r"STOPPED", TIMEOUT);
        assert!(
            tui.raw_output().contains("\x1b[?1000h"),
            "mouse capture was not turned on\n{}",
            tui.dump()
        );

        // 120×34 is the medium class: Threads is a hidden tab of the Stack/Threads group.
        let (row, col) = tui.find("4 Threads").expect("the Threads tab");
        tui.send_keys(&left_press(row, col));
        tui.wait_for(r"\[4 Threads\]", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn no_mouse_writes_no_mouse_capture_sequence()
{
    run(|t| {
        let tag = t.tag();
        let look = Look::default().arg("--no-mouse");
        let mut tui = TuiScreen::launch_looking(&tag, &fixture!("loop_counter"), &look);
        tui.wait_for(r"STOPPED", TIMEOUT);
        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
        tui.wait_for(r"^killed process \d+$", TIMEOUT);

        let raw = tui.raw_output();
        for sequence in CAPTURE {
            assert!(!raw.contains(sequence), "--no-mouse wrote {sequence:?}\n{}", tui.dump());
        }
        // The rest of the restore still ran.
        assert!(
            raw.contains("\x1b[?2004l"),
            "bracketed paste was not turned off\n{}",
            tui.dump()
        );
    });
}
