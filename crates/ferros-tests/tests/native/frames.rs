//! Selected stack frame through the `frame`, `up`, and `down` commands (issue #382), and the
//! frame a stop selects (issue #586).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{BreakpointLocation, StopEvent};
use ferros_tests::fixture;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::transcript::{self, Transcript};

/// `up` twice from `level_c` selects `level_a` at its call of `level_b`. `down` past
/// frame 0 is an error and leaves that frame selected. A later `thread`, `next`, and
/// `continue` (the last reached by `up` from the new stop) each return the selection to
/// the stopped function's frame, and `help` lists the commands.
#[test]
fn up_selects_the_grandparent_and_the_selection_resets()
{
    // Build and sign `ferros` before the harness deadline starts (see `tests/native/cli.rs`).
    let _ = transcript::ferros_bin();
    harness::run(|t: &TestContext| {
        let fixture = fixture!("nested_calls");
        let in_c = fixture.marker_line("in_c");
        let call_b = fixture.marker_line("call_b");
        let after_calls = fixture.marker_line("after_calls");
        let break_in_c = format!("break nested_calls.rs:{in_c}");
        let break_after = format!("break nested_calls.rs:{after_calls}");
        let commands = vec![
            break_in_c.as_str(),
            break_after.as_str(),
            "continue",
            "up",
            "up",
            "frame",
            "backtrace",
            "down 3",
            "frame",
            "frame 2",
            "thread 0",
            "frame",
            "up",
            "up",
            "next",
            "frame",
            "up",
            "continue",
            "frame",
            "help",
        ];
        let tag = t.tag();
        let run = transcript::launch_batch(&tag, &fixture, &[], &commands);
        assert_eq!(run.status.code(), Some(1), "{}", transcript_of(&run));
        assert_eq!(run.stderr, "error: already at the newest frame\n", "{}", transcript_of(&run));

        let replies = command_replies(&run.stdout);
        let grandparent = frame_line(&replies, "frame", 0);
        assert!(grandparent.starts_with("#2 "), "{grandparent}");
        assert!(grandparent.contains("::level_a "), "{grandparent}");
        assert!(grandparent.contains(&format!("nested_calls.rs:{call_b}")), "{grandparent}");
        assert!(grandparent.contains(" * "), "{grandparent}");
        assert_eq!(
            marked_lines(command_reply(&replies, "backtrace", 0)),
            vec![grandparent.clone()],
            "{}",
            transcript_of(&run)
        );
        assert_eq!(frame_line(&replies, "frame", 1), grandparent, "down 3 changed the selection");
        assert_eq!(frame_line(&replies, "frame 2", 0), grandparent);

        let at_thread = frame_line(&replies, "frame", 2);
        assert!(at_thread.starts_with("#0 "), "{at_thread}");
        assert!(at_thread.contains("::level_c "), "{at_thread}");
        assert!(at_thread.contains(&format!("nested_calls.rs:{in_c}")), "{at_thread}");

        // `next` stops in `level_c`, whose frame it selects: frame 0 when nothing is inlined at
        // the new pc, else the frame after the inlined std callee (`wrapping_add`) there (#586).
        let after_next = frame_line(&replies, "frame", 3);
        assert!(after_next.starts_with("#0 ") || after_next.starts_with("#1 "), "{after_next}");
        assert!(after_next.contains("::level_c "), "{after_next}");

        // `continue` must clear a frame selected after `next`, not only a selection that is already 0.
        let before_continue = frame_line(&replies, "up", 4);
        assert!(
            !before_continue.starts_with("#0 "),
            "continue was not reached from an outer frame: {before_continue}"
        );
        let after_continue = frame_line(&replies, "frame", 4);
        assert!(after_continue.starts_with("#0 "), "{after_continue}");
        assert!(after_continue.contains("::main "), "{after_continue}");
        assert!(
            after_continue.contains(&format!("nested_calls.rs:{after_calls}")),
            "{after_continue}"
        );

        let help = command_reply(&replies, "help", 0);
        for name in ["frame", "up", "down"] {
            assert!(
                help.lines().any(|line| line.split_whitespace().next() == Some(name)),
                "help missing {name}:\n{help}"
            );
        }
    });
}

