//! The Threads pane's Async Tasks view and an inspected task in Stack, Source and Variables.

use crossterm::event::KeyCode;
use ferros_controller::{AsyncTaskState, CoroutineState, SourceLocation};

use crate::tui::msg::{AwaitFrame, Cmd, Msg, TaskList, TaskRow, Update};
use crate::tui::pane::PaneId;
use crate::tui::state::AppState;
use crate::tui::test_util::{MAIN_THREAD, WORKER_THREAD, breakpoint_stop, key, leaf, render, text, without_disassembly};

fn location(line: u32) -> SourceLocation
{
    SourceLocation {
        file: "/work/app/src/main.rs".to_owned(),
        line: Some(line),
        column: None,
    }
}

/// Two parked tasks (`3`, `4`) and a running one (`6`) polled by the worker.
fn task_list() -> TaskList
{
    let parked = |id| TaskRow {
        id,
        state: AsyncTaskState::Idle,
        thread: None,
        function: Some("app::parked_leaf".to_owned()),
        await_location: Some(location(69)),
    };
    TaskList {
        runtime: Some("tokio"),
        tasks: vec![
            parked(3),
            parked(4),
            TaskRow {
                id: 6,
                state: AsyncTaskState::Running,
                thread: Some(WORKER_THREAD),
                function: Some("app::running_task".to_owned()),
                await_location: None,
            },
        ],
        diagnostic: None,
    }
}

/// Task 3's await chain: `parked_leaf` in `parked_outer`.
fn chain() -> Vec<AwaitFrame>
{
    vec![
        AwaitFrame {
            function: "app::parked_leaf".to_owned(),
            state: CoroutineState::Suspend(0),
            await_location: Some(location(69)),
            polling: false,
        },
        AwaitFrame {
            function: "app::parked_outer".to_owned(),
            state: CoroutineState::Suspend(0),
            await_location: Some(location(78)),
            polling: false,
        },
    ]
}

/// A stop at breakpoint 1 on the main thread, Threads focused.
fn stopped(generation: u64) -> AppState
{
    let mut state = AppState::new("launched process 4242");
    state.update(Msg::Engine(breakpoint_stop(generation, MAIN_THREAD)));
    state.focus = PaneId::Threads;
    state.take_flow();
    state
}

fn screen(state: &AppState) -> String
{
    text(&render(state, 200, 50))
}

/// First pane row containing `needle` (skipping the status bar on line 0).
fn row<'a>(screen: &'a str, needle: &str) -> &'a str
{
    screen
        .lines()
        .skip(1)
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no row with {needle:?}:\n{screen}"))
}

/// The commands that are not another pane's reads.
fn asked(cmds: Vec<Cmd>) -> Vec<Cmd>
{
    without_disassembly(cmds)
        .into_iter()
        .filter(|cmd| !matches!(cmd, Cmd::ThreadFrames(_) | Cmd::CodeLines { .. }))
        .collect()
}

/// [`stopped`] with the Async Tasks view on and its list read.
fn listed() -> AppState
{
    let mut state = stopped(1);
    let _ = render(&state, 200, 50);
    assert_eq!(asked(state.update(key(KeyCode::Char('a')))), vec![Cmd::AsyncTasks]);
    state.update(Msg::Engine(Update::AsyncTasks {
        stop_generation: 1,
        tasks: task_list(),
    }));
    state
}

/// [`listed`] with task 3 inspected.
fn inspecting() -> AppState
{
    let mut state = listed();
    let _ = render(&state, 200, 50);
    assert_eq!(asked(state.update(key(KeyCode::Enter))), vec![Cmd::SelectTask(3)]);
    state.update(Msg::Engine(Update::TaskSelected {
        stop_generation: 1,
        task: 3,
        frames: chain(),
        nodes: vec![leaf("scaled", "u32", "20"), leaf("index", "u32", "2")],
    }));
    state
}

