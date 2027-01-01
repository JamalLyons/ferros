//! T1 tests of the status bar's clock and T2 snapshots of the line in each state at 60, 80
//! and 200 columns.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use ferros_controller::{
    Address, BuildIdentity, CoroutineState, FaultCause, FaultKind, FrameKind, ImageRole, LoadedImage, ProcessOwnership,
    StopEvent, Target,
};

use super::*;
use crate::tui::glyphs::{ASCII, UNICODE};
use crate::tui::msg::{AwaitFrame, Msg, ProgramSnapshot, Update};
use crate::tui::state::AppState;
use crate::tui::test_util::{MAIN_THREAD, breakpoint, breakpoint_stop, find, render, status};

/// The widths every state is snapshotted at.
const WIDTHS: [u16; 3] = [60, 80, 200];

/// The status bar's row of `state` drawn `width` columns wide, trailing spaces trimmed.
fn bar(state: &AppState, width: u16) -> String
{
    let buffer = render(state, width, 24);
    (0..width)
        .map(|x| buffer[(x, 0)].symbol())
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// Snapshot the status bar of `state` at each of [`WIDTHS`], as one snapshot named `name`.
fn snapshot(name: &str, state: &AppState)
{
    let mut lines = String::new();
    for width in WIDTHS {
        let _ = writeln!(lines, "{width:>3}|{}", bar(state, width));
    }
    insta::assert_snapshot!(name, lines);
}

/// A state stopped at breakpoint 1 in `main` of the launched `dx-demo`.
fn stopped() -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    state.take_flow();
    state
}

/// A state stopped in `event`, with no breakpoint hit and the given ownership.
fn stopped_by(event: Option<StopEvent>, ownership: ProcessOwnership) -> AppState
{
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.event = event;
    snapshot.details.breakpoint = None;
    snapshot.status.ownership = Some(ownership);
    if ownership == ProcessOwnership::Attached {
        snapshot.status.target = Some(Target::Attach(4242.into()));
        snapshot.images = vec![LoadedImage {
            path: "/work/dx-demo/target/debug/dx-demo".into(),
            load_address: Address::from(0x1_0000_0000),
            build_id: BuildIdentity::Unknown,
            role: ImageRole::MainExecutable,
        }];
    }
    let mut state = AppState::new("");
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    state.take_flow();
    state
}

/// Signal names for the tests: 11 is `SIGSEGV`, 9 is `SIGKILL`.
fn names(signal: i32) -> Option<&'static str>
{
    match signal {
        11 => Some("SIGSEGV"),
        9 => Some("SIGKILL"),
        _ => None,
    }
}

// ---- T1: the clock ----

/// A request answered within [`SPINNER_AFTER`] never shows the spinner, by a fake clock.
#[test]
fn no_spinner_for_a_request_that_completes_in_under_150_ms()
{
    let mut state = stopped();
    let start = Instant::now();
    let due = state.tick_activity(start, true);
    assert_eq!(
        due,
        Some(start + SPINNER_AFTER),
        "the next tick is when the spinner could show"
    );
    assert!(!state.take_flow().redraw, "nothing new to show");
    let almost = start + Duration::from_millis(149);
    state.tick_activity(almost, true);
    assert_eq!(state.activity.spinner(), None);
    assert!(!bar(&state, 80).contains(UNICODE.spinner[0]), "{}", bar(&state, 80));

    // Answered just before 150 ms: no spinner, and no tick is due.
    assert_eq!(state.tick_activity(almost, false), None);
    assert_eq!(state.activity.spinner(), None);
    assert!(!state.take_flow().redraw);
}

#[test]
fn the_spinner_shows_after_150_ms_turns_each_frame_and_goes_when_the_request_is_answered()
{
    let mut state = stopped();
    let start = Instant::now();
    state.tick_activity(start, true);
    let due = state.tick_activity(start + SPINNER_AFTER, true);
    assert_eq!(state.activity.spinner(), Some(0));
    assert!(state.take_flow().redraw);
    assert_eq!(due, Some(start + SPINNER_AFTER + SPINNER_FRAME));
    let line = bar(&state, 80);
    assert!(line.ends_with(UNICODE.spinner[0]), "{line:?}");
    assert_eq!(line.chars().count(), 80, "the spinner is in the last cell: {line:?}");

    state.tick_activity(start + SPINNER_AFTER + SPINNER_FRAME, true);
    assert_eq!(state.activity.spinner(), Some(1));
    assert!(state.take_flow().redraw);

    assert_eq!(state.tick_activity(start + SPINNER_AFTER * 2, false), None);
    assert_eq!(state.activity.spinner(), None);
    assert!(state.take_flow().redraw, "the spinner goes");
    assert!(!bar(&state, 80).contains(UNICODE.spinner[1]));

    // A new request starts its own 150 ms.
    let later = start + Duration::from_secs(1);
    state.tick_activity(later, true);
    state.tick_activity(later + Duration::from_millis(100), true);
    assert_eq!(state.activity.spinner(), None);
}

