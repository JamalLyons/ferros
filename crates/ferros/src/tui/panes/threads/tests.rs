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
    cmds.into_iter().filter(|cmd| !matches!(cmd, Cmd::ThreadFrames(_))).collect()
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
    assert_eq!(state.wants(), vec![Cmd::ThreadFrames(vec![WORKER_THREAD])]);
    assert!(state.wants().is_empty(), "a read is asked for once");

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
    assert_eq!(state.wants(), vec![Cmd::ThreadFrames(vec![WORKER_THREAD])]);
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
    assert!(state.wants().is_empty(), "nothing is read while the program runs");

    let state = stop_on(MAIN_THREAD, Vec::new());
    assert!(screen(&state).contains(EMPTY));
}

#[test]
fn only_the_rows_on_screen_are_read_and_scrolling_reads_the_next_ones()
{
    let threads: Vec<ThreadId> = (0..500).map(|n| ThreadId::new(0x2000 + n)).collect();
    let mut state = stop_on(threads[0], threads.clone());
    let _ = render(&state, 200, 50);
    let Some(Cmd::ThreadFrames(first)) = state.wants().into_iter().next() else {
        panic!("the rows on screen are read")
    };
    assert!(!first.is_empty() && first.len() < 50, "{} rows asked", first.len());
    assert_eq!(first[0], threads[1], "the selected thread came with the stop");
    let visible = first.len() + 1;

    let tail = reads(&state.update(key(KeyCode::Char('G'))));
    assert_eq!(tail, threads[500 - visible..], "the last screen is read");
    let _ = render(&state, 200, 50);
    assert!(state.wants().is_empty(), "the rows on screen are read once");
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
    let wants = state.wants();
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
    assert!(state.wants().is_empty(), "nothing more to read until the rows scroll");
    drop(driver);
}
