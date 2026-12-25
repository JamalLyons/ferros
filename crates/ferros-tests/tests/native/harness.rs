//! Self-tests for the integration harness: cleanup on every path, timeouts, drop order.
#![cfg(target_os = "macos")]

use std::mem::DropGuard;
use std::panic::{self, AssertUnwindSafe};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use std::{fs, thread};

use ferros_core::SessionState;
use ferros_tests::dap_client::DapClient;
use ferros_tests::harness::{self, TEST_ID_ARG_PREFIX};
use ferros_tests::{fixture, scratch, transcript};

/// The deadline of a test of it, counted from when the body is ready for it.
const DEADLINE: Duration = Duration::from_millis(100);

/// Pid and identifying argument of a debuggee, handed out of a test body.
type Seen = Arc<Mutex<Option<(u32, String)>>>;

fn seen_debuggee(seen: &Seen) -> (u32, String)
{
    seen.lock()
        .expect("seen lock")
        .clone()
        .expect("the body never launched its debuggee")
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String
{
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_default()
}

fn assert_no_process(pid: u32, tag: &str)
{
    assert!(
        harness::wait_until_gone(pid, Duration::from_secs(2)),
        "debuggee {pid} is still running"
    );
    assert!(
        harness::tagged_pids(tag).is_empty(),
        "a process tagged {tag} is still running"
    );
}

#[test]
fn panic_in_body_kills_debuggee()
{
    let seen = Seen::default();
    let slot = Arc::clone(&seen);
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        harness::run(move |t| {
            let d = t.launch_with_args(&fixture!("loop_counter"), &["3000"]);
            *slot.lock().expect("slot lock") = Some((d.pid().raw(), d.tag().to_owned()));
            panic!("intentional panic from the test body");
        });
    }));

    let payload = result.expect_err("harness::run should propagate the body's panic");
    assert_eq!(panic_message(&*payload), "intentional panic from the test body");
    let (pid, tag) = seen_debuggee(&seen);
    assert_no_process(pid, &tag);
}

#[test]
fn deadline_kills_debuggee_and_reports_timeout()
{
    let seen = Seen::default();
    let slot = Arc::clone(&seen);
    let started = Instant::now();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        harness::run(move |t| {
            let d = t.launch_with_args(&fixture!("loop_counter"), &["3000"]);
            *slot.lock().expect("slot lock") = Some((d.pid().raw(), d.tag().to_owned()));
            t.expire_in(DEADLINE);
            thread::sleep(Duration::from_secs(60));
            drop(d);
        });
    }));
    let elapsed = started.elapsed();

    let payload = result.expect_err("a body that outlives its deadline must fail");
    let message = panic_message(&*payload);
    assert!(message.contains("timed out"), "unexpected timeout message: {message}");
    assert!(elapsed < Duration::from_secs(10), "timeout took {elapsed:?}");
    let (pid, tag) = seen_debuggee(&seen);
    assert_no_process(pid, &tag);
}

#[test]
fn deadline_reaps_a_spawned_child()
{
    let fixture = fixture!("loop_counter");
    let (pid_tx, pid_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (dropped_tx, dropped_rx) = mpsc::channel();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        harness::run(move |t| {
            let child = t.spawn(&fixture, &["3000"]);
            pid_tx.send(child.pid().raw()).expect("send child's pid");
            t.expire_in(DEADLINE);
            let _ = release_rx.recv();
            drop(child);
            let _ = dropped_tx.send(());
        });
    }));

    let payload = result.expect_err("a body that outlives its deadline must fail");
    let message = panic_message(&*payload);
    assert!(message.contains("timed out"), "unexpected timeout message: {message}");
    let pid = pid_rx.try_recv().expect("the body never spawned its fixture");
    // Inspect the process table while the timed-out worker still holds the guard. A
    // tag search misses zombies because they have no command line.
    let output = Command::new("/bin/ps")
        .args(["-o", "stat=", "-p"])
        .arg(pid.to_string())
        .output()
        .expect("read child's process state");
    drop(release_tx);
    dropped_rx.recv_timeout(Duration::from_secs(5)).expect("drop spawned guard");
    let state = String::from_utf8_lossy(&output.stdout);
    assert!(
        state.trim().is_empty(),
        "child {pid} survived the deadline in state {state:?}"
    );
}

