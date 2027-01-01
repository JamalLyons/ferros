//! T1, T2 and T3 tests of the Threads pane.

use std::collections::BTreeSet;
use std::sync::mpsc;
use std::time::Duration;

use crossterm::event::KeyCode;
use ferros_controller::{StackFrame, ThreadId};
use ferros_core::backend::mock::{MockBackend, MockCall, arm64_registers};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::{Address, LaunchSpec, ProcessId, Session};

use super::{EMPTY, RUNNING, STARTING};
use crate::repl::tests::TEST_TERMINAL_SIGNALS;
use crate::repl::{Debugger, Target};
use crate::tui::driver::{Driver, THREAD_FRAME_LIMIT};
use crate::tui::msg::{Cmd, Msg, Update};
use crate::tui::pane::PaneId;
use crate::tui::state::AppState;
use crate::tui::test_util::{MAIN_THREAD, WORKER_THREAD, assert_no_color, breakpoint_stop, frame, key, render, text};
use crate::tui::theme::Theme;

/// A stop at breakpoint 1 on `thread`, with `threads` listed, Threads focused.
fn stop_on(thread: ThreadId, threads: Vec<ThreadId>) -> AppState
{
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, thread) else {
        unreachable!("breakpoint_stop is a stop")
    };
    snapshot.threads = threads;
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    state.focus = PaneId::Threads;
    state.take_flow();
    state
}

/// The worker waiting in the system: `__ulock_wait` (no source), then `join` with a line.
fn worker_frames() -> Vec<StackFrame>
{
    let mut top = frame(WORKER_THREAD, 0, "__ulock_wait", "", 0);
    top.location = None;
    vec![
        top,
        frame(
            WORKER_THREAD,
            1,
            "std::thread::JoinInner<u64>::join",
            "/rustc/abc/library/std/src/thread/lifecycle.rs",
            224,
        ),
    ]
}

/// The threads `cmds` asks frames for.
fn reads(cmds: &[Cmd]) -> Vec<ThreadId>
{
    cmds.iter()
        .flat_map(|cmd| match cmd {
            Cmd::ThreadFrames(threads) => threads.clone(),
            _ => Vec::new(),
        })
        .collect()
}

/// `cmds` without the Threads pane's reads.
fn others(cmds: Vec<Cmd>) -> Vec<Cmd>
{
    cmds.into_iter()
        .filter(|cmd| !matches!(cmd, Cmd::ThreadFrames(_) | Cmd::Disassemble { .. }))
        .collect()
}

fn screen(state: &AppState) -> String
{
    text(&render(state, 200, 50))
}

fn row<'a>(screen: &'a str, needle: &str) -> &'a str
{
    screen
        .lines()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no row with {needle:?}:\n{screen}"))
}

#[test]
fn every_thread_has_a_row_and_the_stopped_one_carries_the_breakpoint_mark()
{
    let mut state = stop_on(MAIN_THREAD, vec![MAIN_THREAD, WORKER_THREAD]);
    let shown = screen(&state);
    assert!(shown.contains("[4 Threads] 2"), "the title counts the threads:\n{shown}");
    let main = row(&shown, &format!("tid {MAIN_THREAD}"));
    assert!(main.contains("▶ 0"), "the selected thread is marked: {main:?}");
    assert!(main.contains(&format!("tid {MAIN_THREAD}  main  ")), "{main:?}");
    assert!(main.contains("● bp 1"), "{main:?}");
    assert!(main.contains("main.rs:206"), "{main:?}");

    // The worker's frames are not read yet: one read asks for them.
    let worker = row(&shown, &format!("tid {WORKER_THREAD}"));
    assert!(worker.contains("1  tid") && worker.contains('…'), "{worker:?}");
    assert_eq!(
        crate::tui::test_util::without_disassembly(state.wants()),
        vec![Cmd::ThreadFrames(vec![WORKER_THREAD])]
    );
    assert!(
        crate::tui::test_util::without_disassembly(state.wants()).is_empty(),
        "a read is asked for once"
    );

    state.update(Msg::Engine(Update::ThreadFrames {
        stop_generation: 1,
        frames: vec![(WORKER_THREAD, worker_frames())],
    }));
    let shown = screen(&state);
    let worker = row(&shown, &format!("tid {WORKER_THREAD}"));
    assert!(
        worker.contains("__ulock_wait  ‹ JoinInner<u64>::join"),
        "the top frame, then the first frame with source: {worker:?}"
    );
    assert!(worker.contains("lifecycle.rs:224"), "{worker:?}");
    assert!(!worker.contains("bp"), "only the stopped thread is marked: {worker:?}");
}