#[test]
fn a_lists_the_tasks_with_id_state_function_thread_and_await_line()
{
    let mut state = stopped(1);
    let _ = render(&state, 200, 50);
    assert_eq!(asked(state.update(key(KeyCode::Char('a')))), vec![Cmd::AsyncTasks]);
    let shown = screen(&state);
    assert!(shown.contains("[4 Threads] async tasks"), "{shown}");
    assert!(shown.contains(super::READING), "{shown}");
    assert!(asked(state.wants()).is_empty(), "the list is asked for once a stop");

    state.update(Msg::Engine(Update::AsyncTasks {
        stop_generation: 1,
        tasks: task_list(),
    }));
    let shown = screen(&state);
    assert!(shown.contains("[4 Threads] async tasks 3"), "{shown}");
    let parked = row(&shown, "task 3");
    assert!(parked.contains("task 3  idle       parked_leaf"), "{parked:?}");
    assert!(parked.trim_end_matches(['│', '┃', ' ']).ends_with("main.rs:69"), "{parked:?}");
    let running = row(&shown, "task 6");
    assert!(
        running.contains(&format!("task 6  running    running_task  tid {WORKER_THREAD}")),
        "{running:?}"
    );

    // `a` again: the threads.
    state.update(key(KeyCode::Char('a')));
    let shown = screen(&state);
    assert!(shown.contains("[4 Threads] 2"), "{shown}");
    assert!(!shown.contains("task 3"), "{shown}");
}

#[test]
fn an_empty_list_says_why_and_a_stale_list_is_dropped()
{
    let mut state = stopped(2);
    let _ = render(&state, 200, 50);
    state.update(key(KeyCode::Char('a')));
    state.update(Msg::Engine(Update::AsyncTasks {
        stop_generation: 1,
        tasks: task_list(),
    }));
    assert!(screen(&state).contains(super::READING), "a list of another stop is dropped");
    state.update(Msg::Engine(Update::AsyncTasks {
        stop_generation: 2,
        tasks: TaskList {
            diagnostic: Some("no supported async runtime (tokio) found".to_owned()),
            ..TaskList::default()
        },
    }));
    let shown = screen(&state);
    assert!(shown.contains("no supported async runtime (tokio) found"), "{shown}");
    assert!(shown.contains("[4 Threads] async tasks 0"), "{shown}");
}

#[test]
fn inspecting_a_task_shows_its_await_chain_its_await_line_and_its_values()
{
    let state = inspecting();
    let shown = screen(&state);
    assert!(shown.contains("▶ task 3  idle"), "the inspected task is marked:\n{shown}");
    let model = &state.model;
    let task = model.task.as_ref().expect("a task is inspected");
    assert_eq!((task.id, task.frame), (3, 0));
    assert_eq!(model.nodes.len(), 2);

    // Stack: the await chain, titled with the task.
    let mut state = state;
    state.focus = PaneId::Stack;
    let shown = screen(&state);
    assert!(shown.contains("[3 Stack] task 3"), "{shown}");
    let leaf_row = row(&shown, "app::parked_leaf [suspended #0]");
    assert!(
        leaf_row.contains("▶ 0  app::parked_leaf") && leaf_row.contains("main.rs:69"),
        "{leaf_row:?}"
    );
    assert!(row(&shown, "app::parked_outer").contains("main.rs:78"), "{shown}");
    // The status bar names the inspected task and await frame; nothing shows the thread's frame.
    let status_line = shown.lines().next().unwrap_or_default();
    assert!(
        status_line.contains("task 3   #0 app::parked_leaf"),
        "status bar should name the task and await frame: {status_line:?}"
    );
    assert!(
        !shown.contains("dx_demo::main"),
        "the thread's frame is not shown while inspecting a task:\n{shown}"
    );
    // Variables: the frame's values.
    assert!(row(&shown, "scaled").contains("20"), "{shown}");
    // Source: the `.await` line of the leaf (the file is not on disk here).
    assert!(shown.contains("app/src/main.rs"), "{shown}");
}

