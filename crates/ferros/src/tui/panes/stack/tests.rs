//! T1 and T2 tests of the Stack pane.

use crossterm::event::KeyCode;
use ferros_controller::{FrameKind, StackFrame};

use super::{EMPTY, RUNNING, STARTING};
use crate::tui::glyphs::Glyphs;
use crate::tui::msg::{Cmd, Msg, Update};
use crate::tui::state::{AppState, RunState};
use crate::tui::test_util::{
    MAIN_THREAD, assert_monochrome_carries, assert_no_color, breakpoint_stop, frame, key, render, text,
};
use crate::tui::theme::Theme;

fn user(index: usize, function: &str, line: u32) -> StackFrame
{
    frame(MAIN_THREAD, index, function, "src/main.rs", line)
}

fn std_frame(index: usize, function: &str) -> StackFrame
{
    frame(MAIN_THREAD, index, function, "library/std/src/rt.rs", 1)
}

fn unknown(index: usize, function: &str) -> StackFrame
{
    let mut frame = frame(MAIN_THREAD, index, function, "src/main.rs", 1);
    frame.location = None;
    frame
}

fn dependency(index: usize) -> StackFrame
{
    frame(
        MAIN_THREAD,
        index,
        "serde::de::Deserialize::deserialize",
        "/home/user/.cargo/registry/src/index.crates.io/serde-1.0.0/src/de.rs",
        80,
    )
}

/// The user's `main`, six standard-library frames, then `_pthread_start`.
fn main_tail() -> Vec<StackFrame>
{
    let mut frames = vec![user(0, "dx_demo::main", 206)];
    for (offset, name) in [
        "core::ops::function::FnOnce::call_once",
        "std::sys::backtrace::__rust_begin_short_backtrace",
        "std::rt::lang_start",
        "std::rt::lang_start_internal",
        "std::panicking::rust_panic",
        "std::sys::pal::unix::thread::Thread::new::thread_start",
    ]
    .into_iter()
    .enumerate()
    {
        frames.push(std_frame(offset + 1, name));
    }
    frames.push(unknown(7, "_pthread_start"));
    frames
}

fn stop_with(frames: Vec<StackFrame>) -> AppState
{
    let Update::Stopped(mut snapshot) = breakpoint_stop(1, MAIN_THREAD) else {
        unreachable!("breakpoint_stop is a stop")
    };
    snapshot.frames = frames;
    snapshot.selected_frame = 0;
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(Update::Stopped(snapshot)));
    state.take_flow();
    state
}

/// `cmds` without the Threads pane's reads of the rows it shows.
fn own(cmds: Vec<Cmd>) -> Vec<Cmd>
{
    cmds.into_iter()
        .filter(|cmd| !matches!(cmd, Cmd::ThreadFrames(_) | Cmd::Disassemble { .. }))
        .collect()
}

fn screen(state: &AppState) -> String
{
    text(&render(state, 200, 50))
}

fn shows_runtime_count(screen: &str, count: usize) -> bool
{
    screen.contains(&format!("{count} runtime frames"))
}

#[test]
fn the_folded_row_counts_the_runtime_frames_after_the_last_user_frame()
{
    let state = stop_with(main_tail());
    let shown = screen(&state);

    assert!(shows_runtime_count(&shown, 6), "{shown}");
    assert!(shown.contains("_pthread_start"), "the frame after the run stays: {shown}");
    assert!(shown.contains("dx_demo::main"), "the user's frame stays: {shown}");
    assert!(
        !shown.contains("lang_start_internal"),
        "a folded frame is not listed: {shown}"
    );
    assert!(
        shown
            .lines()
            .any(|line| line.contains("_pthread_start") && line.contains(" 7 ")),
        "the frame keeps its index: {shown}"
    );
}

