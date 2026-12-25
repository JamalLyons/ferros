//! Launch and attach failures that signing ferros does not fix (issues #1134, #1441).
//!
//! `posix_spawn` answers a directory or a file without execute permission with `EACCES`
//! and a file it cannot load with `ENOEXEC`; a pid that names no process is `ESRCH`. None
//! of these is a refusal of debugger access, so none carries the signing remedy
//! (`ferros report`, `--resign`), and a pid that never existed is "not found", not
//! "has exited". A process of another user and one that another debugger traces say so.
#![cfg(target_os = "macos")]

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use ferros_core::backend::{Backend, BackendError};
use ferros_core::{BreakpointLocation, DebuggerError, LaunchSpec, ProcessId, StopEvent};
use ferros_macos::MacOSBackend;
use ferros_tests::{fixture, harness, scratch, transcript};
use nix::errno::Errno;

/// A pid above macOS's `kern.maxproc` ceiling (99998), so no process can have it.
const NO_SUCH_PID: u32 = 999_999;

/// A scratch file or directory, removed even if an assertion panics.
struct Scratch(PathBuf);
impl Drop for Scratch
{
    fn drop(&mut self)
    {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_dir(&self.0);
    }
}

/// A scratch file holding `contents` with permission bits `mode`.
fn scratch_file(stem: &str, contents: &[u8], mode: u32) -> Scratch
{
    let (mut file, path) = scratch::create_file(stem, "");
    file.write_all(contents).expect("write scratch file");
    drop(file);
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("permissions");
    Scratch(path)
}

/// The `Os` error a launch of `program` returns, with its errno and message.
fn launch_os_error(program: &Path) -> (i64, String)
{
    let mut backend = MacOSBackend::new().expect("backend");
    match backend.launch(&LaunchSpec::new(program)) {
        Err(BackendError::Os { code, message }) => (code, message),
        other => panic!("expected Os for {}, got {other:?}", program.display()),
    }
}

/// `ferros launch <program>`'s stderr; the launch must fail.
fn cli_launch_stderr(program: &Path) -> String
{
    cli_stderr(&["launch", program.to_str().expect("utf-8 path")])
}

