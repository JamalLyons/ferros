//! Native integration tests for macOS process listing (`ferros_macos::processes`).
#![cfg(target_os = "macos")]

use std::time::{Duration, SystemTime};

use ferros_core::ProcessId;
use ferros_macos::processes::{Attachability, NotAttachableReason, list_processes};
use ferros_tests::{fixture, harness};

/// A spawned fixture appears in `list_processes()` with its path, name, user, start time,
/// and `Attachable` status.
#[test]
fn spawned_fixture_appears_with_path_and_is_attachable()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let target = t.spawn(&fixture, &["100000"]);
        let pid = target.pid();

        let processes = list_processes().expect("list_processes");
        let entry = processes
            .iter()
            .find(|entry| entry.pid == pid)
            .unwrap_or_else(|| panic!("spawned fixture pid {pid} missing from process list"));

        let expected_path = fixture.path().canonicalize().expect("canonical fixture path");
        let actual_path = entry
            .path
            .as_deref()
            .expect("spawned fixture should report its executable path")
            .canonicalize()
            .expect("canonical reported path");
        assert_eq!(actual_path, expected_path);

        let expected_name = expected_path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("fixture filename");
        assert_eq!(entry.name, expected_name);
        assert!(!entry.user.is_empty(), "expected non-empty user for fixture {pid}");

        let start_time = entry.start_time.expect("spawned fixture should report a start time");
        let now = SystemTime::now();
        let age = now.duration_since(start_time).unwrap_or(Duration::ZERO);
        assert!(
            age < Duration::from_secs(300),
            "fixture start_time looks stale: {start_time:?} (now={now:?})"
        );
        assert_eq!(entry.attachability, Attachability::Attachable);
        assert!(entry.attachability.is_attachable());
    });
}

/// System processes the user cannot attach to (such as PID 1 `launchd`) and the current
/// process appear in the list and are explicitly marked `NotAttachable` rather than
/// silently omitted.
///
/// No fixture is launched, so this test skips `harness::run`.
#[test]
fn system_processes_are_listed_and_marked_not_attachable()
{
    let processes = list_processes().expect("list_processes");

    let launchd = processes
        .iter()
        .find(|entry| entry.pid == ProcessId::new(1))
        .expect("PID 1 (launchd) must be present, not hidden silently");
    assert_eq!(launchd.name, "launchd");
    assert_eq!(launchd.uid, 0);
    assert_eq!(launchd.user, "root");
    assert!(launchd.start_time.is_some(), "launchd should report a start time");
    assert_eq!(
        launchd.attachability,
        Attachability::NotAttachable(NotAttachableReason::SystemProtected)
    );
    assert!(!launchd.attachability.is_attachable());

    let self_pid = ProcessId::new(std::process::id());
    let self_entry = processes
        .iter()
        .find(|entry| entry.pid == self_pid)
        .expect("current process should be present in process list");
    assert_eq!(
        self_entry.attachability,
        Attachability::NotAttachable(NotAttachableReason::CurrentProcess)
    );
}

/// A process that already has a debugger attached is marked `AlreadyTraced`.
#[test]
fn attached_fixture_is_marked_already_traced()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let target = t.spawn(&fixture, &["100000"]);
        let pid = target.pid();

        let mut session = ferros_macos::new_session().expect("new_session");
        session.attach(pid).expect("attach to fixture");

        let processes = list_processes().expect("list_processes");
        let entry = processes
            .iter()
            .find(|entry| entry.pid == pid)
            .unwrap_or_else(|| panic!("attached fixture pid {pid} missing from process list"));
        assert_eq!(
            entry.attachability,
            Attachability::NotAttachable(NotAttachableReason::AlreadyTraced)
        );

        session.detach().expect("detach from fixture");
    });
}