#[test]
fn running_shows_the_time_since_the_resume_and_ticks_each_second()
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::Running { thread: None }));
    state.take_flow();
    let start = Instant::now();
    assert_eq!(state.tick_activity(start, false), Some(start + Duration::from_secs(1)));
    assert!(bar(&state, 80).contains("▶ RUNNING 0:00"), "{}", bar(&state, 80));

    let due = state.tick_activity(start + Duration::from_millis(4_200), false);
    assert_eq!(due, Some(start + Duration::from_secs(5)));
    assert!(state.take_flow().redraw);
    assert!(bar(&state, 80).contains("▶ RUNNING 0:04"), "{}", bar(&state, 80));

    // A stop ends the clock; the next run starts again from 0:00.
    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    assert_eq!(state.tick_activity(start + Duration::from_secs(6), false), None);
    state.update(Msg::Engine(Update::Running { thread: None }));
    state.tick_activity(start + Duration::from_secs(7), false);
    assert!(bar(&state, 80).contains("RUNNING 0:00"), "{}", bar(&state, 80));
}

#[test]
fn elapsed_time_reads_minutes_and_hours()
{
    assert_eq!(elapsed_text(Duration::from_secs(4)), "0:04");
    assert_eq!(elapsed_text(Duration::from_secs(750)), "12:30");
    assert_eq!(elapsed_text(Duration::from_secs(3723)), "1:02:03");
}

// ---- T1: the text ----

#[test]
fn after_attach_the_status_says_stopped_attached_never_at_entry()
{
    let state = stopped_by(None, ProcessOwnership::Attached);
    let line = bar(&state, 200);
    assert!(line.contains("■ STOPPED  attached"), "{line}");
    assert!(!line.contains("at entry"), "{line}");
    assert!(line.contains("dx-demo · pid 4242 · attached"), "{line}");
    assert!(bar(&state, 60).contains("■ STOPPED  attached"), "{}", bar(&state, 60));

    let launched = bar(&stopped_by(None, ProcessOwnership::Launched), 200);
    assert!(launched.contains("■ STOPPED  at entry"), "{launched}");
    assert!(launched.contains("· launched"), "{launched}");
}

#[test]
fn each_stop_reason_is_in_words()
{
    let thread = MAIN_THREAD;
    let pc = Address::from(0x1000);
    let cases = [
        (StopEvent::SingleStep { thread }, "STOPPED  step"),
        (
            StopEvent::Panic {
                thread,
                pc,
                message: Some("boom".to_owned()),
            },
            "STOPPED  panic",
        ),
        (
            StopEvent::ErrorPropagated {
                thread,
                pc,
                error: Some("Low(5)".to_owned()),
            },
            "STOPPED  error passed up",
        ),
        (StopEvent::Signal { thread, signal: 11 }, "STOPPED  signal SIGSEGV"),
        (StopEvent::Signal { thread, signal: 40 }, "STOPPED  signal 40"),
        (StopEvent::Interrupted { thread: Some(thread) }, "STOPPED  interrupted"),
        (StopEvent::Breakpoint { thread, pc }, "STOPPED  trap"),
        (
            StopEvent::Fault {
                thread,
                kind: FaultKind::MemoryAccess,
                detail: "EXC_BAD_ACCESS".to_owned(),
                address: None,
                cause: None,
                stack_overflow: false,
            },
            "STOPPED  fault: EXC_BAD_ACCESS",
        ),
        (
            StopEvent::Fault {
                thread,
                kind: FaultKind::MemoryAccess,
                detail: "EXC_BAD_ACCESS".into(),
                address: Some(Address::new(8)),
                cause: Some(FaultCause::Unmapped),
                stack_overflow: false,
            },
            "STOPPED  fault: no memory at 0x8",
        ),
        (
            StopEvent::Fault {
                thread,
                kind: FaultKind::MemoryAccess,
                detail: "EXC_BAD_ACCESS".into(),
                address: Some(Address::new(0x4000)),
                cause: None,
                stack_overflow: true,
            },
            "STOPPED  stack overflow",
        ),
        (
            StopEvent::Fault {
                thread,
                kind: FaultKind::IllegalInstruction,
                detail: "EXC_BAD_INSTRUCTION".into(),
                address: None,
                cause: None,
                stack_overflow: false,
            },
            "STOPPED  illegal instruction",
        ),
    ];
    for (event, want) in cases {
        let state = stopped_by(Some(event.clone()), ProcessOwnership::Launched).with_signal_names(names);
        let line = bar(&state, 200);
        assert!(line.contains(want), "{event:?}: {line}");
    }
    let line = bar(&stopped(), 200);
    assert!(
        line.contains("■ STOPPED  breakpoint 1   thread 1   #0 dx_demo::main"),
        "{line}"
    );
}

