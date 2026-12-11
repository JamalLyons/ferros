//! Real-process pty tests for pane 5 (Breakpoints) on `dlopen_lib`: a breakpoint in the
//! library shows `◌` while the library is not loaded and `●` once it is, `Space` disables
//! one, `x` deletes one and `P` turns catch panic on (`docs/design/tui.md`, T4).
//!
//! `dlopen_lib/lib.rs` is the library `main.rs` loads with `dlopen`; the startup commands
//! (`-c`) set the breakpoints and continue to a stop before or after the load.

use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};
use ferros_tests::{Fixture, fixture};

use super::run;

fn in_loaded(fixture: &Fixture) -> u32
{
    fixture.marker_line_in("dlopen_lib/lib.rs", "in_loaded")
}

fn in_main(fixture: &Fixture, marker: &str) -> u32
{
    fixture.marker_line_in("dlopen_lib/main.rs", marker)
}

/// `ferros launch --tui` on `dlopen_lib` with a breakpoint in the library (1) and one in
/// `main` at `stop_at` (2), continued to breakpoint 2, the Breakpoints pane focused.
fn stopped_at(tag: &ferros_tests::harness::Tag, fixture: &Fixture, stop_at: &str) -> TuiScreen
{
    let library = format!("break dlopen_lib/lib.rs:{}", in_loaded(fixture));
    let main = format!("break dlopen_lib/main.rs:{}", in_main(fixture, stop_at));
    let mut tui = TuiScreen::launch_running(tag, fixture, &[&library, &main, "continue"]);
    tui.wait_for(r"STOPPED +breakpoint 2", TIMEOUT);
    tui.send_keys(b"5");
    tui.wait_for(r"\[5 Breakpoints", TIMEOUT);
    tui
}

#[test]
fn a_library_breakpoint_is_pending_before_dlopen_and_resolved_after_it()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let line = in_loaded(&fixture);

        let mut tui = stopped_at(&tag, &fixture, "before_dlopen");
        tui.wait_for(&format!(r"◌ +1  lib\.rs:{line} +pending: "), TIMEOUT);
        tui.wait_for(r"● +2  main\.rs:\d+ ", TIMEOUT);
        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());

        let tag = t.tag();
        let mut tui = stopped_at(&tag, &fixture, "after_dlopen");
        tui.wait_for(&format!(r"● +1  lib\.rs:{line} "), TIMEOUT);
        assert!(
            tui.find("pending:").is_none(),
            "the library breakpoint is still pending after dlopen\n{}",
            tui.dump()
        );
        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn space_disables_x_deletes_and_p_turns_catch_panic_on()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let line = in_loaded(&fixture);
        let mut tui = stopped_at(&tag, &fixture, "after_dlopen");
        tui.wait_for(&format!(r"▶ ● +1  lib\.rs:{line} "), TIMEOUT);

        tui.send_keys(b" ");
        tui.wait_for(&format!(r"▶ ○ +1  lib\.rs:{line} "), TIMEOUT);
        tui.send_keys(b" ");
        tui.wait_for(&format!(r"▶ ● +1  lib\.rs:{line} "), TIMEOUT);

        tui.send_keys(b"x");
        tui.wait_for(r"▶ ● +2  main\.rs:\d+ ", TIMEOUT);
        assert!(
            tui.find(&format!(" 1  lib.rs:{line}")).is_none(),
            "breakpoint 1 is still listed\n{}",
            tui.dump()
        );

        tui.wait_for(r"catch panic: off", TIMEOUT);
        tui.send_keys(b"P");
        tui.wait_for(r"catch panic: on", TIMEOUT);

        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

// The pending to resolved change while running, and a disabled breakpoint not stopping,
// need the continue key (#830).
#[test]
#[ignore = "needs run-control keys (#830)"]
fn a_pending_breakpoint_resolves_on_continue_and_a_disabled_one_does_not_stop()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let line = in_loaded(&fixture);
        let mut tui = stopped_at(&tag, &fixture, "before_dlopen");
        tui.wait_for(&format!(r"◌ +1  lib\.rs:{line} "), TIMEOUT);

        // Disable breakpoint 2 (in main); continue stops only in the library.
        tui.send_keys(b"j ");
        tui.wait_for(r"○ +2  main\.rs:\d+ ", TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"breakpoint 1 resolved in libdlopen_lib\.dylib", TIMEOUT);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"● +1  lib\.rs:{line} "), TIMEOUT);

        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