#[test]
fn names_drop_their_module_path_and_keep_a_methods_type()
{
    use super::short_name;
    assert_eq!(short_name("std::thread::JoinInner<u64>::join"), "JoinInner<u64>::join");
    assert_eq!(short_name("dx_demo::parallel_sum::{closure#0}::{closure#0}"), "{closure#0}");
    assert_eq!(short_name("app::worker_body"), "worker_body");
    assert_eq!(short_name("__ulock_wait"), "__ulock_wait");
    assert_eq!(
        short_name("<alloc::vec::Vec<u8> as core::ops::Drop>::drop"),
        "<alloc::vec::Vec<u8> as core::ops::Drop>::drop"
    );
    assert_eq!(
        short_name("core::ptr::drop_in_place<std::thread::Packet<u64>>"),
        "drop_in_place<std::thread::Packet<u64>>"
    );
}

#[test]
fn enter_selects_the_thread_under_the_cursor()
{
    let mut state = stop_on(MAIN_THREAD, vec![MAIN_THREAD, WORKER_THREAD]);
    let _ = render(&state, 200, 50);
    assert!(
        others(state.update(key(KeyCode::Enter))).is_empty(),
        "the selected thread is selected already"
    );
    assert!(
        others(state.update(key(KeyCode::Char('j')))).is_empty(),
        "moving selects nothing"
    );
    assert_eq!(
        others(state.update(key(KeyCode::Enter))),
        vec![Cmd::SelectThread(WORKER_THREAD)]
    );

    // The driver answers with a snapshot of the same stop on the worker.
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, MAIN_THREAD) else {
        unreachable!()
    };
    snapshot.selected_thread = Some(WORKER_THREAD);
    snapshot.frames = worker_frames();
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    let shown = screen(&state);
    assert!(row(&shown, &format!("tid {WORKER_THREAD}")).contains("▶ 1"), "{shown}");
    assert!(!row(&shown, &format!("tid {MAIN_THREAD}")).contains('▶'), "{shown}");
    // The main thread's frames, read at this stop, stay.
    assert!(row(&shown, &format!("tid {MAIN_THREAD}")).contains("  main  "), "{shown}");
}

#[test]
fn a_thread_read_from_an_earlier_stop_is_dropped_and_a_new_stop_reads_again()
{
    let mut state = stop_on(MAIN_THREAD, vec![MAIN_THREAD, WORKER_THREAD]);
    let _ = render(&state, 200, 50);
    assert_eq!(
        crate::tui::test_util::without_disassembly(state.wants()),
        vec![Cmd::ThreadFrames(vec![WORKER_THREAD])]
    );
    let Update::Stopped(next) = breakpoint_stop(2, MAIN_THREAD) else {
        unreachable!()
    };
    let cmds = state.update(Msg::Engine(Update::Stopped(next)));
    assert_eq!(reads(&cmds), [WORKER_THREAD], "the new stop reads the row again");
    state.update(Msg::Engine(Update::ThreadFrames {
        stop_generation: 1,
        frames: vec![(WORKER_THREAD, worker_frames())],
    }));
    let shown = screen(&state);
    assert!(!shown.contains("__ulock_wait"), "the old read is dropped:\n{shown}");
}

