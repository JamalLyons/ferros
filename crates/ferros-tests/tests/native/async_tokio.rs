//! Live stable Tokio 1.x tasks are discovered from target memory and DWARF (issue #1077):
//! each task's id, state, polling thread and root future on multi-thread and
//! current-thread runtimes and a `LocalSet`, parked tasks with their logical async call chains, and a
//! program without Tokio reports no runtime instead of an error. Tasks and task
//! backtraces are cached for a stop and dropped when target memory is written, and a
//! `Controller` serves them (issue #1078). A parked frame does not list an argument its
//! body moved out (issue #1235). The running task's frame is marked as being polled
//! (issue #1236). A Tokio with one task list (before 1.35) is read the same way, and one
//! without task ids in task memory (before 1.23) is named as too old (issue #1408).
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
use ferros_core::{
    AsyncTask, AsyncTaskState, BreakpointLocation, CoroutineState, DebuggerError, FormatOptions, LaunchSpec, StopEvent,
    ThreadId,
};
use ferros_protocol::{Message, ResponseData};
use ferros_tests::fixture::Fixture;
use ferros_tests::{fixture, harness, transcript};

const FIXTURE: &str = "ferros_fixture_async_tokio";
/// The crate of `fixtures/old_tokio/main.rs` built with Tokio 1.32.
const OLD_FIXTURE: &str = "ferros_fixture_old_tokio";

/// Launch the fixture with `args` and stop where the running task calls `task_running`.
fn stop_in_running_task(t: &harness::TestContext, fixture: &Fixture, args: &[&str]) -> (harness::Debuggee, ThreadId)
{
    let mut d = t.launch_with_args(fixture, args);
    d.set_breakpoint(fixture.marker_location("task_running"))
        .expect("break in the running task");
    d.resume().expect("resume");
    let stop = d.wait(Some(Duration::from_secs(10))).expect("wait");
    let Some(StopEvent::Breakpoint { thread, .. }) = stop else {
        panic!("expected the breakpoint, got {stop:?}");
    };
    (d, thread)
}

fn function(task: &AsyncTask) -> &str
{
    task.future.as_ref().map_or("<no future>", |future| future.function.as_str())
}

/// The tasks whose future is `name` of the crate `program`.
fn tasks_running<'a>(tasks: &'a [AsyncTask], program: &str, name: &str) -> Vec<&'a AsyncTask>
{
    let function = format!("{program}::{name}");
    tasks.iter().filter(|task| self::function(task) == function).collect()
}

/// The tasks both runtimes hold at the marker, and the state of the task spawned but not
/// polled yet, where the runtime decides it.
fn assert_tasks(args: &'static [&'static str], pending_state: Option<AsyncTaskState>)
{
    harness::run(move |t| assert_tasks_in(t, &fixture!("async_tokio"), FIXTURE, args, pending_state));
}