/// Issue #586: in `inlined_calls` (built at `opt-level = 1`) every pc of `caller` is in an
/// inlined `black_box`, and on the call line also in inlined `scaled`, so frame 0 is an
/// inlined callee. The stop banner names `caller`; the selected frame is `caller`'s, so
/// `locals` and `print` read `caller`'s variables and `backtrace` marks that frame while
/// still listing the inlined ones before it. `down` reaches the inlined `scaled`.
#[test]
fn a_stop_selects_the_frame_its_banner_names_in_front_of_inlined_callees()
{
    let _ = transcript::ferros_bin();
    harness::run(|t: &TestContext| {
        let fixture = fixture!("inlined_calls");
        let before_call = fixture.marker_line("before_call");
        let call_scaled = fixture.marker_line("call_scaled");
        let in_scaled = fixture.marker_line("in_scaled");
        let commands = vec![
            "break caller",
            "continue",
            "locals",
            "next",
            "backtrace 4",
            "locals",
            "print base",
            "down",
            "locals",
        ];
        let tag = t.tag();
        let run = transcript::launch_batch(&tag, &fixture, &[], &commands);
        assert_eq!(run.status.code(), Some(0), "{}", transcript_of(&run));
        let replies = command_replies(&run.stdout);

        let banner = |command: &str| {
            let reply = command_reply(&replies, command, 0);
            reply
                .lines()
                .nth(1)
                .unwrap_or_else(|| panic!("no position: {reply}"))
                .to_owned()
        };
        let at_break = banner("continue");
        assert!(
            at_break.contains("::caller at ") && at_break.ends_with(&format!("inlined_calls.rs:{before_call}")),
            "{}",
            transcript_of(&run)
        );
        let at_call = banner("next");
        assert!(
            at_call.contains("::caller at ") && at_call.ends_with(&format!("inlined_calls.rs:{call_scaled}")),
            "{}",
            transcript_of(&run)
        );

        let first_locals = command_reply(&replies, "locals", 0);
        assert!(first_locals.contains("start: u64 = 4"), "{}", transcript_of(&run));
        let backtrace = command_reply(&replies, "backtrace 4", 0);
        assert!(backtrace.starts_with("#0 "), "{}", transcript_of(&run));
        assert!(
            backtrace.lines().next().is_some_and(|line| line.ends_with("[inlined]")),
            "{backtrace}"
        );
        let selected = marked_lines(backtrace);
        assert_eq!(selected.len(), 1, "{backtrace}");
        assert!(
            selected[0].contains("::caller at ") && selected[0].ends_with(&format!("inlined_calls.rs:{call_scaled}")),
            "the banner's function is the selected frame: {backtrace}"
        );
        assert!(
            backtrace.contains("::scaled at ") && backtrace.contains(&format!("inlined_calls.rs:{in_scaled}")),
            "{backtrace}"
        );
        let caller_locals = command_reply(&replies, "locals", 1);
        assert!(caller_locals.contains("base: u64 = 5"), "{}", transcript_of(&run));
        assert_eq!(command_reply(&replies, "print base", 0).trim_end(), "base: u64 = 5");

        let down = frame_line(&replies, "down", 0);
        assert!(down.contains("::scaled at ") && down.ends_with("[inlined]"), "{down}");
        let scaled_locals = command_reply(&replies, "locals", 2);
        assert!(scaled_locals.contains("factor: u64 = 3"), "{}", transcript_of(&run));
    });
}

#[test]
fn non_selected_thread_stack_and_variables_can_be_inspected_without_changing_selection()
{
    harness::run(|t| {
        let fixture = fixture!("threads");
        let mut d = t.launch_with_args(&fixture, &["0", "1"]);
        let main = d.selected_thread().expect("main thread");
        let bp = d
            .set_breakpoint(BreakpointLocation::Line {
                file: "threads.rs".into(),
                line: fixture.marker_line("worker_body"),
            })
            .expect("worker breakpoint");
        d.resume().expect("resume");
        let event = d.wait(Some(Duration::from_secs(5))).expect("wait").expect("breakpoint stop");
        assert!(matches!(event, StopEvent::Breakpoint { .. }), "got {event:?}");
        // Drain a simultaneous second worker stop if both hit at once.
        while d
            .wait(Some(Duration::from_millis(20)))
            .expect("drain simultaneous stops")
            .is_some()
        {}
        let worker = d.selected_thread().expect("stopped worker");
        assert_ne!(worker, main);
        d.delete_breakpoint(bp).expect("delete breakpoint");

        d.select_thread(main).expect("select main");
        assert_eq!(d.selected_thread(), Some(main));

        let trace = d.stack_trace_with_registers_for(worker, 64).expect("worker trace");
        assert_eq!(d.selected_thread(), Some(main));
        assert!(!trace.frames().is_empty());
        assert!(trace.frames().iter().all(|frame| frame.thread == worker));
        let top = &trace.frames()[0];
        assert!(
            top.symbol
                .as_ref()
                .is_some_and(|symbol| symbol.display_name().ends_with("::worker_body")),
            "unexpected top frame for worker: {top:?}"
        );
        assert_eq!(
            top.location.as_ref().and_then(|location| location.line),
            Some(fixture.marker_line("worker_body"))
        );
        assert!(trace.frame_registers(0).is_some());

        let vars = d.frame_variables_for(worker, 0).expect("worker locals");
        assert!(vars.iter().any(|var| var.name == "id"), "expected `id` in {vars:?}");
        assert_eq!(d.selected_thread(), Some(main));

        let main_frames = d.stack_trace(64).expect("main trace");
        assert!(main_frames.iter().all(|frame| frame.thread == main));
        assert!(
            !main_frames[0]
                .symbol
                .as_ref()
                .is_some_and(|symbol| symbol.display_name().ends_with("::worker_body")),
            "main should not be in worker_body: {:?}",
            main_frames[0]
        );
    });
}

fn transcript_of(run: &Transcript) -> String
{
    // Built in pieces: one `format!` with both strings trips `large_stack_arrays`.
    let mut text = format!("status: {:?}", run.status);
    text.push_str("\nstdout:\n");
    text.push_str(&run.stdout);
    text.push_str("\nstderr:\n");
    text.push_str(&run.stderr);
    text
}

fn command_replies(stdout: &str) -> Vec<(&str, &str)>
{
    stdout
        .split("(ferros) ")
        .skip(1)
        .map(|chunk| chunk.split_once('\n').unwrap_or((chunk, "")))
        .collect()
}

fn command_reply<'a>(replies: &[(&'a str, &'a str)], command: &str, nth: usize) -> &'a str
{
    replies
        .iter()
        .filter(|(name, _)| *name == command)
        .nth(nth)
        .unwrap_or_else(|| panic!("no reply {nth} to {command:?} in {replies:?}"))
        .1
}

fn frame_line(replies: &[(&str, &str)], command: &str, nth: usize) -> String
{
    let output = command_reply(replies, command, nth);
    output
        .lines()
        .next()
        .unwrap_or_else(|| panic!("empty reply to {command}: {output:?}"))
        .to_owned()
}

fn marked_lines(output: &str) -> Vec<String>
{
    output
        .lines()
        .filter(|line| line.contains(" * "))
        .map(str::to_owned)
        .collect()
}
