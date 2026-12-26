//! Real-process pty tests for the run-control keys (`docs/design/tui.md`, "Keymap (normal
//! mode)", T4): `n` moves the current line `▶`, `c` runs to a breakpoint, `Ctrl-C` and `F6`
//! interrupt a running program even while the driver waits on a long request, `r` after an
//! exit relaunches with the breakpoints kept, and `q` asks before killing a launched program.

use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};
use ferros_tests::{fixture, harness};

use super::run;

/// Ctrl-C typed at the terminal (raw mode turns it into a key).
const CTRL_C: &[u8] = b"\x03";

/// `F6`, as xterm sends it.
const F6: &[u8] = b"\x1b[17~";

#[test]
fn n_moves_the_current_line_and_c_runs_to_the_breakpoint_again()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let call = fixture.marker_line("loop_call");
        let progress = fixture.marker_line("loop_progress");
        let break_at = format!("break loop_counter.rs:{call}");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{call}  "), TIMEOUT);

        tui.send_keys(b"n");
        tui.wait_for(r"STOPPED +step", TIMEOUT);
        tui.wait_for(&format!(r"▶ +{progress}  "), TIMEOUT);
        // The breakpoint line keeps its `●` and loses `▶`.
        tui.wait_for(&format!(r"● +{call}  "), TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{call}  "), TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// Issue #1440: `f` finishes the frame selected with `u`, as `finish` does after `up`.
#[test]
fn f_after_u_finishes_the_selected_frame()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("nested_calls");
        let call_c = fixture.marker_line("call_c");
        let call_b = fixture.marker_line("call_b");
        let break_at = format!("break nested_calls.rs:{}", fixture.marker_line("in_c"));
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);

        tui.send_keys(b"u");
        tui.wait_for(&format!(r"▶ +{call_c}  "), TIMEOUT);
        tui.send_keys(b"f");
        tui.wait_for(r"STOPPED +step", TIMEOUT);
        tui.wait_for(&format!(r"▶ +{call_b}  "), TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn ctrl_c_and_f6_interrupt_a_running_program()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("loop_counter"));
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);

        tui.send_keys(b"c");
        tui.wait_for(r"▶ RUNNING", TIMEOUT);
        // A run key while running only hints.
        tui.send_keys(b"n");
        tui.wait_for(r"the program is running: Ctrl-C interrupts it", TIMEOUT);
        tui.send_keys(CTRL_C);
        tui.wait_for(r"■ STOPPED  interrupted", TIMEOUT);

        tui.send_keys(b"c");
        tui.wait_for(r"▶ RUNNING", TIMEOUT);
        tui.send_keys(F6);
        tui.wait_for(r"■ STOPPED  interrupted", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// `n` on a loop written on one source line never reaches another line, so the step does
/// not end on its own; `Ctrl-C` ends it. Raw mode turns `Ctrl-C` into a key, so no terminal
/// `SIGINT` reaches the program: only the controller's interrupt can stop it.
#[test]
fn ctrl_c_ends_a_step_that_never_leaves_its_line()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("hot_loop");
        let line = fixture.marker_line("spin_line");
        let break_at = format!("break hot_loop.rs:{line}");
        let mut tui = TuiScreen::launch_args(&tag, &fixture, &[&break_at, "continue"], &["one-line"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        // A breakpoint on the loop's line would end the step at once.
        tui.send_keys(b":delete 1\r");
        tui.wait_for(&format!(r"[^●]▶ +{line}  "), TIMEOUT);

        tui.send_keys(b"n");
        tui.wait_for(r"▶ RUNNING", TIMEOUT);
        tui.send_keys(CTRL_C);
        tui.wait_for(r"■ STOPPED  interrupted", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// A startup `continue` on `hot_loop`, which never stops, keeps the driver blocked in that
/// request: no stop has been shown yet. `Ctrl-C` goes through the driver's interrupter, not
/// its queue, so it still stops the program and the first stop shown is the interrupt.
#[test]
fn ctrl_c_interrupts_while_the_driver_is_blocked_in_a_long_request()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch_args(&tag, &fixture!("hot_loop"), &["continue"], &["2"]);
        tui.wait_for_busy(r"■ STARTING", TIMEOUT);
        // Let the request settle into its wait.
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            tui.find("STOPPED").is_none(),
            "the program stopped on its own\n{}",
            tui.dump()
        );

        tui.send_keys(CTRL_C);
        tui.wait_for(r"■ STOPPED  interrupted", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// The startup `continue` runs for some 400 ms (40 iterations of 10 ms) before its condition
/// holds, and the screen says `STARTING` with no output for longer than any short pause.
/// `wait_for` does not take that for the result: it returns once the request is served.
#[test]
fn a_wait_does_not_return_while_a_silent_request_runs()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let tick = fixture.marker_line("tick_body");
        let break_at = format!("break loop_counter.rs:{tick} if counter == 40");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);

        let (_, bar) = tui.wait_for(r"■ (STARTING|STOPPED)", TIMEOUT);
        assert!(bar.contains("STOPPED  breakpoint 1"), "{bar:?}\n{}", tui.dump());

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn r_after_the_exit_relaunches_with_the_breakpoints_kept()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let call = fixture.marker_line("loop_call");
        let break_at = format!("break loop_counter.rs:{call}");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);

        // While the program lives, `r` asks; any other key keeps it.
        tui.send_keys(b"r");
        tui.wait_for(r"relaunch\? .*y relaunches", TIMEOUT);
        tui.send_keys(b"x");
        tui.send_keys(b":kill\r");
        tui.wait_for(r"EXITED", TIMEOUT);
        tui.wait_for(r"r relaunch", TIMEOUT);

        tui.send_keys(b"r");
        tui.wait_for(r"relaunched process \d+ \(stopped at entry\)", TIMEOUT);
        tui.wait_for(r"■ STOPPED  at entry", TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{call}  "), TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

#[test]
fn q_asks_before_killing_the_launch_and_y_quits_cleanly()
{
    run(|t| {
        let tag = t.tag();
        let mut tui = TuiScreen::launch(&tag, &fixture!("loop_counter"));
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);

        tui.send_keys(b"q");
        tui.wait_for(r"quit and kill the program\? y quits", TIMEOUT);
        // Any other key keeps the session.
        tui.send_keys(b"n");
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);
        assert!(
            !harness::tagged_pids(tag.as_str()).is_empty(),
            "the program died without a yes\n{}",
            tui.dump()
        );

        tui.send_keys(b"q");
        tui.wait_for(r"quit and kill the program\?", TIMEOUT);
        tui.send_keys(b"y");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
        tui.wait_for(r"^killed process \d+$", TIMEOUT);
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "a tagged process outlived the quit\n{}",
            tui.dump()
        );
    });
}