/// [`assert_tasks`] on `fixture`, whose crate is `program`.
fn assert_tasks_in(
    t: &harness::TestContext,
    fixture: &Fixture,
    program: &str,
    args: &[&str],
    pending_state: Option<AsyncTaskState>,
)
{
    let (mut d, thread) = stop_in_running_task(t, fixture, args);
    let found = d.async_tasks().expect("async tasks");
    assert_eq!(found.runtime, Some("tokio"), "{found:?}");
    assert_eq!(found.diagnostic, None, "{found:?}");
    let tasks = found.tasks;
    let summary: Vec<_> = tasks
        .iter()
        .map(|task| (task.id, task.state, task.thread, function(task).to_owned()))
        .collect();
    assert_eq!(tasks.len(), 5, "three parked, the running one and its spawn: {summary:?}");
    let mut ids: Vec<u64> = tasks.iter().map(|task| task.id).collect();
    ids.dedup();
    assert_eq!(ids.len(), tasks.len(), "ids are distinct and sorted: {summary:?}");
    assert!(ids.iter().all(|id| *id != 0), "{summary:?}");

    // The task this thread is polling.
    let running = tasks_running(&tasks, program, "running_task");
    let [running] = running.as_slice() else {
        panic!("one running task: {summary:?}");
    };
    assert_eq!(running.state, AsyncTaskState::Running, "{summary:?}");
    assert_eq!(running.thread, Some(thread), "{summary:?}");
    let future = running.future.as_ref().expect("the running task's future");
    assert_eq!(future.type_name, format!("{program}::running_task::{{async_fn_env#0}}"));

    // Spawned by the running task.
    let pending = tasks_running(&tasks, program, "pending_forever");
    let [pending] = pending.as_slice() else {
        panic!("one pending task: {summary:?}");
    };
    if let Some(state) = pending_state {
        assert_eq!(pending.state, state, "{summary:?}");
        assert_eq!(pending.thread, None, "{summary:?}");
    }

    // Parked at their oneshot, on no thread's stack, each a two-deep async chain.
    let parked = tasks_running(&tasks, program, "parked_outer");
    assert_eq!(parked.len(), 3, "{summary:?}");
    let leaf_line = fixture.marker_line("leaf_await");
    let outer_line = fixture.marker_line("outer_await");
    for task in parked {
        assert_eq!((task.state, task.thread), (AsyncTaskState::Idle, None), "{summary:?}");
        let frames = d.async_backtrace(task.id).expect("the parked task's async frames");
        let chain: Vec<_> = frames
            .iter()
            .map(|frame| {
                (
                    frame.function.clone(),
                    frame.state,
                    frame.await_location.as_ref().and_then(|location| location.line),
                )
            })
            .collect();
        let suspended = |name: &str, line| (format!("{program}::{name}"), CoroutineState::Suspend(0), Some(line));
        assert_eq!(
            chain,
            vec![suspended("parked_leaf", leaf_line), suspended("parked_outer", outer_line)],
            "task {}",
            task.id
        );
        assert!(
            frames.iter().all(|frame| !frame.polling),
            "a parked task is not polled: {frames:?}"
        );
        let root = frames.last().expect("the root frame");
        let future = task.future.as_ref().expect("a parked task's future");
        assert_eq!(root.address, Some(future.address));
    }

    // The running task's chain is its own coroutine, inside `task_running`'s call.
    let frames = d.async_backtrace(running.id).expect("the running task's async frames");
    let functions: Vec<_> = frames.iter().map(|frame| frame.function.as_str()).collect();
    assert_eq!(functions, [format!("{program}::running_task")], "{frames:?}");
    // Issue #1236: mid first poll, the coroutine still reads `Unresumed`, but the frame
    // says a thread is polling it.
    assert_eq!(frames[0].state, CoroutineState::Unresumed, "{frames:?}");
    assert!(frames[0].polling, "the running task's frame is being polled: {frames:?}");
}

#[test]
fn multi_thread_runtime_tasks()
{
    // Another worker may steal and poll the spawned task, so its state is not fixed.
    assert_tasks(&[], None);
}

#[test]
fn current_thread_runtime_tasks()
{
    // Nothing else polls the spawned task until the running one yields.
    assert_tasks(&["current"], Some(AsyncTaskState::Scheduled));
}

#[test]
fn local_set_tasks()
{
    // A `LocalSet` keeps its own task list; nothing polls the spawn until the running task
    // yields.
    assert_tasks(&["local"], Some(AsyncTaskState::Scheduled));
}

/// Issue #1408: Tokio before 1.35 keeps one list per `OwnedTasks`, not shards.
#[test]
fn older_task_list_layout_is_read()
{
    harness::run(|t| {
        let fixture = fixture!("old_tokio");
        assert_tasks_in(t, &fixture, OLD_FIXTURE, &[], None);
        assert_tasks_in(t, &fixture, OLD_FIXTURE, &["current"], Some(AsyncTaskState::Scheduled));
        assert_tasks_in(t, &fixture, OLD_FIXTURE, &["local"], Some(AsyncTaskState::Scheduled));
    });
}

/// Issue #1408: before Tokio 1.23 a task has no id in its memory, so none is read, and the
/// reason names the oldest version that works.
#[test]
fn a_tokio_too_old_to_read_is_named()
{
    harness::run(|t| {
        let fixture = fixture!("old_tokio_1_22");
        for args in [&[][..], &["current"], &["local"]] {
            let mut d = t.launch_with_args(&fixture, args);
            d.set_breakpoint(BreakpointLocation::Function(
                "ferros_fixture_old_tokio_1_22::task_running".to_owned(),
            ))
            .expect("break in the running task");
            d.resume().expect("resume");
            let stop = d.wait(Some(Duration::from_secs(10))).expect("wait");
            assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
            let found = d.async_tasks().expect("an old Tokio is not an error");
            assert_eq!((found.runtime, found.tasks.len()), (Some("tokio"), 0), "{args:?}: {found:?}");
            assert_eq!(
                found.diagnostic.as_deref(),
                Some("the program links a Tokio older than 1.23, the oldest version whose tasks Ferros can read"),
                "{args:?}"
            );
        }
    });
}