#[test]
fn running_and_starting_show_a_placeholder_and_no_threads_says_so()
{
    let state = AppState::new("launched process 4242");
    assert!(screen(&state).contains(STARTING));

    let mut state = stop_on(MAIN_THREAD, vec![MAIN_THREAD]);
    state.update(Msg::Engine(Update::Running { thread: None }));
    assert!(screen(&state).contains(RUNNING));
    assert!(
        crate::tui::test_util::without_disassembly(state.wants()).is_empty(),
        "nothing is read while the program runs"
    );

    let state = stop_on(MAIN_THREAD, Vec::new());
    assert!(screen(&state).contains(EMPTY));
}

#[test]
fn only_the_rows_on_screen_are_read_and_scrolling_reads_the_next_ones()
{
    let threads: Vec<ThreadId> = (0..500).map(|n| ThreadId::new(0x2000 + n)).collect();
    let mut state = stop_on(threads[0], threads.clone());
    let _ = render(&state, 200, 50);
    let Some(Cmd::ThreadFrames(first)) = crate::tui::test_util::without_disassembly(state.wants()).into_iter().next() else {
        panic!("the rows on screen are read")
    };
    assert!(!first.is_empty() && first.len() < 50, "{} rows asked", first.len());
    assert_eq!(first[0], threads[1], "the selected thread came with the stop");
    let visible = first.len() + 1;

    let tail = reads(&state.update(key(KeyCode::Char('G'))));
    assert_eq!(tail, threads[500 - visible..], "the last screen is read");
    let _ = render(&state, 200, 50);
    assert!(
        crate::tui::test_util::without_disassembly(state.wants()).is_empty(),
        "the rows on screen are read once"
    );
    assert!(
        reads(&state.update(key(KeyCode::Char('k')))).is_empty(),
        "a row already on screen"
    );
}

#[test]
fn the_threads_pane_is_readable_without_color()
{
    let mut state = stop_on(MAIN_THREAD, vec![MAIN_THREAD, WORKER_THREAD]).styled(Theme::monochrome(), state_glyphs());
    state.focus = PaneId::Threads;
    let buffer = render(&state, 200, 50);
    assert_no_color(&buffer);
    let shown = text(&buffer);
    assert!(row(&shown, &format!("tid {MAIN_THREAD}")).contains("▶ 0"), "{shown}");
}

fn state_glyphs() -> &'static crate::tui::glyphs::Glyphs
{
    crate::tui::glyphs::Glyphs::select(false)
}

/// T3: a 500-thread mock process. The driver reads only the threads whose rows are on
/// screen, counted by the backend's register reads (one unwind reads its thread's
/// registers).
#[test]
fn with_500_threads_the_driver_reads_only_the_visible_rows()
{
    const COUNT: u64 = 500;
    let mut mock = MockBackend::new().with_pid(ProcessId::new(42));
    for n in 0..COUNT {
        let mut registers = arm64_registers();
        registers.pc = Address::new(0x1_0000);
        mock = mock.with_thread(ThreadId::new(100 + n), registers);
    }
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    let (debugger, _) = Debugger::start(
        session,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    let (tx, rx) = mpsc::channel();
    let driver = Driver::spawn(debugger, tx).expect("spawn the driver");
    let next = || match rx.recv_timeout(Duration::from_secs(10)).expect("an update") {
        Msg::Engine(update) => update,
        other => panic!("expected an update, got {other:?}"),
    };

    let mut state = AppState::new("launched process 42");
    let stop = next();
    assert!(matches!(stop, Update::Stopped(ref snapshot) if snapshot.threads.len() == 500));
    state.update(Msg::Engine(stop));
    state.focus = PaneId::Threads;
    let _ = mock.take_calls();

    let _ = render(&state, 200, 50);
    let wants = crate::tui::test_util::without_disassembly(state.wants());
    assert_eq!(wants.len(), 1, "{wants:?}");
    let Cmd::ThreadFrames(asked) = &wants[0] else {
        panic!("{wants:?}")
    };
    assert!(asked.len() < 50, "asked for {} threads", asked.len());
    driver.send(wants[0].clone());
    let Update::ThreadFrames { frames, .. } = next() else {
        panic!("expected the threads' frames")
    };
    assert_eq!(frames.iter().map(|(thread, _)| *thread).collect::<Vec<_>>(), *asked);
    assert!(frames.iter().all(|(_, top)| top.len() <= THREAD_FRAME_LIMIT));

    let read: BTreeSet<ThreadId> = mock
        .take_calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::ReadRegisters(thread) => Some(thread),
            _ => None,
        })
        .collect();
    assert_eq!(
        read,
        asked.iter().copied().collect(),
        "only the visible rows' threads were read"
    );
    state.update(Msg::Engine(Update::ThreadFrames {
        stop_generation: state.model.stop_generation,
        frames,
    }));
    let _ = render(&state, 200, 50);
    assert!(
        crate::tui::test_util::without_disassembly(state.wants()).is_empty(),
        "nothing more to read until the rows scroll"
    );
    drop(driver);
}

