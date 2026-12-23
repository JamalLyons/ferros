//! Real-process pty tests for the user stories U1-U8 of `docs/design/tui.md` (section 1,
//! "Who it is for and the top workflows"), one test per story, each driving the whole
//! story end to end through keys and `:` commands against a fixture.

use std::time::{Duration, Instant};

use ferros_tests::tui_screen::{TIMEOUT, TuiScreen};
use ferros_tests::{fixture, harness};

use super::run;

/// U1: launch, break, step in and out, inspect a struct, step over `format!` with the
/// default step filter (it lands on the user's next line, not in `core::fmt`), continue to
/// the end.
#[test]
fn u1_launch_break_step_inspect_continue()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("step_targets");
        let call_add = fixture.marker_line("call_add");
        let in_add = fixture.marker_line("in_add");
        let after_add = fixture.marker_line("after_add");
        let call_format = fixture.marker_line("call_format");
        let after_format = fixture.marker_line("after_format");
        let mut tui = TuiScreen::launch(&tag, &fixture);
        tui.wait_for(r"■ STOPPED  at entry", TIMEOUT);

        tui.send_keys(format!(":break step_targets.rs:{call_add}\r").as_bytes());
        // At entry Source has no file to show: the Breakpoints pane lists it.
        tui.wait_for(&format!(r"● +1  step_targets\.rs:{call_add} "), TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{call_add}  "), TIMEOUT);

        // `s` enters `add`, `f` returns to `with_owner`, `n` reaches the next line.
        tui.send_keys(b"s");
        tui.wait_for(&format!(r"▶ +{in_add}  "), TIMEOUT);
        tui.wait_for(&format!(r"▶ 0 .*step_targets\.rs:{in_add}│"), TIMEOUT);
        tui.send_keys(b"f");
        tui.wait_for(&format!(r"▶ 0 .*step_targets\.rs:{call_add}│"), TIMEOUT);
        tui.send_keys(b"n");
        tui.wait_for(r"STOPPED +step", TIMEOUT);
        tui.wait_for(&format!(r"▶ +{after_add}  "), TIMEOUT);

        // Inspect: the struct's fields are read from the program.
        tui.send_keys(b":expand point\r");
        tui.wait_for(r"\[2 Variables\]", TIMEOUT);
        let (point_row, _) = tui.wait_for(r"▾ point ", TIMEOUT);
        let (x_row, _) = tui.wait_for(r"  x +3\b", TIMEOUT);
        assert_eq!(x_row, point_row + 1, "`x` is under `point`\n{}", tui.dump());
        tui.wait_for(r"  y +4\b", TIMEOUT);

        // `s` on a `format!` line runs over the standard library (step filter `std`).
        tui.send_keys(format!(":break step_targets.rs:{call_format}\r").as_bytes());
        tui.send_keys(b"1c");
        tui.wait_for(r"STOPPED +breakpoint 2", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{call_format}  "), TIMEOUT);
        tui.send_keys(b"s");
        tui.wait_for(&format!(r"▶ +{after_format}  "), TIMEOUT);
        tui.wait_for(&format!(r"▶ 0 .*step_targets\.rs:{after_format}│"), TIMEOUT);
        assert!(
            tui.find("core::fmt").is_none() && tui.find("rt.rs").is_none(),
            "`s` stopped in the standard library\n{}",
            tui.dump()
        );

        tui.send_keys(b"c");
        tui.wait_for(r"□ EXITED  code 0", TIMEOUT);
        tui.send_keys(b"q");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "a tagged process outlived the quit\n{}",
            tui.dump()
        );
    });
}

/// U2: attach to a running program, set a breakpoint while it runs, stop there, inspect
/// its argument, detach and leave it running.
#[test]
fn u2_attach_break_inspect_detach()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        let tick = fixture.marker_line("tick_body");
        let mut target = t.spawn(&fixture, &["1000000"]);
        let pid = target.pid().raw();
        let tag = t.tag();
        let mut tui = TuiScreen::attach(&tag, pid);
        tui.wait_for(r"■ STOPPED  attached", TIMEOUT);

        tui.send_keys(b"c");
        tui.wait_for(r"▶ RUNNING", TIMEOUT);
        tui.send_keys(format!(":break loop_counter.rs:{tick}\r").as_bytes());
        tui.wait_for(r"■ STOPPED  breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{tick}  "), TIMEOUT);
        // Variables shows `tick`'s argument.
        tui.wait_for(r"  counter +\d+", TIMEOUT);

        tui.send_keys(b"q");
        tui.wait_for(r"detach and leave it running\?", TIMEOUT);
        tui.send_keys(b"y");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
        tui.wait_for(&format!(r"^detached from process {pid}$"), TIMEOUT);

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
        drop(target);
    });
}