#[test]
fn program_without_tokio_reports_no_runtime()
{
    harness::run(|t| {
        let fixture = fixture!("async_futures");
        let mut d = t.launch(&fixture);
        d.set_breakpoint(fixture.marker_location("inspect"))
            .expect("break at the futures");
        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait");
        assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
        let found = d.async_tasks().expect("no runtime is not an error");
        assert_eq!((found.runtime, found.tasks.len()), (None, 0), "{found:?}");
        let diagnostic = found.diagnostic.expect("a reason");
        assert!(diagnostic.contains("no supported async runtime"), "{diagnostic}");
    });
}

/// The first task running `parked_outer`.
fn parked_task(tasks: &[AsyncTask]) -> &AsyncTask
{
    tasks_running(tasks, FIXTURE, "parked_outer")
        .first()
        .copied()
        .expect("a parked task")
}

#[test]
fn async_backtrace_is_cached_until_memory_is_written()
{
    harness::run(|t| {
        let fixture = fixture!("async_tokio");
        let (mut d, _) = stop_in_running_task(t, &fixture, &["current"]);
        let tasks = d.async_tasks().expect("async tasks");
        assert_eq!(d.async_tasks().expect("cached tasks"), tasks);
        let task = parked_task(&tasks.tasks).clone();

        let frames = d.async_backtrace(task.id).expect("backtrace");
        assert_eq!(frames.len(), 2, "{frames:?}");
        assert_eq!(d.async_backtrace(task.id).expect("cached backtrace"), frames);
        let leaf = d
            .async_frame_variables(&frames[0], FormatOptions::default())
            .expect("the leaf's variables");
        assert!(!(leaf.locals.is_empty() && leaf.upvars.is_empty()), "{leaf:?}");

        // Writing the bytes back changes nothing in the program, but ends the frames'
        // handles and the cache: the next backtrace is read again, with live handles.
        let root = task.future.as_ref().expect("the parked task's future").address;
        let bytes = d.read_memory(root, 8).expect("read the root future");
        d.write_memory(root, &bytes).expect("write it back");
        assert!(matches!(
            d.async_frame_variables(&frames[0], FormatOptions::default()),
            Err(DebuggerError::StaleHandle)
        ));
        let again = d.async_backtrace(task.id).expect("backtrace after the write");
        assert_ne!(again, frames, "the backtrace was served from before the write");
        d.async_frame_variables(&again[0], FormatOptions::default())
            .expect("the re-read leaf's variables");

        let error = d.async_backtrace(u64::MAX).expect_err("no such task");
        assert!(matches!(error, DebuggerError::InvalidArgument(_)), "{error}");
    });
}

#[test]
fn controller_serves_async_tasks_and_backtraces()
{
    harness::run(|_| {
        let fixture = fixture!("async_tokio");
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg("current")))
            .expect("launch");
        controller
            .set_breakpoint(fixture.marker_location("task_running"))
            .expect("break in the running task");
        controller.resume(ResumeMode::Continue).expect("resume");
        loop {
            match controller
                .next_event(Some(Duration::from_secs(10)))
                .expect("alive")
                .expect("event")
            {
                ControllerEvent::Stopped(_) => break,
                ControllerEvent::Exited(event) => panic!("exited before the marker: {event:?}"),
                _ => {}
            }
        }
        let generation = controller.status().expect("status").stop_generation;

        let tasks = controller.async_tasks_stamped().expect("async tasks");
        assert_eq!(tasks.stop_generation, generation);
        assert_eq!(tasks.value.runtime, Some("tokio"), "{:?}", tasks.value);
        assert_eq!(tasks.value.tasks.len(), 5, "{:?}", tasks.value);
        let task = parked_task(&tasks.value.tasks);

        let frames = controller.async_backtrace_stamped(task.id).expect("backtrace");
        assert_eq!(frames.stop_generation, generation);
        let functions: Vec<_> = frames.value.iter().map(|frame| frame.function.as_str()).collect();
        assert_eq!(
            functions,
            [format!("{FIXTURE}::parked_leaf"), format!("{FIXTURE}::parked_outer")],
            "{frames:?}"
        );
        let leaf = controller
            .async_frame_variables(frames.value[0].clone())
            .expect("the leaf's variables");
        let names: Vec<_> = leaf
            .upvars
            .iter()
            .chain(&leaf.locals)
            .map(|node| node.name.as_str())
            .collect();
        assert!(names.contains(&"index"), "{names:?}");

        let error = controller.async_backtrace(u64::MAX).expect_err("no such task");
        assert!(matches!(error, DebuggerError::InvalidArgument(_)), "{error}");
    });
}