/// A thread's mark names its signal, as the status bar does, and a stack overflow (issue #1401).
#[test]
fn a_crashed_thread_is_marked_with_what_happened()
{
    use ferros_controller::{Address, FaultKind, StopEvent};

    let thread = WORKER_THREAD;
    let fault = |stack_overflow| StopEvent::Fault {
        thread,
        kind: FaultKind::MemoryAccess,
        detail: String::new(),
        address: Some(Address::from(0x4000)),
        cause: None,
        stack_overflow,
    };
    for (event, mark) in [
        (StopEvent::Signal { thread, signal: 6 }, "signal SIGABRT"),
        (StopEvent::Signal { thread, signal: 40 }, "signal 40"),
        (fault(false), "fault"),
        (fault(true), "stack overflow"),
        (
            StopEvent::ErrorPropagated {
                thread,
                pc: Address::from(0x1000),
                error: None,
            },
            "error",
        ),
    ] {
        let mut state =
            AppState::new("launched process 4242").with_signal_names(|signal| (signal == 6).then_some("SIGABRT"));
        state.update(Msg::Engine(breakpoint_stop(1, WORKER_THREAD)));
        state.model.event = Some(event);
        state.focus = PaneId::Threads;
        state.take_flow();
        let shown = screen(&state);
        let worker = row(&shown, &format!("tid {WORKER_THREAD}"));
        assert!(worker.contains(mark), "{mark}: {worker:?}");
    }
}

/// Names have a column, cut to `NAME_WIDTH`; an unnamed thread leaves it blank. Every
/// thread with its own stop carries its mark (two workers at one breakpoint both do); a
/// thread that is only suspended carries none, and after the exit no thread is marked.
#[test]
fn names_have_a_column_and_every_thread_that_stopped_is_marked()
{
    use ferros_controller::{Address, StopEvent};

    use super::NAME_WIDTH;
    use crate::tui::msg::ThreadStop;
    use crate::tui::search::Searchable as _;

    let third = ThreadId::new(0x1003);
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, WORKER_THREAD) else {
        unreachable!("breakpoint_stop is a stop")
    };
    let id = snapshot.breakpoints[0].id;
    snapshot.threads = vec![MAIN_THREAD, WORKER_THREAD, third];
    snapshot.thread_names = vec![
        None,
        Some("fixture-worker-1".to_owned()),
        Some("a-very-long-thread-name".to_owned()),
    ];
    let hit = |thread| ThreadStop {
        event: StopEvent::Breakpoint {
            thread,
            pc: Address::from(0x1000),
        },
        breakpoint: Some(id),
    };
    snapshot.thread_stops = vec![None, Some(hit(WORKER_THREAD)), Some(hit(third))];
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    state.focus = PaneId::Threads;
    state.take_flow();

    let shown = screen(&state);
    let main = row(&shown, &format!("tid {MAIN_THREAD}"));
    let blank = " ".repeat(NAME_WIDTH);
    assert!(main.contains(&format!("tid {MAIN_THREAD}  {blank}  ")), "{main:?}");
    assert!(!main.contains("bp"), "a suspended thread is not marked: {main:?}");
    let worker = row(&shown, &format!("tid {WORKER_THREAD}"));
    assert!(
        worker.contains(&format!("tid {WORKER_THREAD}  fixture-worker-1  ")),
        "{worker:?}"
    );
    assert!(worker.contains("● bp 1"), "{worker:?}");
    let long = row(&shown, &format!("tid {third}"));
    assert!(long.contains("a-very-long-thr…  "), "the name is cut to its column: {long:?}");
    assert!(long.contains("● bp 1"), "the queued worker is marked too: {long:?}");

    // Search finds a thread by its name.
    let rows = super::ThreadsPane::new().search_rows(&state.model);
    assert!(rows[1].contains("fixture-worker-1"), "{rows:?}");

    state.model.exited(StopEvent::Exited { code: 0 });
    let shown = screen(&state);
    assert!(!shown.contains("bp 1 "), "no thread is marked after the exit:\n{shown}");
}