#[test]
fn deadline_removes_registered_scratch_paths()
{
    // Set before the body starts, unlike the other tests' deadlines, so it needs room for a
    // busy machine: this test covers the timeout `run_with_timeout` is given.
    const TIMEOUT: Duration = Duration::from_secs(1);
    let (path_tx, path_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let started = Instant::now();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        harness::run_with_timeout(TIMEOUT, move |t| {
            let (_, file) = t.scratch_file("ferros-harness-selftest", ".gate");
            let dir = scratch::create_dir("ferros-harness-selftest");
            fs::write(dir.join("inner"), b"x").expect("write inside registered directory");
            t.remove_on_cleanup(dir.clone());
            assert!(file.exists() && dir.exists());
            path_tx.send((file, dir)).expect("send paths");
            // Hold the worker past the deadline: no drop guard in this body ever runs.
            let _ = release_rx.recv();
        });
    }));

    let payload = result.expect_err("a body that outlives its deadline must fail");
    assert!(panic_message(&*payload).contains("timed out"));
    let (file, dir) = path_rx.try_recv().expect("the body never created its scratch paths");
    let gone = (!file.exists(), !dir.exists());
    drop(release_tx);
    assert!(gone.0, "registered file {} survived the deadline", file.display());
    assert!(gone.1, "registered directory {} survived the deadline", dir.display());
    assert!(
        started.elapsed() < TIMEOUT + Duration::from_secs(4),
        "scratch removal must not extend deadline cleanup"
    );
}

#[test]
fn normal_completion_removes_registered_scratch_paths()
{
    let (path_tx, path_rx) = mpsc::channel();
    harness::run(move |t| {
        let (_, file) = t.scratch_file("ferros-harness-selftest", ".log");
        assert!(file.exists());
        path_tx.send(file).expect("send path");
    });
    let file = path_rx.try_recv().expect("the body never created its scratch file");
    assert!(
        !file.exists(),
        "registered file {} survived normal completion",
        file.display()
    );
}

#[test]
fn panic_removes_registered_scratch_paths()
{
    let (path_tx, path_rx) = mpsc::channel();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        harness::run(move |t| {
            let (_, file) = t.scratch_file("ferros-harness-selftest", ".log");
            path_tx.send(file).expect("send path");
            panic!("deliberate");
        });
    }));
    result.expect_err("the body's panic must propagate");
    let file = path_rx.try_recv().expect("the body never created its scratch file");
    assert!(!file.exists(), "registered file {} survived a panic", file.display());
}

#[test]
fn deadline_reaps_a_detached_debuggee()
{
    let seen = Seen::default();
    let slot = Arc::clone(&seen);
    let (release, released) = mpsc::channel::<()>();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        harness::run(move |t| {
            let mut d = t.launch_with_args(&fixture!("loop_counter"), &["3000"]);
            d.detach().expect("detach");
            *slot.lock().expect("slot lock") = Some((d.pid().raw(), d.tag().to_owned()));
            t.expire_in(DEADLINE);
            let _ = released.recv();
            drop(d);
        });
    }));

    let payload = result.expect_err("a body that outlives its deadline must fail");
    let message = panic_message(&*payload);
    assert!(message.contains("timed out"), "unexpected timeout message: {message}");
    let (pid, tag) = seen_debuggee(&seen);
    assert!(harness::process_is_gone(pid), "detached debuggee was not reaped");
    assert!(harness::tagged_pids(&tag).is_empty(), "detached debuggee survived");
    drop(release);
}