/// U3: `P` turns catch panic on, `c` lands on the panic with its message, the stack starts
/// at the user's frame, its argument is shown, and `u` walks up to the call in `main`.
#[test]
fn u3_catch_a_panic_and_walk_up_the_stack()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("panics");
        let panic_line = fixture.marker_line("formatted_panic");
        let call = fixture.marker_line("call_formatted");
        let mut tui = TuiScreen::launch_args(&tag, &fixture, &[], &["--after-breakpoint"]);
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);

        tui.send_keys(b"P");
        tui.wait_for(r"catch panic: on", TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +panic", TIMEOUT);
        tui.wait_for(r"│ boom 7 +│", TIMEOUT);
        // The panic machinery is folded: the selected frame is the user's panicking one.
        tui.wait_for(&format!(r"▶ \d+ +\S*tr\S* +panics\.rs:{panic_line}│"), TIMEOUT);
        tui.wait_for(r"  value +7\b", TIMEOUT);

        tui.send_keys(b"u");
        tui.wait_for(&format!(r"▶ \d+ +\S*ma\S* +panics\.rs:{call}│"), TIMEOUT);
        tui.wait_for(&format!(r"▶ +{call}  "), TIMEOUT);
        tui.wait_for(r"  value +7\b", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// U4: a conditional breakpoint set at entry and a logpoint added while the program runs:
/// logpoint lines stream into Output while it runs, and the program stops only on the
/// iteration the condition picks.
#[test]
fn u4_logpoint_streams_while_a_conditional_breakpoint_waits()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("loop_counter");
        let tick = fixture.marker_line("tick_body");
        let progress = fixture.marker_line("loop_progress");
        let mut tui = TuiScreen::launch(&tag, &fixture);
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);

        // About three seconds of 10 ms iterations before the condition holds. With both
        // breakpoints trapping every iteration, a CI runner takes about 75 ms an iteration.
        tui.send_keys(format!(":break loop_counter.rs:{tick} if counter == 300\r").as_bytes());
        tui.wait_for(&format!(r"◐ +1  loop_counter\.rs:{tick} +if counter == 300"), TIMEOUT);
        tui.send_keys(b"6c");
        tui.wait_for(r"\[6 Output\]", TIMEOUT);
        tui.wait_for(r"▶ RUNNING", TIMEOUT);

        tui.send_keys(format!(":break loop_counter.rs:{progress} log \"c={{counter}}\"\r").as_bytes());
        // `wait_for` needs a moment with nothing left to draw, which streaming output may not
        // give: poll for the first logpoint line, and check the program still runs.
        let deadline = Instant::now() + TIMEOUT;
        while tui.find("◆ log 2: c=").is_none() {
            assert!(Instant::now() < deadline, "no logpoint line streamed\n{}", tui.dump());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            tui.row(0).contains("RUNNING"),
            "the program stopped before a logpoint line streamed\n{}",
            tui.dump()
        );

        tui.wait_for(r"STOPPED +breakpoint 1", Duration::from_secs(60));
        tui.wait_for(r"◆ log 2: c=300\b", TIMEOUT);
        assert!(
            tui.find("c=301").is_none(),
            "the program ran past the conditional breakpoint\n{}",
            tui.dump()
        );
        tui.send_keys(b"7:print counter\r");
        tui.wait_for(r"counter: u64 = 300", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// U5: `n` over a call that waits on a `std::thread::scope` worker returns (the worker is
/// not kept suspended), then a stop on a worker lists every thread with the worker's frame.
#[test]
fn u5_next_over_a_scoped_thread_call_and_a_worker_stop()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("join_worker");
        let call_scope = fixture.marker_line("call_scope");
        let after_scope = fixture.marker_line("after_scope");
        let in_worker = fixture.marker_line("in_worker");
        let break_at = format!("break join_worker.rs:{call_scope}");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{call_scope}  "), TIMEOUT);

        tui.send_keys(b"n");
        tui.wait_for(r"STOPPED +step", TIMEOUT);
        tui.wait_for(&format!(r"▶ +{after_scope}  "), TIMEOUT);

        // The next worker (`join_spawned`'s) stops on its own thread.
        tui.send_keys(format!(":break join_worker.rs:{in_worker}\r").as_bytes());
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 2", TIMEOUT);
        tui.send_keys(b"4z");
        let (_, title) = tui.wait_for(r"\[4 Threads\] \d+", TIMEOUT);
        let count: usize = title
            .split("[4 Threads]")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|number| number.parse().ok())
            .unwrap_or_else(|| panic!("no thread count in {title:?}\n{}", tui.dump()));
        assert!(count >= 2, "the worker is not listed beside main\n{}", tui.dump());
        tui.wait_for(
            &format!(r"▶ \d+  tid \d+ +\S*worker_sum .*join_worker\.rs:{in_worker}"),
            TIMEOUT,
        );

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// U6: a breakpoint in a library loaded later with `dlopen` is pending (`◌`), resolves
/// (`●`) when the library loads, and stops there.
#[test]
fn u6_a_dlopen_breakpoint_goes_pending_resolved_then_stops()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("dlopen_lib");
        let line = fixture.marker_line_in("dlopen_lib/lib.rs", "in_loaded");
        let mut tui = TuiScreen::launch(&tag, &fixture);
        tui.wait_for(r"STOPPED +at entry", TIMEOUT);

        tui.send_keys(format!(":break dlopen_lib/lib.rs:{line}\r").as_bytes());
        tui.send_keys(b"5");
        tui.wait_for(r"\[5 Breakpoints", TIMEOUT);
        tui.wait_for(&format!(r"◌ +1  lib\.rs:{line} +pending: "), TIMEOUT);

        tui.send_keys(b"c");
        tui.wait_for(r"breakpoint 1 resolved in libdlopen_lib\.dylib", TIMEOUT);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"● +1  lib\.rs:{line} "), TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{line}  "), TIMEOUT);
        tui.wait_for(r"  input +5\b", TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}