#[test]
fn an_exit_shows_its_code_or_signal()
{
    let mut state = stopped().with_signal_names(names);
    state.update(Msg::Engine(Update::Exited(StopEvent::Exited { code: 0 })));
    assert!(bar(&state, 80).contains("□ EXITED  code 0"), "{}", bar(&state, 80));
    state.update(Msg::Engine(Update::Exited(StopEvent::killed(9))));
    assert!(bar(&state, 80).contains("□ EXITED  killed by SIGKILL"), "{}", bar(&state, 80));
    state.update(Msg::Engine(Update::Exited(StopEvent::Killed {
        signal: 5,
        detail: Some("it did".into()),
    })));
    assert!(
        bar(&state, 80).contains("□ EXITED  killed by signal 5: it did"),
        "{}",
        bar(&state, 80)
    );
    assert!(!bar(&state, 200).contains("#0"), "no frame once the program ended");
}

/// A startup line that ran the program to its end (`--tui -c continue`) still names the
/// program, its pid and `launched` (#959).
#[test]
fn an_exit_during_the_startup_lines_names_the_program()
{
    let mut state = AppState::new("launched process 4242");
    let event = StopEvent::Exited { code: 0 };
    state.update(Msg::Engine(Update::Program(Box::new(ProgramSnapshot {
        status: status(1, &event, MAIN_THREAD, 0),
        breakpoints: vec![breakpoint(1, "src/main.rs", 206, "dx_demo::main")],
        break_on_panic: false,
        images: Vec::new(),
    }))));
    state.update(Msg::Engine(Update::Exited(event)));
    let line = bar(&state, 200);
    assert!(line.contains("dx-demo · pid 4242 · launched"), "{line}");
    assert!(line.contains("□ EXITED  code 0"), "{line}");
    assert_eq!(state.model.breakpoints.len(), 1);
    assert_eq!(state.stops.stops().len(), 0, "no stop is recorded in the history");
}

#[test]
fn an_inlined_frame_is_named_and_marked_as_the_repl_marks_it()
{
    let mut state = stopped();
    let physical = state.model.frames[1].id;
    state.model.frames[0].kind = FrameKind::Inlined { physical, depth: 0 };
    let line = bar(&state, 200);
    assert!(line.contains("#0 dx_demo::main [inlined]"), "{line}");
}

#[test]
fn a_selected_async_task_names_the_task_and_await_frame()
{
    let mut state = stopped();
    let line = bar(&state, 200);
    assert!(line.contains("thread 1   #0 dx_demo::main"), "{line}");

    let frames = vec![
        AwaitFrame {
            function: "dx_async_demo::parked_leaf".to_owned(),
            state: CoroutineState::Suspend(0),
            await_location: None,
            polling: false,
        },
        AwaitFrame {
            function: "dx_async_demo::parked_outer".to_owned(),
            state: CoroutineState::Suspend(1),
            await_location: None,
            polling: false,
        },
    ];
    state.update(Msg::Engine(Update::TaskSelected {
        stop_generation: 1,
        task: 3,
        frames,
        nodes: Vec::new(),
    }));
    let line = bar(&state, 200);
    assert!(
        line.contains("■ STOPPED  breakpoint 1   task 3   #0 dx_async_demo::parked_leaf"),
        "{line}"
    );
    assert!(!line.contains("thread 1"), "{line}");
    assert!(!line.contains("dx_demo::main"), "{line}");

    // Selecting another await frame updates the frame in the status bar.
    state.update(Msg::Engine(Update::AsyncFrame {
        stop_generation: 1,
        index: 1,
        nodes: Vec::new(),
    }));
    let line = bar(&state, 200);
    assert!(
        line.contains("■ STOPPED  breakpoint 1   task 3   #1 dx_async_demo::parked_outer"),
        "{line}"
    );

    // Returning to an OS thread restores the thread and frame label.
    state.update(Msg::Engine(Update::Frame {
        stop_generation: 1,
        index: 0,
        nodes: Vec::new(),
    }));
    let line = bar(&state, 200);
    assert!(
        line.contains("■ STOPPED  breakpoint 1   thread 1   #0 dx_demo::main"),
        "{line}"
    );
    assert!(!line.contains("task 3"), "{line}");

    // A task with no decoded frames still names the task without a frame or thread label.
    state.update(Msg::Engine(Update::TaskSelected {
        stop_generation: 1,
        task: 4,
        frames: Vec::new(),
        nodes: Vec::new(),
    }));
    let line = bar(&state, 200);
    assert!(line.ends_with("■ STOPPED  breakpoint 1   task 4"), "{line}");
    assert!(!line.contains("thread 1"), "{line}");
}