fn cli_stderr(args: &[&str]) -> String
{
    let output = transcript::ferros_command()
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run ferros");
    assert!(!output.status.success(), "ferros {args:?} succeeded");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The signing remedy appears nowhere in `text`.
fn assert_no_signing_hint(text: &str)
{
    assert!(!text.contains("ferros report"), "{text}");
    assert!(!text.contains("--resign"), "{text}");
    assert!(!text.contains("signing"), "{text}");
}

/// A directory is `EACCES` from `posix_spawn`: reported as a directory, not as a
/// debugger-permission denial.
#[test]
fn launching_a_directory_says_it_is_a_directory()
{
    harness::run(|_| {
        let dir = Scratch(scratch::create_dir("ferros-launch-dir"));
        let (code, message) = launch_os_error(&dir.0);
        assert_eq!(code, i64::from(Errno::EACCES as i32), "{message}");
        assert!(message.contains("is a directory"), "{message}");
        assert_no_signing_hint(&message);
    });
}

/// A Mach-O executable without its execute bit is `EACCES`: reported as missing execute
/// permission.
#[test]
fn launching_a_file_without_execute_permission_says_so()
{
    harness::run(|_| {
        let bytes = fs::read(fixture!("hello").path()).expect("read fixture");
        let file = scratch_file("ferros-launch-nox", &bytes, 0o644);
        let (code, message) = launch_os_error(&file.0);
        assert_eq!(code, i64::from(Errno::EACCES as i32), "{message}");
        assert!(message.contains("execute permission"), "{message}");
        assert_no_signing_hint(&message);
    });
}

/// An executable text file with no `#!` line is `ENOEXEC`: reported as not a Mach-O
/// executable, keeping the errno (not `-1`).
#[test]
fn launching_a_non_mach_o_file_says_it_is_not_an_executable()
{
    harness::run(|_| {
        let file = scratch_file("ferros-launch-text", b"[package]\nname = \"x\"\n", 0o755);
        let (code, message) = launch_os_error(&file.0);
        assert_eq!(code, i64::from(Errno::ENOEXEC as i32), "{message}");
        assert!(message.contains("not a Mach-O executable"), "{message}");
    });
}

/// The CLI prints the plain reason and no signing hint for a directory, a file without
/// execute permission, and a non-executable format.
#[test]
fn cli_launch_of_a_non_executable_prints_no_signing_hint()
{
    let _ = transcript::ferros_bin();
    harness::run(|_| {
        let dir = Scratch(scratch::create_dir("ferros-cli-launch-dir"));
        let stderr = cli_launch_stderr(&dir.0);
        assert!(stderr.contains("is a directory"), "{stderr}");
        assert_no_signing_hint(&stderr);

        let nox = scratch_file("ferros-cli-launch-nox", b"#!/bin/sh\n", 0o644);
        let stderr = cli_launch_stderr(&nox.0);
        assert!(stderr.contains("execute permission"), "{stderr}");
        assert_no_signing_hint(&stderr);

        let text = scratch_file("ferros-cli-launch-text", b"not a program\n", 0o755);
        let stderr = cli_launch_stderr(&text.0);
        assert!(stderr.contains("not a Mach-O executable"), "{stderr}");
        assert!(!stderr.contains("OS error -1"), "{stderr}");
        assert_no_signing_hint(&stderr);
    });
}

/// Attaching to a pid no process can have is `NotFound` saying the process was not found,
/// through the backend, the session, and the CLI.
#[test]
fn attaching_to_a_missing_pid_says_not_found()
{
    let _ = transcript::ferros_bin();
    harness::run(|_| {
        let mut backend = MacOSBackend::new().expect("backend");
        match backend.attach(ProcessId::from(NO_SUCH_PID)) {
            Err(BackendError::NotFound(message)) => {
                assert_eq!(message, format!("process {NO_SUCH_PID} not found"));
            }
            other => panic!("expected NotFound, got {other:?}"),
        }

        let mut session = ferros_macos::new_session().expect("session");
        assert!(matches!(
            session.attach(ProcessId::from(NO_SUCH_PID)),
            Err(DebuggerError::Backend(BackendError::NotFound(ref message))) if message.ends_with("not found")
        ));

        let stderr = cli_stderr(&["attach", &NO_SUCH_PID.to_string()]);
        assert!(stderr.contains(&format!("process {NO_SUCH_PID} not found")), "{stderr}");
        assert!(!stderr.contains("has exited"), "{stderr}");
        assert_no_signing_hint(&stderr);
    });
}

/// launchd belongs to root. The refusal says so whether the architecture query or, had that
/// passed, `task_for_pid` is what macOS refuses.
#[test]
fn attaching_to_another_users_process_says_so()
{
    /// `CPU_TYPE_ARM64` (`<mach/machine.h>`).
    const CPU_TYPE_ARM64: u32 = 0x0100_000c;

    if nix::unistd::geteuid().is_root() {
        eprintln!("skipped: root may attach to every user's processes");
        return;
    }
    let _ = transcript::ferros_bin();
    harness::run(|_| {
        for refused_by_task_for_pid in [false, true] {
            let mut backend = MacOSBackend::new().expect("backend");
            if refused_by_task_for_pid {
                backend.override_next_target_cpu_type(CPU_TYPE_ARM64);
                backend.fail_next_task_for_pid();
            }
            match backend.attach(ProcessId::from(1)) {
                Err(BackendError::PermissionDenied(message)) => {
                    assert!(
                        message.contains("process 1 belongs to another user (root)"),
                        "{refused_by_task_for_pid}: {message}"
                    );
                    assert!(!message.contains("not found"), "{message}");
                }
                other => panic!("{refused_by_task_for_pid}: expected PermissionDenied, got {other:?}"),
            }
        }

        let stderr = cli_stderr(&["attach", "1"]);
        assert!(stderr.contains("process 1 belongs to another user (root)"), "{stderr}");
        assert!(!stderr.contains("not found"), "{stderr}");
        assert!(
            stderr.contains("hint: The OS refused debugger access. Another user's process"),
            "{stderr}"
        );
    });
}

/// `EBUSY` naming the process, and the debugger `tracer` that holds it.
fn assert_names_the_tracer(error: &BackendError, pid: ProcessId, tracer: u32)
{
    let BackendError::Os { code, message } = error else {
        panic!("expected Os, got {error:?}");
    };
    assert_eq!(*code, i64::from(Errno::EBUSY as i32), "{message}");
    assert!(
        message.contains(&format!("another debugger is already attached to process {pid}: ")),
        "{message}"
    );
    assert!(message.contains(&format!("(pid {tracer})")), "{message}");
}

/// A second attach names the debugger that is already there, whether the check before the
/// attach or `PT_ATTACHEXC` itself finds it. The first debugger still gets its next stop.
#[test]
fn attaching_to_a_traced_process_names_the_other_debugger()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        // Another ferros attaches to a program this test started, so the parent the kernel
        // reports for the program changes from this test to that debugger.
        let target = t.spawn(&fixture!("loop_counter"), &["100000"]);
        let mut first = transcript::JsonSession::attach(t.tag(), &["attach", "--json"], target.pid().raw());
        while !first.next_line().contains(r#""event":"attached""#) {}
        for missed_by_the_check in [false, true] {
            let mut second = MacOSBackend::new().expect("backend");
            if missed_by_the_check {
                second.miss_next_tracer();
            } else {
                // Never reached: the check refuses before the attach takes the task port,
                // and with it the exception ports the first debugger listens on.
                second.fail_next_task_for_pid();
            }
            let error = second.attach(target.pid()).expect_err("the program is already traced");
            assert_names_the_tracer(&error, target.pid(), first.pid());
        }
        let stderr = cli_stderr(&["attach", &target.pid().to_string()]);
        assert!(stderr.contains("another debugger is already attached"), "{stderr}");
        assert_no_signing_hint(&stderr);
        first.send(r#"{"version":1,"id":1,"command":"detach","args":""}"#);
        first.send(r#"{"version":1,"id":2,"command":"quit","args":""}"#);
        assert!(first.wait_exit().0.success(), "the first ferros failed");
        drop(target);

        // A program that keeps reaching the first debugger's breakpoint.
        let fixture = fixture!("loop_counter");
        let mut d = t.launch_with_args(&fixture, &["100000"]);
        d.set_breakpoint(BreakpointLocation::Line {
            file: "loop_counter.rs".to_owned(),
            line: fixture.marker_line("loop_call"),
        })
        .expect("set_breakpoint");
        for round in 0..5 {
            // Refused both while the program runs (or has just stopped) and while it is held.
            for resume in [true, false] {
                if resume {
                    d.resume().expect("resume");
                }
                let error = MacOSBackend::new()
                    .expect("backend")
                    .attach(d.pid())
                    .expect_err("the program is already traced");
                assert_names_the_tracer(&error, d.pid(), std::process::id());
                if resume {
                    let stop = d.wait(Some(Duration::from_secs(5))).expect("wait").expect("a stop");
                    assert!(matches!(stop, StopEvent::Breakpoint { .. }), "round {round}: {stop:?}");
                }
            }
        }
    });
}