#[test]
fn drop_while_suspended_at_entry_kills_debuggee()
{
    harness::run(|t| {
        let d = t.launch_with_args(&fixture!("loop_counter"), &["3000"]);
        assert_eq!(d.state(), SessionState::Stopped);
        let (pid, tag) = (d.pid().raw(), d.tag().to_owned());
        let started = Instant::now();
        drop(d);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "drop took {:?}",
            started.elapsed()
        );
        assert_no_process(pid, &tag);
    });
}

#[test]
fn drop_while_running_kills_debuggee()
{
    harness::run(|t| {
        let mut d = t.launch_with_args(&fixture!("loop_counter"), &["3000"]);
        d.resume().expect("resume");
        let (pid, tag) = (d.pid().raw(), d.tag().to_owned());
        thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        drop(d);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "drop took {:?}",
            started.elapsed()
        );
        assert_no_process(pid, &tag);
    });
}

#[test]
fn drop_after_process_exited_by_itself()
{
    harness::run(|t| {
        let mut d = t.launch(&fixture!("hello"));
        d.resume().expect("resume");
        let pid = d.pid().raw();
        assert!(d.wait_for_stdout("hello from ferros fixture", Duration::from_secs(10)));
        assert!(harness::wait_until_gone(pid, Duration::from_secs(10)), "hello did not exit");
        let started = Instant::now();
        drop(d);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "drop took {:?}",
            started.elapsed()
        );
    });
}

#[test]
fn drop_after_detach_kills_debuggee()
{
    harness::run(|t| {
        let mut d = t.launch_with_args(&fixture!("loop_counter"), &["3000"]);
        d.detach().expect("detach");
        let (pid, tag) = (d.pid().raw(), d.tag().to_owned());
        // Detach releases session ownership; the guard's tag sweep is the backstop.
        assert_eq!(d.ownership(), None);
        thread::sleep(Duration::from_millis(100));
        assert!(!harness::process_is_gone(pid), "detach unexpectedly ended the debuggee");
        drop(d);
        assert_no_process(pid, &tag);
    });
}

/// The orphan left by a failed launch is found and killed by its identifying argument.
#[test]
fn kill_tagged_kills_orphan_by_argument()
{
    let tag = format!("{TEST_ID_ARG_PREFIX}orphan-check-{}", std::process::id());
    let mut child = DropGuard::new(
        Command::new(fixture!("loop_counter").path())
            .args(["3000", &tag])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn loop_counter"),
        |mut child| {
            let _ = child.kill();
            let _ = child.wait();
        },
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while harness::tagged_pids(&tag).is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let killed = harness::kill_tagged(&tag);
    assert_eq!(killed, vec![child.id()]);
    let status = child.wait().expect("wait for loop_counter");
    assert!(!status.success(), "loop_counter should have been killed");
    assert_eq!(harness::tagged_pids(&tag), Vec::<u32>::new());
}

/// Opt-in failure for a manual leak check: `FERROS_TEST_FORCE_FAIL=1 just test-integration`
/// must fail, and afterwards `pgrep -fl ferros-fixture-` must print nothing.
#[test]
fn forced_failure_for_leak_check()
{
    if std::env::var_os("FERROS_TEST_FORCE_FAIL").is_none_or(|value| value != "1") {
        return;
    }
    harness::run(|t| {
        let mut d = t.launch_with_args(&fixture!("loop_counter"), &["3000"]);
        d.resume().expect("resume");
        panic!(
            "FERROS_TEST_FORCE_FAIL=1: failing on purpose with a running debuggee (pid {})",
            d.pid().raw()
        );
    });
}

#[test]
fn dap_client_prints_stderr_on_disconnect()
{
    let _ = transcript::ferros_bin();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        harness::run(|_| {
            let mut dap = DapClient::start_with_args(&["--log-level", "not-a-valid-level"]);
            let _ = dap.request("initialize", serde_json::json!({"adapterID": "ferros"}));
        });
    }));

    let payload = result.expect_err("invalid --log-level must fail DAP startup");
    let message = panic_message(&*payload);
    assert!(
        message.contains("ferros dap closed its output"),
        "expected disconnect panic, got: {message}"
    );
    assert!(
        message.contains("stderr:") && message.contains("not-a-valid-level"),
        "expected DAP stderr in panic message, got: {message}"
    );
}