/// Issue #1235: `parked_outer` moved `wake` into `parked_leaf`, which moved it into the
/// receiver it awaits, so neither frame lists it; `index`, an integer, keeps its value, and
/// `ready`, live across the `.await`, is the local rustc saved.
#[test]
fn parked_frames_omit_arguments_moved_out()
{
    harness::run(|t| {
        let fixture = fixture!("async_tokio");
        let (mut d, _) = stop_in_running_task(t, &fixture, &["current"]);
        let tasks = d.async_tasks().expect("async tasks");
        let task = parked_task(&tasks.tasks).clone();
        let frames = d.async_backtrace(task.id).expect("backtrace");
        assert_eq!(frames.len(), 2, "{frames:?}");
        let names =
            |nodes: &[ferros_core::values::ValueNode]| nodes.iter().map(|node| node.name.clone()).collect::<Vec<_>>();
        let leaf = d
            .async_frame_variables(&frames[0], FormatOptions::default())
            .expect("the leaf's variables");
        assert_eq!(
            (names(&leaf.locals), names(&leaf.upvars)),
            (vec!["scaled".to_owned()], vec!["index".to_owned()])
        );
        let outer = d
            .async_frame_variables(&frames[1], FormatOptions::default())
            .expect("the outer frame's variables");
        assert_eq!(
            (names(&outer.locals), names(&outer.upvars)),
            (vec!["ready".to_owned()], vec!["index".to_owned()])
        );
        let leaf_index = &leaf.upvars[0].summary;
        let scaled: u32 = leaf.locals[0].summary.parse().expect("scaled");
        assert_eq!(leaf_index, &(scaled / 10).to_string(), "{leaf:?}");
        assert_eq!(&outer.upvars[0].summary, leaf_index, "{outer:?}");
    });
}

/// Issue #1263: interrupting a running multi-threaded Tokio program selects a thread with
/// a symbolized frame, reports its pc and location, and makes it the current thread for
/// subsequent `bt` / `locals`.
#[test]
fn interrupt_multi_thread_tokio_reports_thread_and_location()
{
    harness::run(|_| {
        let fixture = fixture!("async_tokio");
        let controller =
            Controller::spawn(ferros_macos::new_session().expect("session"), ControllerOptions::default()).expect("spawn");
        controller
            .start(Target::Launch(LaunchSpec::new(fixture.path()).arg("park")))
            .expect("launch");
        let bp = controller
            .set_breakpoint(fixture.marker_location("task_running"))
            .expect("break in the running task");
        controller.resume(ResumeMode::Continue).expect("resume");
        loop {
            match controller
                .next_event(Some(Duration::from_secs(10)))
                .expect("alive")
                .expect("event")
            {
                ControllerEvent::Stopped(_) => break,
                ControllerEvent::Exited(event) => panic!("exited before the marker: {event:?}"),
                _ => {}
            }
        }
        // Delete the breakpoint and let the multi-threaded Tokio runtime run into `Never.await`.
        controller.delete_breakpoint(bp.id).expect("delete breakpoint");
        controller.resume(ResumeMode::Continue).expect("resume into parked runtime");
        std::thread::sleep(Duration::from_millis(50));

        controller.interrupt().expect("interrupt");
        let event = loop {
            match controller
                .next_event(Some(Duration::from_secs(10)))
                .expect("alive")
                .expect("event")
            {
                ControllerEvent::Stopped(event) => break event,
                ControllerEvent::Exited(event) => panic!("exited instead of interrupting: {event:?}"),
                _ => {}
            }
        };

        let StopEvent::Interrupted { thread: Some(thread) } = event else {
            panic!("expected Interrupted with a selected thread, got {event:?}");
        };
        let status = controller.status().expect("status");
        assert_eq!(
            status.selected_thread,
            Some(thread),
            "selected thread should follow interrupt"
        );

        let details = controller.stop_details(event).expect("stop_details");
        assert!(details.pc.is_some(), "expected non-null pc, got {details:?}");
        assert!(
            details.position.function.is_some(),
            "expected non-null function in location, got {details:?}"
        );
        assert!(
            details.position.file.is_some() && details.position.line.is_some(),
            "expected file and line in location, got {details:?}"
        );

        let (frames, selected_frame) = controller.backtrace(64).expect("backtrace on selected thread");
        assert!(!frames.is_empty(), "expected non-empty backtrace on selected thread");
        assert_eq!(frames[0].thread, thread, "backtrace should be on the selected thread");
        assert!(selected_frame < frames.len(), "selected frame should be in range");
    });
}