#[test]
fn a_task_frame_being_polled_reads_running_not_unresumed()
{
    let mut state = listed();
    state.update(Msg::Engine(Update::TaskSelected {
        stop_generation: 1,
        task: 6,
        frames: vec![AwaitFrame {
            function: "app::running_task".to_owned(),
            state: CoroutineState::Unresumed,
            await_location: None,
            polling: true,
        }],
        nodes: Vec::new(),
    }));
    state.focus = PaneId::Stack;
    let shown = screen(&state);
    assert!(row(&shown, "app::running_task [running]").contains("▶ 0"), "{shown}");
    assert!(!shown.contains("[unresumed]"), "{shown}");
}

#[test]
fn u_and_enter_move_along_the_await_chain()
{
    let mut state = inspecting();
    state.focus = PaneId::Stack;
    let _ = render(&state, 200, 50);
    assert_eq!(asked(state.update(key(KeyCode::Char('d')))), Vec::<Cmd>::new(), "no callee");
    assert_eq!(asked(state.update(key(KeyCode::Char('u')))), vec![Cmd::SelectAsyncFrame(1)]);
    assert_eq!(asked(state.update(key(KeyCode::Char('j')))), Vec::<Cmd>::new());
    assert_eq!(asked(state.update(key(KeyCode::Enter))), vec![Cmd::SelectAsyncFrame(1)]);

    state.update(Msg::Engine(Update::AsyncFrame {
        stop_generation: 1,
        index: 1,
        nodes: vec![leaf("index", "u32", "2")],
    }));
    let shown = screen(&state);
    let status_line = shown.lines().next().unwrap_or_default();
    assert!(
        status_line.contains("task 3   #1 app::parked_outer"),
        "status bar should update to the selected await frame: {status_line:?}"
    );
    assert!(row(&shown, "app::parked_outer").contains("▶ 1"), "{shown}");
    assert!(!row(&shown, "app::parked_leaf").contains('▶'), "{shown}");
    assert_eq!(state.model.task.as_ref().map(|task| task.frame), Some(1));
    assert!(asked(state.update(key(KeyCode::Char('u')))).is_empty(), "no caller");
}

#[test]
fn the_next_stop_or_the_thread_ends_the_inspection()
{
    // Enter on the selected thread in the thread view shows the thread again.
    let mut state = inspecting();
    state.update(key(KeyCode::Char('a')));
    let _ = render(&state, 200, 50);
    assert_eq!(asked(state.update(key(KeyCode::Enter))), vec![Cmd::SelectFrame(0)]);
    state.update(Msg::Engine(Update::Frame {
        stop_generation: 1,
        index: 0,
        nodes: vec![leaf("maybe_len", "usize", "2")],
    }));
    assert!(state.model.task.is_none());
    state.focus = PaneId::Stack;
    let shown = screen(&state);
    assert!(shown.contains("dx_demo::main"), "{shown}");
    assert!(!shown.contains("task 3"), "{shown}");

    // The next stop ends it too, and the tasks are read again.
    let mut state = inspecting();
    let cmds = state.update(Msg::Engine(breakpoint_stop(2, MAIN_THREAD)));
    assert!(state.model.task.is_none());
    assert_eq!(asked(cmds), vec![Cmd::AsyncTasks]);
    // A task's frames of an earlier stop are dropped.
    state.update(Msg::Engine(Update::TaskSelected {
        stop_generation: 1,
        task: 3,
        frames: chain(),
        nodes: Vec::new(),
    }));
    assert!(state.model.task.is_none());
}

#[test]
fn the_tasks_view_is_empty_of_tasks_while_the_program_runs()
{
    let mut state = listed();
    state.update(Msg::Engine(Update::Running { thread: None }));
    let shown = screen(&state);
    assert!(shown.contains(super::super::RUNNING), "{shown}");
    assert_eq!(asked(state.wants()), Vec::<Cmd>::new());
}