#[test]
fn dap_client_captures_stderr_during_session()
{
    let _ = transcript::ferros_bin();
    harness::run(|_| {
        let mut dap = DapClient::start_with_args(&["--log-file", "/nonexistent/ferros-test-dir/dap.log"]);
        let caps = dap.request("initialize", serde_json::json!({"adapterID": "ferros"}));
        assert_eq!(caps["success"], true);
        let stderr = dap.stderr();
        assert!(
            stderr.contains("warning: logging is disabled"),
            "expected logging warning on DAP stderr, got: {stderr:?}"
        );
    });
}

/// Opt-in failure exercised by [`failing_harness_test_prints_engine_events_and_dap_stderr`].
#[test]
fn forced_failure_prints_engine_events_and_dap_stderr()
{
    if std::env::var_os("FERROS_TEST_FORCE_FAIL_DIAGNOSTICS").is_none_or(|value| value != "1") {
        return;
    }
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let _d = t.launch(&fixture!("hello"));
        let mut dap = DapClient::start_with_args(&["--log-file", "/nonexistent/ferros-test-dir/dap.log"]);
        let caps = dap.request("initialize", serde_json::json!({"adapterID": "ferros"}));
        assert_eq!(caps["success"], true);
        panic!("deliberate diagnostic failure");
    });
}

#[test]
fn failing_harness_test_prints_engine_events_and_dap_stderr()
{
    let ferros = transcript::ferros_bin();
    let exe = std::env::current_exe().expect("current test binary");
    let output = Command::new(exe)
        .args([
            "harness::forced_failure_prints_engine_events_and_dap_stderr",
            "--exact",
            "--nocapture",
        ])
        .env("FERROS_TEST_FORCE_FAIL_DIAGNOSTICS", "1")
        .env("FERROS_BIN", ferros)
        .output()
        .expect("run child diagnostic test");

    assert!(!output.status.success(), "deliberately failing test unexpectedly passed");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--- engine events (") || stderr.contains("--- last "),
        "missing engine event header in stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("Launching process:"),
        "missing engine launch event in stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("--- end engine events ---"),
        "missing engine event footer in stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("--- ferros dap stderr ---") && stderr.contains("warning: logging is disabled"),
        "missing DAP stderr in failure output:\n{stderr}"
    );
}

/// Opt-in timeout exercised by [`timed_out_harness_test_prints_engine_events_and_dap_stderr`].
#[test]
fn forced_timeout_prints_engine_events_and_dap_stderr()
{
    if std::env::var_os("FERROS_TEST_FORCE_TIMEOUT_DIAGNOSTICS").is_none_or(|value| value != "1") {
        return;
    }
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let _d = t.launch(&fixture!("hello"));
        let mut dap = DapClient::start_with_args(&["--log-file", "/nonexistent/ferros-test-dir/dap.log"]);
        let caps = dap.request("initialize", serde_json::json!({"adapterID": "ferros"}));
        assert_eq!(caps["success"], true);
        while !dap.stderr().contains("warning: logging is disabled") {
            thread::sleep(Duration::from_millis(5));
        }
        t.expire_in(DEADLINE);
        thread::sleep(Duration::from_secs(60));
    });
}

#[test]
fn timed_out_harness_test_prints_engine_events_and_dap_stderr()
{
    let ferros = transcript::ferros_bin();
    let exe = std::env::current_exe().expect("current test binary");
    let output = Command::new(exe)
        .args([
            "harness::forced_timeout_prints_engine_events_and_dap_stderr",
            "--exact",
            "--nocapture",
        ])
        .env("FERROS_TEST_FORCE_TIMEOUT_DIAGNOSTICS", "1")
        .env("FERROS_BIN", ferros)
        .output()
        .expect("run child timeout diagnostic test");

    assert!(!output.status.success(), "deliberately timing-out test unexpectedly passed");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Launching process:"),
        "missing engine launch event on timeout in stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("--- ferros dap stderr ---") && stderr.contains("warning: logging is disabled"),
        "missing DAP stderr on timeout in stderr:\n{stderr}"
    );
}