#[test]
fn a_call_into_std_before_main_stays_and_a_dependency_stays()
{
    let mut frames = vec![
        user(0, "dx_demo::explode", 166),
        std_frame(1, "alloc::vec::Vec::<u8>::push"),
        user(2, "dx_demo::main", 236),
        std_frame(3, "std::rt::lang_start"),
        std_frame(4, "std::rt::lang_start_internal"),
        unknown(5, "start"),
    ];
    let shown = screen(&stop_with(frames.clone()));
    assert!(shown.contains("Vec::<u8>::push"), "std called by user code stays: {shown}");
    assert!(shows_runtime_count(&shown, 2), "{shown}");
    assert!(!shown.contains("lang_start_internal"), "{shown}");
    assert!(shown.contains("start"), "{shown}");

    frames = vec![
        user(0, "dx_demo::main", 206),
        dependency(1),
        std_frame(2, "std::rt::lang_start"),
        std_frame(3, "std::rt::lang_start_internal"),
        unknown(4, "start"),
    ];
    let shown = screen(&stop_with(frames));
    assert!(shown.contains("Deserialize::deserialize"), "a dependency stays: {shown}");
    assert!(shows_runtime_count(&shown, 2), "{shown}");
    assert!(!shown.contains("lang_start_internal"), "{shown}");
}

/// One runtime frame is as short as the row that would hide it, so it is listed.
#[test]
fn a_single_runtime_frame_is_not_folded()
{
    let frames = vec![
        user(0, "dx_demo::main", 206),
        std_frame(1, "std::rt::lang_start_internal"),
        unknown(2, "start"),
    ];
    let shown = screen(&stop_with(frames));
    assert!(shown.contains("lang_start_internal"), "{shown}");
    assert!(!shown.contains("runtime frames"), "{shown}");
}

#[test]
fn selecting_a_folded_frame_unfolds_its_run()
{
    let mut state = stop_with(main_tail());
    assert_eq!(state.update(key(KeyCode::Char('u'))), vec![Cmd::SelectFrame(1)]);
    state.update(Msg::Engine(Update::Frame {
        stop_generation: 1,
        index: 1,
        nodes: Vec::new(),
    }));
    let shown = screen(&state);
    assert!(shown.contains("call_once"), "the run opens onto the selected frame: {shown}");
    assert!(
        shown.lines().any(|line| line.contains('▶') && line.contains("call_once")),
        "{shown}"
    );
}

#[test]
fn enter_unfolds_the_run_and_h_folds_it()
{
    let mut state = stop_with(main_tail());
    state.update(key(KeyCode::Char('3')));
    state.update(key(KeyCode::Char('j')));
    assert!(
        state.update(key(KeyCode::Enter)).is_empty(),
        "unfolding does not ask the driver"
    );
    let shown = screen(&state);
    assert!(!shows_runtime_count(&shown, 6), "{shown}");
    assert!(shown.contains("lang_start_internal"), "{shown}");
    assert!(shown.contains("call_once"), "{shown}");

    state.update(key(KeyCode::Char('h')));
    let shown = screen(&state);
    assert!(shows_runtime_count(&shown, 6), "{shown}");
    assert!(!shown.contains("lang_start_internal"), "{shown}");

    state.update(key(KeyCode::Char('l')));
    assert!(screen(&state).contains("lang_start_internal"));
}

#[test]
fn an_inlined_frame_is_marked()
{
    let mut frame = user(0, "dx_demo::scale", 40);
    frame.kind = FrameKind::Inlined {
        physical: frame.id,
        depth: 0,
    };
    let shown = screen(&stop_with(vec![frame, user(1, "dx_demo::main", 206)]));
    assert!(
        shown
            .lines()
            .any(|line| line.contains("dx_demo::scale") && line.contains("[inlined]")),
        "{shown}"
    );
}

