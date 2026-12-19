//! Tokio built with `--cfg tokio_unstable` records where each task was spawned, and task
//! discovery reports it; stable Tokio has no such metadata, and its tasks report none
//! (issue #1079). Tokio keeps no task name in task memory, so names stay `None`.
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{AsyncTask, StopEvent};
use ferros_tests::fixture::Fixture;
use ferros_tests::transcript::Interactive;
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

#[test]
fn repl_tasks_prints_spawn_locations_only_when_present()
{
    harness::run(|t| {
        let unstable = fixture!("async_tokio_unstable");
        let task_running = unstable.marker_line("task_running");
        let parked_line = unstable.marker_line("spawn_parked");
        let running_line = unstable.marker_line("spawn_running");
        let tag = t.tag();
        let mut ferros = Interactive::launch(&tag, &unstable, &[]);

        let reply = ferros.send(&format!("break {}:{task_running}", unstable.source_path().display()));
        assert!(reply.starts_with("breakpoint 1 at "), "{reply:?}");
        let reply = ferros.send("continue");
        assert!(reply.starts_with("stopped: breakpoint 1 at 0x"), "{reply:?}");

        let list = ferros.send("tasks");
        let lines: Vec<&str> = list.lines().collect();
        assert_eq!(lines.len(), 3, "two parked and the running one:\n{list}");
        for line in &lines {
            let expected_line = if line.contains("async_tokio_unstable::parked") {
                parked_line
            } else if line.contains("async_tokio_unstable::running") {
                running_line
            } else {
                panic!("unexpected task line:\n{line}\nfull output:\n{list}");
            };
            let (_, tail) = line
                .split_once(" (spawned at ")
                .unwrap_or_else(|| panic!("expected spawn location in:\n{line}"));
            let location = tail
                .strip_suffix(')')
                .unwrap_or_else(|| panic!("expected closing paren in:\n{line}"));
            let (file_and_line, col) = location
                .rsplit_once(':')
                .unwrap_or_else(|| panic!("expected file:line:column in {location:?}"));
            let col_num: u32 = col
                .parse()
                .unwrap_or_else(|_| panic!("expected numeric column in {location:?}"));
            assert!(col_num > 0, "expected positive column in {location:?}");
            assert!(
                file_and_line.ends_with(&format!("async_tokio_unstable/main.rs:{expected_line}")),
                "expected spawn location at line {expected_line}, got {location:?} in:\n{line}"
            );
        }

        let _ = ferros.send("kill");
        let _ = ferros.finish();

        // Stable Tokio reports no spawn locations, so REPL `tasks` prints nothing extra.
        let stable = fixture!("async_tokio");
        let stable_running = stable.marker_line("task_running");
        let mut ferros_stable = Interactive::launch(&tag, &stable, &["current"]);
        let reply = ferros_stable.send(&format!("break {}:{stable_running}", stable.source_path().display()));
        assert!(reply.starts_with("breakpoint 1 at "), "{reply:?}");
        let reply = ferros_stable.send("continue");
        assert!(reply.starts_with("stopped: breakpoint 1 at 0x"), "{reply:?}");

        let stable_list = ferros_stable.send("tasks");
        assert_eq!(stable_list.lines().count(), 5, "{stable_list}");
        assert!(
            !stable_list.contains("spawned at"),
            "stable Tokio tasks must not print spawn locations:\n{stable_list}"
        );

        let _ = ferros_stable.send("kill");
        let _ = ferros_stable.finish();
    });
}
