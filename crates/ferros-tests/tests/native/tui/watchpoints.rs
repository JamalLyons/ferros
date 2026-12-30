//! Real-process pty tests for hardware watchpoints in the TUI (#874): `W` on a Variables row
//! sets one, the Breakpoints pane lists it with its own mark, `c` stops on the next write
//! with the old and new value in the status bar, and `x` deletes it. The REPL's `:watch`,
//! `:unwatch` and `:watchpoints` manage the same watchpoints from the `:` line (#1147).

use ferros_tests::fixture;
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};

use super::run;

/// Stop `loop_counter` at `loop_progress` of the first iteration (`counter` is 1), select
/// `counter` in Variables and press `W`.
fn watching_counter(tag: &ferros_tests::harness::Tag) -> TuiScreen
{
    let fixture = fixture!("loop_counter");
    let line = fixture.marker_line("loop_progress");
    let mut tui = TuiScreen::launch_running(tag, &fixture, &[&format!("break loop_counter.rs:{line}"), "continue"]);
    tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
    tui.send_keys(b"2");
    tui.wait_for(r"\[2 Variables\]", TIMEOUT);
    // `:expand` selects the value it names.
    tui.send_keys(b":expand counter\r");
    tui.wait_for(r"┃▶? *counter +1 *┃", TIMEOUT);
    tui.send_keys(b"W");
    tui.wait_for(r"watchpoint 1: counter \(8 bytes, write\)", TIMEOUT);
    tui
}

#[test]
fn w_on_a_loop_counter_then_c_stops_on_the_next_write_with_old_and_new()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = watching_counter(&tag);

        // Listed after the breakpoint, with its own mark and no hits yet.
        tui.send_keys(b"5");
        tui.wait_for(r"\[5 Breakpoints", TIMEOUT);
        let (breakpoint, _) = tui.wait_for(r"● +1  loop_counter\.rs:\d+ ", TIMEOUT);
        let (watchpoint, _) = tui.wait_for(r"◉ +1  counter +write  u64 +0", TIMEOUT);
        assert!(
            watchpoint > breakpoint,
            "the watchpoint follows the breakpoints\n{}",
            tui.dump()
        );

        // `counter = tick(counter)` of the second iteration writes 2 before the breakpoint.
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +watchpoint 1: counter 1 -> 2", TIMEOUT);
        tui.wait_for(r"◉ +1  counter +write  u64 +1", TIMEOUT);

        // The write is the last instruction before the breakpoint's line: that is hit next.
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);

        // It stays armed: the next write stops too.
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +watchpoint 1: counter 2 -> 3", TIMEOUT);
        tui.wait_for(r"◉ +1  counter +write  u64 +2", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn x_on_a_watchpoint_deletes_it_and_the_program_no_longer_stops_on_writes()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = watching_counter(&tag);
        tui.send_keys(b"5");
        tui.wait_for(r"\[5 Breakpoints", TIMEOUT);
        tui.wait_for(r"◉ +1  counter ", TIMEOUT);

        tui.send_keys(b"j");
        tui.wait_for(r"▶ ◉ +1  counter ", TIMEOUT);
        tui.send_keys(b"x");
        tui.wait_for(r"watchpoint 1 deleted", TIMEOUT);
        assert!(tui.find("◉").is_none(), "{}", tui.dump());

        // The next stop is the breakpoint, not the write before it.
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        assert!(tui.find("watchpoint 1:").is_none(), "{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn colon_watch_sets_a_hardware_watchpoint_and_colon_unwatch_deletes_it()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let line = fixture.marker_line("loop_progress");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&format!("break loop_counter.rs:{line}"), "continue"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);

        // The REPL's `watch`, not a watch expression: the Console prints the REPL's line
        // and the Breakpoints pane lists it at once.
        tui.send_keys(b":watch counter\r");
        tui.send_keys(b"7");
        tui.wait_for(r"watchpoint 1: counter \(8 bytes at 0x[0-9a-f]+, write\)", TIMEOUT);
        tui.send_keys(b"5");
        tui.wait_for(r"\[5 Breakpoints", TIMEOUT);
        tui.wait_for(r"◉ +1  counter +write  u64 +0", TIMEOUT);
        assert!(tui.find("Watch ").is_none(), "no watch expression was added\n{}", tui.dump());

        // `:watchpoints` lists the same one in the Console.
        tui.send_keys(b":watchpoints\r");
        tui.send_keys(b"7");
        tui.wait_for(r"1 counter write 8 bytes at 0x[0-9a-f]+ hits=0", TIMEOUT);

        tui.send_keys(b"5");
        tui.wait_for(r"\[5 Breakpoints", TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +watchpoint 1: counter 1 -> 2", TIMEOUT);
        tui.wait_for(r"◉ +1  counter +write  u64 +1", TIMEOUT);

        // `:unwatch 1` deletes it: the pane drops it and the next stop is the breakpoint.
        tui.send_keys(b":unwatch 1\r");
        tui.send_keys(b"7");
        tui.wait_for(r"deleted watchpoint 1", TIMEOUT);
        tui.send_keys(b"5");
        tui.wait_for(r"\[5 Breakpoints", TIMEOUT);
        tui.wait_for(r"catch panic: off", TIMEOUT);
        assert!(tui.find("◉").is_none(), "{}", tui.dump());
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
