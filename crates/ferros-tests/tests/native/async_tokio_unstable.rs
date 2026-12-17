//! Tokio built with `--cfg tokio_unstable` records where each task was spawned, and task
//! discovery reports it; stable Tokio has no such metadata, and its tasks report none
//! (issue #1079). Tokio keeps no task name in task memory, so names stay `None`.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{AsyncTask, StopEvent};
use ferros_tests::fixture::Fixture;
use ferros_tests::{fixture, harness};

/// The tasks the fixture holds where its running task calls `task_running`.
fn tasks_at_marker(t: &harness::TestContext, fixture: &Fixture, args: &[&str]) -> Vec<AsyncTask>
{
    let mut d = t.launch_with_args(fixture, args);
    d.set_breakpoint(fixture.marker_location("task_running"))
        .expect("break in the running task");
    d.resume().expect("resume");
    let stop = d.wait(Some(Duration::from_secs(10))).expect("wait");
    assert!(matches!(stop, Some(StopEvent::Breakpoint { .. })), "got {stop:?}");
    let found = d.async_tasks().expect("async tasks");
    assert_eq!(found.runtime, Some("tokio"), "{found:?}");
    assert_eq!(found.diagnostic, None, "{found:?}");
    found.tasks
}

fn function(task: &AsyncTask) -> &str
{
    task.future.as_ref().map_or("<no future>", |future| future.function.as_str())
}

#[test]
fn tokio_unstable_tasks_report_spawn_locations()
{
    harness::run(|t| {
        let fixture = fixture!("async_tokio_unstable");
        let tasks = tasks_at_marker(t, &fixture, &[]);
        let summary: Vec<_> = tasks
            .iter()
            .map(|task| (task.id, function(task).to_owned(), task.spawn_location.clone()))
            .collect();
        assert_eq!(tasks.len(), 3, "two parked and the running one: {summary:?}");
        let parked_line = fixture.marker_line("spawn_parked");
        let running_line = fixture.marker_line("spawn_running");
        for task in &tasks {
            let expected = match function(task) {
                "async_tokio_unstable::parked" => parked_line,
                "async_tokio_unstable::running" => running_line,
                other => panic!("unexpected task {other}: {summary:?}"),
            };
            let location = task.spawn_location.as_ref().expect("a tokio_unstable task's spawn location");
            assert!(
                location.file.ends_with("async_tokio_unstable/main.rs"),
                "task {}: {location:?}",
                task.id
            );
            assert_eq!(location.line, Some(expected), "task {}: {summary:?}", task.id);
            assert!(location.column.is_some_and(|column| column > 0), "{location:?}");
            assert_eq!(task.name, None, "Tokio keeps no name in task memory");
        }
    });
}

#[test]
fn stable_tokio_tasks_have_no_spawn_location()
{
    harness::run(|t| {
        let fixture = fixture!("async_tokio");
        let tasks = tasks_at_marker(t, &fixture, &["current"]);
        assert_eq!(tasks.len(), 5, "{tasks:?}");
        for task in &tasks {
            assert!(task.future.is_some(), "{task:?}");
            assert_eq!((&task.name, &task.spawn_location), (&None, &None), "{task:?}");
        }
    });
}