#[test]
fn selecting_frame_1_then_a_stop_returns_to_the_engines_frame()
{
    let mut state = stop_with(vec![user(0, "dx_demo::explode", 166), user(1, "dx_demo::main", 236)]);
    // `u`/`d` work from Source, which has focus.
    assert_eq!(state.focus, crate::tui::pane::PaneId::Source);
    assert_eq!(state.update(key(KeyCode::Char('d'))), Vec::<Cmd>::new());
    assert_eq!(state.update(key(KeyCode::Char('u'))), vec![Cmd::SelectFrame(1)]);
    state.update(Msg::Engine(Update::Frame {
        stop_generation: 1,
        index: 1,
        nodes: Vec::new(),
    }));
    assert_eq!(state.model.selected_frame, 1);
    let shown = screen(&state);
    assert!(
        shown.lines().any(|line| line.contains('▶') && line.contains("dx_demo::main")),
        "{shown}"
    );
    assert_eq!(
        own(state.update(key(KeyCode::Char('u')))),
        Vec::<Cmd>::new(),
        "no caller past the last frame"
    );

    // The next stop selects the frame the engine reports, not the one the user had open.
    state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    assert_eq!(state.model.selected_frame, 0);
    assert_eq!(state.model.run, RunState::Stopped);
    let shown = screen(&state);
    assert!(
        shown
            .lines()
            .any(|line| line.contains("▶ 0") && line.contains("dx_demo::main")),
        "{shown}"
    );
    assert!(!shown.contains("▶ 1"), "the old selection is gone: {shown}");
}

#[test]
fn the_more_row_asks_for_the_frames_past_the_limit()
{
    let frames: Vec<_> = (0..64).map(|index| user(index, &format!("app::f{index}"), 1)).collect();
    let mut state = stop_with(frames.clone());
    state.update(key(KeyCode::Char('3')));
    state.update(key(KeyCode::Char('G')));
    assert!(screen(&state).contains("more"), "{}", screen(&state));
    assert_eq!(own(state.update(key(KeyCode::Enter))), vec![Cmd::MoreFrames]);

    state.update(Msg::Engine(Update::Stack {
        stop_generation: 1,
        frames,
        truncated: false,
    }));
    state.update(key(KeyCode::Char('G')));
    assert!(!screen(&state).contains("more"), "{}", screen(&state));
    assert_eq!(own(state.update(key(KeyCode::Enter))), vec![Cmd::SelectFrame(63)]);
}

#[test]
fn a_stack_read_from_an_earlier_stop_is_dropped()
{
    let mut state = stop_with(main_tail());
    state.update(Msg::Engine(Update::Stack {
        stop_generation: 0,
        frames: vec![user(0, "stale::frame", 1)],
        truncated: false,
    }));
    assert_eq!(state.model.frames.len(), 8);
    assert!(!screen(&state).contains("stale::frame"));
}

#[test]
fn running_and_starting_show_a_placeholder_and_exit_keeps_the_frames_dimmed()
{
    let fresh = AppState::new("");
    assert!(text(&render(&fresh, 80, 24)).contains(STARTING));

    let mut state = stop_with(main_tail());
    state.update(Msg::Engine(Update::Running { thread: None }));
    let shown = screen(&state);
    assert!(shown.contains(RUNNING), "{shown}");
    assert!(!shown.contains("lang_start"), "{shown}");

    state.update(Msg::Engine(Update::Exited(ferros_controller::StopEvent::Exited { code: 0 })));
    assert_eq!(state.model.run, RunState::Exited);
    let shown = screen(&state);
    assert!(shows_runtime_count(&shown, 6), "the last stop stays: {shown}");
    assert!(!shown.contains(EMPTY));
}

#[test]
fn the_folded_stack_is_readable_without_color()
{
    let mut frame = user(0, "dx_demo::scale", 40);
    frame.kind = FrameKind::Inlined {
        physical: frame.id,
        depth: 0,
    };
    let mut frames = main_tail();
    frames[0] = frame;
    let mut state = stop_with(frames);
    state.theme = Theme::monochrome();
    state.glyphs = Glyphs::select(true);
    let buffer = render(&state, 80, 24);
    assert_no_color(&buffer);
    let shown = text(&buffer);
    assert!(shown.contains("[inlined]"), "{shown}");
    assert!(shown.contains("6 runtime frames"), "{shown}");
    assert!(
        shown
            .lines()
            .any(|line| line.contains("6 runtime frames") && line.contains(':')),
        "the ASCII fold mark: {shown}"
    );
}

#[test]
fn folded_runtime_frames_at_compact_width()
{
    let mut state = stop_with(main_tail());
    let shown = text(&render(&state, 80, 24));
    insta::assert_snapshot!("folded-80x24", shown);
    assert_monochrome_carries(&mut state);
}
