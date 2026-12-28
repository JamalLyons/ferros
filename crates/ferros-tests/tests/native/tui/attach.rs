//! Real-process pty test for `ferros attach --tui` (`docs/design/tui.md`, U2): the attach
//! shows `■ STOPPED  attached`, a breakpoint set while the program runs stops it there, and
//! `q` asks before detaching, after which the program keeps running.

use std::time::{Duration, Instant};

use ferros_tests::newer_compiler::{Newer, NewerCompiler};
use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};
use ferros_tests::{fixture, harness};

use super::run;

#[test]
fn attach_breaks_while_running_and_q_detaches_leaving_the_program_running()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        let tick = fixture.marker_line("tick_body");
        let mut target = t.spawn(&fixture, &["1000000"]);
        let pid = target.pid().raw();
        let tag = t.tag();
        let mut tui = TuiScreen::attach(&tag, pid);
        let (row, _) = tui.wait_for(r"■ STOPPED  attached", TIMEOUT);
        assert_eq!(row, 0, "the state is in the status bar\n{}", tui.dump());

        // `c` continues an attach (an attached process has no entry stop to `run` from).
        tui.send_keys(b"c");
        tui.wait_for(r"▶ RUNNING", TIMEOUT);
        // A breakpoint set while the program runs stops it there.
        tui.send_keys(format!(":break loop_counter.rs:{tick}\r").as_bytes());
        tui.wait_for(r"■ STOPPED  breakpoint 1", TIMEOUT);

        // `q` asks; any other key keeps the session.
        tui.send_keys(b"q");
        tui.wait_for(r"detach and leave it running\? y detaches", TIMEOUT);
        tui.send_keys(b"x");
        tui.wait_for(r"■ STOPPED  breakpoint 1", TIMEOUT);
        tui.send_keys(b"q");
        tui.wait_for(r"detach and leave it running\?", TIMEOUT);
        tui.send_keys(b"y");
        let status = tui.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}\n{}", tui.dump());
        tui.wait_for(&format!(r"^detached from process {pid}$"), TIMEOUT);

        // Detached and resumed: alive and not stopped, after ferros exited.
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let state = harness::process_state(pid);
            assert!(!state.is_empty(), "the attached program died\n{}", tui.dump());
            if !state.starts_with('T') {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the attached program is still stopped ({state})\n{}",
                tui.dump()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            matches!(target.try_wait(), Ok(None)),
            "the attached program exited after the detach\n{}",
            tui.dump()
        );
        // The test, not ferros, ends the program.
        drop(target);
        assert!(
            harness::process_state(pid).is_empty(),
            "the attached program outlived the test's kill"
        );
    });
}

/// Issue #1403: after an attach the Console says that the program comes from a Rust release
/// newer than the last verified one.
#[test]
fn attach_notes_an_unverified_compiler_in_the_console()
{
    run(|t| {
        let built = NewerCompiler::build(t, Newer::Both);
        let target = t.spawn(&built.fixture, &["wait"]);
        let tag = t.tag();
        let mut tui = TuiScreen::attach(&tag, target.pid().raw());
        tui.wait_for(r"■ STOPPED  attached", TIMEOUT);
        tui.send_keys(b"7");
        tui.wait_for(r"note: ", TIMEOUT);
        tui.wait_for(r"Rust 1\.999", TIMEOUT);
        tui.send_keys(b"q");
        tui.wait_for(r"detach and leave it running\?", TIMEOUT);
        tui.send_keys(b"y");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
        drop(target);
    });
}