/// U7: the program runs to its exit; `r` relaunches it and the breakpoint set in the
/// first run stops the second.
#[test]
fn u7_relaunch_after_the_exit_keeps_the_breakpoints()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("exit_code");
        let line = fixture.marker_line("before_exit");
        let break_at = format!("break exit_code.rs:{line}");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);

        tui.send_keys(b"c");
        tui.wait_for(r"□ EXITED  code 7", TIMEOUT);
        tui.send_keys(b"r");
        tui.wait_for(r"relaunched process \d+ \(stopped at entry\)", TIMEOUT);
        tui.wait_for(r"■ STOPPED  at entry", TIMEOUT);
        tui.send_keys(b"c");
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.wait_for(&format!(r"●▶ +{line}  "), TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
        assert!(
            harness::tagged_pids(tag.as_str()).is_empty(),
            "a tagged process outlived the quit\n{}",
            tui.dump()
        );
    });
}

/// U8: commands without a key run after `:` with the REPL's output in Console:
/// `:registers`, `:print` of a field index path, and `:memory` at the `sp` registers printed.
#[test]
fn u8_registers_memory_and_print_a_path_reach_console()
{
    run(|t| {
        let tag = t.tag();
        let fixture = fixture!("values_paths");
        let line = fixture.marker_line("value_tree");
        let break_at = format!("break values_paths.rs:{line}");
        let mut tui = TuiScreen::launch_running(&tag, &fixture, &[&break_at, "continue"]);
        tui.wait_for(r"STOPPED +breakpoint 1", TIMEOUT);
        tui.send_keys(b"7z");
        tui.wait_for(r"\[7 Console\] zoomed", TIMEOUT);

        // `registers` prints more lines than Console shows: `g` scrolls to the top for `sp`.
        tui.send_keys(b":registers\r");
        tui.wait_for(r"x28 +0x[0-9a-f]{16}", TIMEOUT);
        tui.send_keys(b"g");
        tui.wait_for(r"\(ferros\) registers", TIMEOUT);
        let (_, sp_line) = tui.wait_for(r"sp +0x[0-9a-f]{16}", TIMEOUT);
        let sp = sp_line
            .split_whitespace()
            .find(|word| word.starts_with("0x"))
            .unwrap_or_else(|| panic!("no sp in {sp_line:?}\n{}", tui.dump()))
            .to_owned();
        tui.send_keys(b"G");

        tui.send_keys(b":print inventory.big[3]\r");
        tui.wait_for(r"\(ferros\) print inventory\.big\[3\]", TIMEOUT);
        tui.wait_for(r"inventory\.big\[3\]: u64 = 3\b", TIMEOUT);

        tui.send_keys(format!(":memory {sp} 16\r").as_bytes());
        tui.wait_for(&format!(r"\(ferros\) memory {sp} 16"), TIMEOUT);
        tui.wait_for(&format!(r"{sp} +( [0-9a-f]{{2}}){{16}} +\|"), TIMEOUT);

        tui.send_keys(b"qy");
        assert!(tui.wait_exit().success(), "{}", tui.dump());
    });
}
