//! Real-process pty tests for the status bar (`docs/design/tui.md`, T4): an attach says
//! `attached`, never `at entry`, and a running program shows its time running, which a stop
//! replaces with the stop reason.

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

/// Ctrl-C typed at the terminal (raw mode turns it into a key).
const CTRL_C: &[u8] = b"\x03";

#[test]
fn after_attach_the_status_bar_says_stopped_attached_never_at_entry()
{
    run(|t| {
        let target = t.spawn(&fixture!("loop_counter"), &["1000000"]);
        let pid = target.pid().raw();
        let tag = t.tag();
        let mut tui = TuiScreen::attach(&tag, pid);
        let (row, _) = tui.wait_for(r"■ STOPPED  attached", TIMEOUT);
        assert_eq!(row, 0, "the state is in the status bar\n{}", tui.dump());
        let bar = tui.row(0);
        assert!(bar.contains(&format!("pid {pid} · attached")), "{bar:?}\n{}", tui.dump());
        assert!(bar.contains("loop_counter"), "the program is named: {bar:?}");
        assert!(!bar.contains("at entry"), "{bar:?}");

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn a_running_program_shows_its_time_and_an_interrupt_shows_the_reason()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("loop_counter"));
        let (row, _) = tui.wait_for(r"■ STOPPED  at entry", TIMEOUT);
        assert_eq!(row, 0, "{}", tui.dump());
        assert!(tui.row(0).contains("· launched"), "{}", tui.dump());

        tui.send_keys(b":continue\r");
        tui.wait_for(r"▶ RUNNING 0:00", TIMEOUT);
        // The clock moves on its own, with no key and no event.
        tui.wait_for(r"▶ RUNNING 0:0[1-9]", TIMEOUT);

        tui.send_keys(CTRL_C);
        let (row, _) = tui.wait_for(r"■ STOPPED  interrupted", TIMEOUT);
        assert_eq!(row, 0, "{}", tui.dump());
        assert!(!tui.row(0).contains("RUNNING"), "{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