#[test]
fn catch_panic_on_is_shown_and_off_is_not()
{
    let mut state = stopped();
    assert!(!bar(&state, 200).contains("catch panic"));
    state.update(Msg::Engine(Update::BreakOnPanic(true)));
    assert!(bar(&state, 200).contains("catch panic: on"), "{}", bar(&state, 200));
}

#[test]
fn a_narrow_line_drops_parts_from_the_right_and_cuts_the_first_that_does_not_fit()
{
    let mut state = stopped();
    state.update(Msg::Engine(Update::BreakOnPanic(true)));
    let wide = bar(&state, 200);
    assert!(wide.contains("· launched"), "{wide}");
    let short = wide.replace(" · launched", "");
    for width in [20, 30, 45, 60, 80] {
        let line = bar(&state, width);
        assert!(line.chars().count() <= usize::from(width) - 2, "{width}: {line:?}");
        let kept = line.trim_end_matches(UNICODE.ellipsis);
        assert!(short.starts_with(kept), "{width}: {line:?} is a prefix of {short:?}");
    }
    assert!(bar(&state, 60).contains("■ STOPPED  breakpoint 1"), "{}", bar(&state, 60));
}

#[test]
fn the_ascii_set_draws_ascii_state_glyphs_and_spinner()
{
    let mut state = stopped();
    state.glyphs = &ASCII;
    let start = Instant::now();
    state.tick_activity(start, true);
    state.tick_activity(start + SPINNER_AFTER, true);
    let line = bar(&state, 80);
    assert!(line.contains("# STOPPED"), "{line}");
    assert!(line.ends_with('|'), "{line}");
    assert!(line.is_ascii(), "{line}");
    assert!(find(&render(&state, 80, 24), "# STOPPED").is_some());
}

// ---- T2: each state at 60, 80 and 200 columns ----

#[test]
fn status_bar_states()
{
    let mut starting = AppState::new("launched process 4242");
    starting.tick_activity(Instant::now(), true);
    snapshot("starting", &starting);

    snapshot("stopped_breakpoint", &stopped());
    snapshot("stopped_at_entry", &stopped_by(None, ProcessOwnership::Launched));
    snapshot("stopped_attached", &stopped_by(None, ProcessOwnership::Attached));
    snapshot(
        "stopped_signal",
        &stopped_by(
            Some(StopEvent::Signal {
                thread: MAIN_THREAD,
                signal: 11,
            }),
            ProcessOwnership::Launched,
        )
        .with_signal_names(names),
    );

    let mut panic = stopped_by(
        Some(StopEvent::Panic {
            thread: MAIN_THREAD,
            pc: Address::from(0x1000),
            message: None,
        }),
        ProcessOwnership::Launched,
    );
    panic.update(Msg::Engine(Update::BreakOnPanic(true)));
    snapshot("stopped_panic_catch_on", &panic);

    let mut running = stopped();
    running.update(Msg::Engine(Update::Running { thread: None }));
    let start = Instant::now();
    running.tick_activity(start, false);
    running.tick_activity(start + Duration::from_secs(4), false);
    snapshot("running", &running);

    let mut busy = stopped();
    busy.tick_activity(start, true);
    busy.tick_activity(start + SPINNER_AFTER + SPINNER_FRAME * 2, true);
    snapshot("stopped_busy", &busy);

    let mut exited = stopped();
    exited.update(Msg::Engine(Update::Exited(StopEvent::Exited { code: 0 })));
    snapshot("exited", &exited);
}