/// Issue #1278: `tasks --chains` puts the three tasks parked at one `.await` in one group,
/// and every task in exactly one group.
#[test]
fn tasks_chains_groups_tasks_at_the_same_await()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("async_tokio");
        let line = fixture.marker_line("task_running");
        let breakpoint = format!("break async_tokio/main.rs:{line}");
        let commands = [breakpoint.as_str(), "continue", "tasks --chains"];
        let tag = t.tag();
        let out = transcript::launch_batch_with(&tag, &fixture, &["--json"], &["current"], &commands, None);
        assert!(out.status.success(), "{out:?}");

        let chains = out
            .stdout
            .lines()
            .find_map(|line| match Message::from_line(line).expect("a message") {
                Message::Response(response) => match response.data {
                    ResponseData::AsyncTaskChains(chains) => Some(chains),
                    _ => None,
                },
                _ => None,
            })
            .expect("an async_task_chains response");
        assert_eq!(chains.diagnostic, None, "{chains:?}");

        let parked = chains
            .groups
            .iter()
            .find(|group| group.root.as_deref() == Some(&format!("{FIXTURE}::parked_outer")))
            .unwrap_or_else(|| panic!("a parked group: {chains:?}"));
        assert_eq!(parked.ids.len(), 3, "{chains:?}");
        assert_eq!(parked.state, ferros_protocol::AsyncTaskState::Idle, "{chains:?}");
        assert_eq!(parked.function, Some(format!("{FIXTURE}::parked_leaf")), "{chains:?}");
        let at = parked.at.as_deref().expect("the await's position");
        let suffix = format!("async_tokio/main.rs:{}", fixture.marker_line("leaf_await"));
        assert!(at.ends_with(&suffix), "{at}");

        // The running task and the one it spawned are groups of their own.
        assert_eq!(chains.groups.len(), 3, "{chains:?}");
        let mut ids: Vec<u64> = chains.groups.iter().flat_map(|group| group.ids.clone()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 5, "{chains:?}");
    });
}

/// Two futures with one name, laid out differently in their tasks (issue #1505): each task's
/// future is found where its own type puts it.
#[test]
fn futures_of_one_name_are_read_with_their_own_layout()
{
    harness::run(|t| {
        let (mut d, _) = stop_in_running_task(t, &fixture!("async_tokio"), &["twins"]);
        let tasks = d.async_tasks().expect("async tasks").tasks;
        let twins = tasks_running(&tasks, FIXTURE, "spawn_twins::same");
        let mut arguments = Vec::new();
        for twin in &twins {
            let frames = d.async_backtrace(twin.id).expect("the task's chain");
            let variables = d
                .async_frame_variables(&frames[0], FormatOptions::default())
                .expect("its variables");
            let mut fields = variables.upvars.iter().chain(&variables.locals);
            let argument = fields.next().expect("the argument");
            arguments.push((frames[0].state, argument.name.clone(), argument.summary.clone()));
        }
        arguments.sort_by(|a, b| a.1.cmp(&b.1));
        let expected = |name: &str, value: &str| (CoroutineState::Suspend(0), name.to_owned(), value.to_owned());
        let expected = vec![
            expected("narrow", "5"),
            expected("wide", "ferros_fixture_async_tokio::spawn_twins::Wide(6)"),
        ];
        assert_eq!(arguments, expected, "{tasks:?}");
    });
}