/// Opt-in helper exercised by [`spawned_ferros_does_not_write_to_home_ferros_dir`].
#[test]
fn log_isolation_probe()
{
    if std::env::var_os("FERROS_TEST_LOG_ISOLATION_PROBE").is_none_or(|value| value != "1") {
        return;
    }
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let batch_tag = t.tag();
        let batch = transcript::launch_batch(&batch_tag, &fixture!("hello"), &[], &["continue"]);
        assert!(batch.status.success(), "{batch:?}");

        let interactive_tag = t.tag();
        let mut interactive = transcript::Interactive::launch(&interactive_tag, &fixture!("hello"), &[]);
        let reply = interactive.send("status");
        assert!(reply.starts_with("status: stopped"), "{reply}");
        drop(interactive);

        let mut json = transcript::JsonSession::launch(t.tag(), &fixture!("hello"), &["launch", "--json"], &[]);
        let _ = json.next_line();
        drop(json);

        let mut dap = DapClient::start();
        let caps = dap.request("initialize", serde_json::json!({"adapterID": "ferros"}));
        assert_eq!(caps["success"], true);
    });
}

#[test]
fn spawned_ferros_does_not_write_to_home_ferros_dir()
{
    let ferros = transcript::ferros_bin();
    let fake_home = scratch::create_dir("ferros-log-isolation-home");
    let _cleanup = DropGuard::new(fake_home.clone(), |path| {
        let _ = fs::remove_dir_all(path);
    });
    let exe = std::env::current_exe().expect("current test binary");
    let output = Command::new(exe)
        .args(["harness::log_isolation_probe", "--exact"])
        .env("FERROS_TEST_LOG_ISOLATION_PROBE", "1")
        .env("FERROS_BIN", ferros)
        .env("HOME", &fake_home)
        .env_remove("FERROS_LOG_FILE")
        .output()
        .expect("run child log isolation probe");

    assert!(
        output.status.success(),
        "log isolation probe failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !fake_home.join(".ferros").exists(),
        "spawned ferros created {} despite per-test FERROS_LOG_FILE isolation",
        fake_home.join(".ferros").display()
    );
}

/// Opt-in helper exercised by [`ferros_command_does_not_write_to_the_real_home`]: a session
/// that logs and needs the debug-info cache, with no isolation of its own.
#[test]
fn home_isolation_probe()
{
    let Some(executable) = std::env::var_os("FERROS_TEST_HOME_ISOLATION_PROBE") else {
        return;
    };
    let _ = transcript::ferros_bin();
    harness::run(move |t| {
        let tag = t.tag();
        let output = transcript::ferros_command()
            .args(["launch", "-c", "break main"])
            .arg(&executable)
            .args(["--", tag.as_str()])
            .stdin(Stdio::null())
            .output()
            .expect("run ferros launch");
        assert!(String::from_utf8_lossy(&output.stdout).contains("launched"), "{output:?}");
        let isolation = transcript::isolation();
        let [_, (_, cache), (_, log)] = isolation.as_slice() else {
            panic!("config, cache and log: {isolation:?}");
        };
        assert!(log.is_file(), "no log at {}", log.display());
        assert!(cache.join("ferros/debuginfo").is_dir(), "no cache at {}", cache.display());
    });
}