/// The driver's snapshot carries the backend's names and each thread's stop: two threads
/// stopped together at one breakpoint, the second still queued, are both marked.
#[test]
fn the_drivers_snapshot_names_threads_and_marks_both_threads_of_a_simultaneous_stop()
{
    use ferros_controller::{BreakpointLocation, ResumeMode, StopEvent};
    use ferros_core::backend::mock::MockStop;

    let site = Address::new(0x1_0000_0020);
    let (main, one, two) = (ThreadId::new(100), ThreadId::new(101), ThreadId::new(102));
    let mut mock =
        MockBackend::new()
            .with_pid(ProcessId::new(42))
            .with_region(Address::new(0x1_0000_0000), "r-x", vec![0; 0x80]);
    for thread in [main, one, two] {
        let mut registers = arm64_registers();
        registers.pc = Address::new(0x1_0000);
        mock = mock.with_thread(thread, registers);
    }
    let mock = mock
        .with_thread_name(one, "fixture-worker-1")
        .with_thread_name(two, "fixture-worker-2");
    let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    let (debugger, _) = Debugger::start(
        session,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    debugger
        .controller
        .set_breakpoint(BreakpointLocation::Address(site))
        .expect("breakpoint");
    let hit = |thread| StopEvent::Breakpoint { thread, pc: site };
    mock.script_simultaneous(vec![MockStop::new(hit(one)), MockStop::new(hit(two))]);
    let (tx, rx) = mpsc::channel();
    let driver = Driver::spawn(debugger, tx).expect("spawn the driver");
    let next_stop = || {
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).expect("an update") {
                Msg::Engine(Update::Stopped(snapshot)) => return snapshot,
                Msg::Engine(_) => {}
                other => panic!("expected an update, got {other:?}"),
            }
        }
    };
    let entry = next_stop();
    assert!(entry.thread_stops.iter().all(Option::is_none), "{:?}", entry.thread_stops);

    driver.send(Cmd::Resume(ResumeMode::Continue));
    let snapshot = next_stop();
    assert_eq!(snapshot.threads, vec![main, one, two]);
    assert_eq!(
        snapshot.thread_names,
        vec![None, Some("fixture-worker-1".to_owned()), Some("fixture-worker-2".to_owned())]
    );
    let marked: Vec<ThreadId> = snapshot
        .thread_stops
        .iter()
        .flatten()
        .map(|stop| stop.event.thread().expect("a thread stop"))
        .collect();
    assert_eq!(marked, vec![one, two]);

    let mut state = AppState::new("launched process 42");
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    state.focus = PaneId::Threads;
    let shown = screen(&state);
    for (thread, name) in [(one, "fixture-worker-1"), (two, "fixture-worker-2")] {
        let line = row(&shown, &format!("tid {thread}"));
        assert!(line.contains(name) && line.contains("● bp 1"), "{line:?}");
    }
    assert!(!row(&shown, &format!("tid {main}")).contains("bp"), "{shown}");
    drop(driver);
}

#[test]
fn non_ascii_names_split_at_their_double_colons()
{
    use super::short_name;
    assert_eq!(short_name("app::Wörk::ü"), "Wörk::ü");
    assert_eq!(short_name("日本::Τύπος::é"), "é");
    assert_eq!(short_name("é"), "é");
    assert_eq!(short_name("ü::<日 as é::T>::f"), "<日 as é::T>::f");
}