/// `transcript::ferros_command` alone keeps the log and the cache out of the home directory,
/// and their own directory goes with the test (#1442).
#[test]
fn ferros_command_does_not_write_to_the_real_home()
{
    let ferros = transcript::ferros_bin();
    let root = scratch::create_dir("ferros-home-isolation");
    let _cleanup = DropGuard::new(root.clone(), |path| {
        let _ = fs::remove_dir_all(path);
    });
    let (home, temporary) = (root.join("home"), root.join("tmp"));
    fs::create_dir(&home).expect("home directory");
    fs::create_dir(&temporary).expect("temporary directory");
    // Away from its dSYM, so ferros needs the cache.
    let executable = root.join("program");
    fs::copy(fixture!("hello").path(), &executable).expect("copy executable");
    let output = Command::new(std::env::current_exe().expect("current test binary"))
        .args(["harness::home_isolation_probe", "--exact"])
        .env("FERROS_TEST_HOME_ISOLATION_PROBE", &executable)
        .env("FERROS_BIN", ferros)
        .env("HOME", &home)
        .env("TMPDIR", &temporary)
        .env_remove("XDG_CACHE_HOME")
        .env_remove("FERROS_LOG_FILE")
        .output()
        .expect("run child home isolation probe");
    assert!(
        output.status.success(),
        "home isolation probe failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for path in [".ferros", ".cache/ferros"] {
        assert!(!home.join(path).exists(), "ferros wrote to ~/{path}");
    }
    let left: Vec<_> = fs::read_dir(&temporary)
        .expect("temporary directory")
        .map(|entry| entry.expect("entry").file_name())
        .filter(|name| name.to_string_lossy().starts_with("ferros-test-home"))
        .collect();
    assert!(left.is_empty(), "{left:?} outlived the test");
}

/// The trace `harness::run` saves for this thread's test's first launch, removed first.
fn fresh_trace_path() -> std::path::PathBuf
{
    let test = thread::current().name().unwrap_or("ferros-test").to_owned();
    let path = harness::trace::dir().join(harness::trace::file_name(&test, 0));
    let _ = fs::remove_file(&path);
    path
}

#[test]
fn failing_test_saves_a_replayable_backend_trace()
{
    use ferros_core::backend::record::{BackendCall, ReplayBackend, Trace};
    use ferros_core::objfile::mock::MockObjectFormat;

    let path = fresh_trace_path();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        harness::run(|t| {
            let mut d = t.launch(&fixture!("hello"));
            let _ = d.read_registers().expect("entry registers");
            panic!("intentional failure after a launch");
        });
    }));
    assert!(result.is_err(), "the body's panic must fail the test");

    let trace = Trace::from_file(&path).unwrap_or_else(|err| panic!("no saved trace at {}: {err}", path.display()));
    fs::remove_file(&path).expect("remove saved trace");
    let calls: Vec<_> = trace.records.iter().map(|record| &record.call).collect();
    assert!(matches!(calls.first(), Some(BackendCall::Launch { .. })), "{calls:?}");
    assert!(
        calls.iter().any(|call| matches!(call, BackendCall::ReadRegisters { .. })),
        "{calls:?}"
    );
    assert!(
        matches!(calls.last(), Some(BackendCall::Kill)),
        "drop's kill is recorded: {calls:?}"
    );

    // The saved trace drives a session with no process.
    let replay = ReplayBackend::new(trace);
    let handle = replay.handle();
    let mut session = ferros_core::Session::new(Box::new(replay), MockObjectFormat::shared());
    session
        .launch(&ferros_core::LaunchSpec::new("ferros-fixture-hello"))
        .expect("replayed launch");
    session.read_registers().expect("replayed registers");
    drop(session);
    handle.finish().expect("replay follows the saved trace");
}

#[test]
fn passing_test_saves_no_trace_unless_asked()
{
    if std::env::var_os(harness::RECORD_DIR_ENV).is_some_and(|dir| !dir.is_empty()) {
        return; // FERROS_RECORD_DIR asks every test to save its traces.
    }
    let path = fresh_trace_path();
    harness::run(|t| {
        let d = t.launch(&fixture!("hello"));
        drop(d);
    });
    assert!(!path.exists(), "a passing test saved {}", path.display());
}
