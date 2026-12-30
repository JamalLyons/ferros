//! Children of the debugged process run without the debugger (issue #1392), also those that
//! are still running when the session ends (issue #1470).
//!
//! A child inherits the traps ferros planted and its exception port. The exception loop
//! lets such a child go: its original instructions and exception ports are put back, and
//! nothing it does stops or suspends the debugged process. The first acceptance test is
//! `breakpoints::forked_child_ignores_parent_breakpoints`.
#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use ferros_core::arch::Arm64;
use ferros_core::backend::DetachMode;
use ferros_core::{BreakpointLocation, ProcessId, ResumeRequest, Session, SessionState, StopEvent, ThreadAction};
use ferros_macos::{MacOSBackend, diagnostics};
use ferros_tests::control::ControlDir;
use ferros_tests::harness::{self, Debuggee, TestContext};
use ferros_tests::symbols::function_address;
use ferros_tests::{Fixture, fixture};

/// How long a test waits for one stop or for output.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// `SIGCHLD` on macOS. The session passes it on; the backend alone reports it.
const SIGCHLD: i32 = 20;

/// The next stop within [`STOP_TIMEOUT`]; panics on a timeout.
fn next_stop(session: &mut Session) -> StopEvent
{
    session
        .wait(Some(STOP_TIMEOUT))
        .expect("wait")
        .unwrap_or_else(|| panic!("no stop within {STOP_TIMEOUT:?}"))
}

/// Launch the fixture in `mode` with a breakpoint in `hit_me`.
fn launch_with_breakpoint(t: &TestContext, fixture: &Fixture, mode: &str) -> Debuggee
{
    let mut d = t.launch_with_args(fixture, &[mode]);
    let hit_me = function_address(&mut d, fixture, "hit_me");
    d.set_breakpoint(BreakpointLocation::Address(hit_me)).expect("breakpoint");
    d
}

/// Resume to the parent's own call of `hit_me`, the only stop, then to its exit. The child's
/// output and `status` must be there by the time the parent stops.
fn expect_only_the_parent_stops(d: &mut Debuggee, child_output: &str, status: &str)
{
    d.resume().expect("resume");
    let stop = next_stop(d);
    let StopEvent::Breakpoint { thread, .. } = stop else {
        panic!("expected the parent's breakpoint, got {stop:?}, stdout: {}", d.stdout());
    };
    assert!(
        d.threads().expect("threads").contains(&thread),
        "the stop names thread {thread}, which is not the parent's"
    );
    for expected in [child_output, status] {
        assert!(
            d.wait_for_stdout(expected, STOP_TIMEOUT),
            "the parent stopped before {expected:?}, stdout: {}",
            d.stdout()
        );
    }
    d.resume().expect("resume from the parent's breakpoint");
    assert_eq!(next_stop(d), StopEvent::Exited { code: 0 });
    assert_eq!(d.state(), SessionState::Exited);
    assert!(d.wait_for_stdout("hit_me: parent", STOP_TIMEOUT), "stdout: {}", d.stdout());
}

/// A breakpoint in code a `pre_exec` closure calls does not hang the child's start.
#[test]
fn a_breakpoint_reached_by_a_pre_exec_closure_does_not_hang()
{
    harness::run(|t| {
        let fixture = fixture!("forked_child");
        let mut d = launch_with_breakpoint(t, &fixture, "pre-exec");
        expect_only_the_parent_stops(&mut d, "hit_me: pre_exec", "child status: exit status: 7");
        assert!(d.stdout().contains("exec child ran"), "stdout: {}", d.stdout());
    });
}

/// Another thread of the parent runs on while and after the child is let go.
#[test]
fn other_threads_of_the_parent_run_on()
{
    harness::run(|t| {
        let fixture = fixture!("forked_child");
        let mut d = launch_with_breakpoint(t, &fixture, "fork-peer");
        expect_only_the_parent_stops(&mut d, "hit_me: child", "child status: exit status: 7");
        assert!(d.stdout().contains("peer ran on"), "stdout: {}", d.stdout());
    });
}

/// A child started without a closure has none of the traps, but it does have the exception
/// port. Its crash is its own: the parent sees the signal and never stops for it.
#[test]
fn a_crash_of_a_spawned_child_is_not_a_stop_of_the_parent()
{
    harness::run(|t| {
        let fixture = fixture!("forked_child");
        let mut d = launch_with_breakpoint(t, &fixture, "crash");
        expect_only_the_parent_stops(&mut d, "", "child status: signal: 5 (SIGTRAP)");
    });
}

/// Letting a child go does not take away an exception handler it installed itself.
#[test]
fn a_child_keeps_its_own_exception_handler()
{
    harness::run(|t| {
        let fixture = fixture!("forked_child");
        let mut d = launch_with_breakpoint(t, &fixture, "fork-handler");
        expect_only_the_parent_stops(&mut d, "own handler kept: true", "child status: exit status: 7");
    });
}

/// A child does not stop at, or die of, a hardware breakpoint of the parent.
#[test]
fn a_forked_child_ignores_hardware_breakpoints()
{
    harness::run(|t| {
        let fixture = fixture!("forked_child");
        let mut d = t.launch_with_args(&fixture, &["fork"]);
        let hit_me = function_address(&mut d, &fixture, "hit_me");
        d.set_hardware_breakpoint(BreakpointLocation::Address(hit_me), None)
            .expect("hardware breakpoint");
        expect_only_the_parent_stops(&mut d, "hit_me: child", "child status: exit status: 7");
    });
}

/// The child keeps the traps it was forked with, even one deleted in the parent since. It is
/// let go while the parent is stopped, without starting the parent.
#[test]
fn a_child_runs_on_from_a_deleted_breakpoint_while_the_parent_is_stopped()
{
    harness::run(|t| {
        let fixture = fixture!("forked_child");
        let control = ControlDir::new();
        let gate = control.path().join("gate");
        let mut d = t.launch_with_args(&fixture, &["fork-gated", gate.to_str().expect("a UTF-8 path")]);
        let hit_me = function_address(&mut d, &fixture, "hit_me");
        let id = d.set_breakpoint(BreakpointLocation::Address(hit_me)).expect("breakpoint");
        d.resume().expect("resume");
        assert!(d.wait_for_stdout("forked", STOP_TIMEOUT), "stdout: {}", d.stdout());

        d.interrupt().expect("interrupt");
        assert!(matches!(next_stop(&mut d), StopEvent::Interrupted { .. }));
        d.delete_breakpoint(id).expect("delete");
        control.release("gate");
        assert!(
            d.wait_for_stdout("hit_me: child", STOP_TIMEOUT),
            "the child did not run on, stdout: {}",
            d.stdout()
        );
        assert_eq!(d.wait(Some(Duration::from_millis(100))).expect("wait"), None);
        assert!(!d.stdout().contains("child status"), "the parent ran while stopped");

        d.resume().expect("resume");
        assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 });
        assert!(
            d.wait_for_stdout("child status: exit status: 7", STOP_TIMEOUT),
            "stdout: {}",
            d.stdout()
        );
    });
}

/// `next` over a `fork` plants a trap on the line after it, which the child reaches too.
#[test]
fn stepping_over_a_fork_stays_in_the_parent()
{
    harness::run(|t| {
        let fixture = fixture!("forked_child");
        // The child ends only after the step, so its SIGCHLD plays no part in it.
        let control = ControlDir::new();
        let gate = control.path().join("gate");
        let mut d = t.launch_with_args(&fixture, &["fork-gated", gate.to_str().expect("a UTF-8 path")]);
        d.run_to_marker(&fixture, "call_fork");
        d.step_over().expect("next");
        let stop = next_stop(&mut d);
        assert!(matches!(stop, StopEvent::SingleStep { .. }), "got {stop:?}");
        let pc = d.read_registers().expect("registers").pc;
        assert_eq!(
            d.source_position(pc).expect("position").line,
            Some(fixture.marker_line("after_fork"))
        );

        control.release("gate");
        d.resume().expect("resume");
        assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 });
        for expected in ["hit_me: child", "child status: exit status: 7", "hit_me: parent"] {
            assert!(d.wait_for_stdout(expected, STOP_TIMEOUT), "stdout: {}", d.stdout());
        }
    });
}

/// The traps that hold new threads during a one-thread resume are the backend's own. A
/// thread the child starts passes them.
#[test]
fn a_thread_started_by_the_child_is_not_held()
{
    harness::run(|t| {
        let fixture = fixture!("forked_child");
        let mut d = t.launch_with_args(&fixture, &["fork-thread"]);
        d.run_to_marker(&fixture, "call_fork");
        let main = d.selected_thread().expect("a selected thread");
        d.backend_mut()
            .resume(&ResumeRequest::all(ThreadAction::Suspend).with_thread(main, ThreadAction::Continue))
            .expect("resume one thread");
        let stop = d.backend_mut().wait(Some(STOP_TIMEOUT)).expect("wait");
        assert!(
            matches!(stop, Some(StopEvent::Signal { signal: SIGCHLD, thread }) if thread == main),
            "expected the end of the child, got {stop:?}, stdout: {}",
            d.stdout()
        );
        d.backend_mut().resume(&ResumeRequest::continue_all()).expect("resume");
        let end = d.backend_mut().wait(Some(STOP_TIMEOUT)).expect("wait");
        assert_eq!(end, Some(StopEvent::Exited { code: 0 }));
        for expected in ["hit_me: child thread", "child status: exit status: 7"] {
            assert!(d.wait_for_stdout(expected, STOP_TIMEOUT), "stdout: {}", d.stdout());
        }
    });
}

/// The names of the children that each shape of the fixture's `outlive` mode leaves.
static SHAPES: [(&str, &[&str]); 2] = [("family", &["child-0", "child-1", "grandchild"]), ("daemon", &["daemon"])];

/// The arguments of the fixture for `mode` with `shape`, whose files are in `control`.
fn outlive_args<'a>(mode: &'a str, shape: &'a str, control: &'a ControlDir) -> [&'a str; 3]
{
    [mode, shape, control.path().to_str().expect("a UTF-8 path")]
}

/// Run the program until its children wait. The session waits meanwhile, or it would not pass
/// on the `SIGCHLD` of a child that ends.
fn run_until_forked(session: &mut Session, control: &ControlDir)
{
    let deadline = Instant::now() + STOP_TIMEOUT;
    session.resume().expect("resume");
    while !control.path().join("forked").exists() {
        assert!(Instant::now() < deadline, "the program did not start its children");
        let stop = session.wait(Some(Duration::from_millis(5))).expect("wait");
        assert_eq!(stop, None, "the program stopped");
    }
}

/// Launch the fixture with a breakpoint in `hit_me` and run it until its children wait.
fn launch_outlived(t: &TestContext, mode: &str, shape: &str, control: &ControlDir) -> Debuggee
{
    let fixture = fixture!("forked_child");
    let mut d = t.launch_with_args(&fixture, &outlive_args(mode, shape, control));
    let hit_me = function_address(&mut d, &fixture, "hit_me");
    d.set_breakpoint(BreakpointLocation::Address(hit_me)).expect("breakpoint");
    run_until_forked(&mut d, control);
    d
}

/// Attach `session` to a fixture that has no children yet, set a breakpoint in `hit_me` and
/// run it until its children wait. Also returns the exception ports it had before.
fn attach_outlived(
    t: &TestContext,
    session: &mut Session,
    shape: &str,
    control: &ControlDir,
) -> (harness::Spawned, diagnostics::ExceptionPorts)
{
    let fixture = fixture!("forked_child");
    let target = t.spawn(&fixture, &outlive_args("outlive-gated", shape, control));
    let ports = diagnostics::exception_ports(target.pid()).expect("the program's ports");
    session.attach(target.pid()).expect("attach");
    let hit_me = function_address(session, &fixture, "hit_me");
    session
        .set_breakpoint(BreakpointLocation::Address(hit_me))
        .expect("breakpoint");
    control.release("fork");
    run_until_forked(session, control);
    (target, ports)
}

/// The children are as without a debugger: not suspended, and with the exception `ports` the
/// program had.
fn expect_no_debugger(control: &ControlDir, names: &[&str], ports: &diagnostics::ExceptionPorts, what: &str)
{
    for name in names {
        let pid = child_pid(control, name);
        let child = diagnostics::exception_ports(pid).expect("the child's ports");
        assert_eq!(&child, ports, "{what}: {name}");
        let counts = diagnostics::process_suspend_counts(pid).expect("suspend counts");
        assert_eq!(counts.task.expect("task suspend count"), 0, "{what}: {name}");
    }
}

/// Let the children go on into `hit_me`: each gets past it and ends by itself.
fn expect_children_run_on(control: &ControlDir, names: &[&str], what: &str)
{
    control.release("go");
    let deadline = Instant::now() + STOP_TIMEOUT;
    for name in names {
        while !control.path().join(format!("ended-{name}")).exists() {
            assert!(Instant::now() < deadline, "{what}: {name} did not get past the breakpoint");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The debugged program exits while its children run (the first case of #1470).
#[test]
fn children_run_on_after_the_program_has_exited()
{
    harness::run(|t| {
        for (shape, names) in SHAPES {
            let control = ControlDir::new();
            let mut d = launch_outlived(t, "outlive", shape, &control);
            control.release("exit");
            assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 });
            expect_children_run_on(&control, names, shape);
        }
    });
}

/// `kill` ends the program, not its children.
#[test]
fn children_run_on_after_a_kill()
{
    harness::run(|t| {
        for (shape, names) in SHAPES {
            let control = ControlDir::new();
            let mut d = launch_outlived(t, "outlive", shape, &control);
            d.kill().expect("kill");
            expect_children_run_on(&control, names, shape);
        }
    });
}

/// A detach, and dropping the session of an attached program, let the children go as well.
#[test]
fn children_run_on_after_a_detach()
{
    harness::run(|t| {
        for (shape, names) in SHAPES {
            for detach in [true, false] {
                let what = format!("{shape}, detach: {detach}");
                let control = ControlDir::new();
                let mut session = t.session();
                let (mut target, ports) = attach_outlived(t, &mut session, shape, &control);
                if detach {
                    session.interrupt().expect("interrupt");
                    assert!(matches!(next_stop(&mut session), StopEvent::Interrupted { .. }));
                    session.detach().expect("detach");
                }
                drop(session);

                expect_no_debugger(&control, names, &ports, &what);
                expect_children_run_on(&control, names, &what);
                assert_eq!(target.try_wait().expect("status"), None, "{what}: the program ended");
                control.release("exit");
            }
        }
    });
}

/// A session that cannot remove its traps on drop keeps the program stopped until the debugger
/// exits, which can be at any moment. The children are let go at once.
#[test]
fn children_run_on_while_the_program_is_held()
{
    harness::run(|t| {
        let control = ControlDir::new();
        let backend = MacOSBackend::new().expect("backend");
        let fail_write = backend.memory_write_fault_injector();
        let mut session = ferros_macos::session_with(backend);
        let (target, ports) = attach_outlived(t, &mut session, "family", &control);
        session.interrupt().expect("interrupt");
        assert!(matches!(next_stop(&mut session), StopEvent::Interrupted { .. }));
        fail_write();
        drop(session);
        let counts = diagnostics::process_suspend_counts(target.pid()).expect("suspend counts");
        assert!(counts.task.expect("task suspend count") > 0, "the program is not held");
        expect_no_debugger(&control, SHAPES[0].1, &ports, "held");
        expect_children_run_on(&control, SHAPES[0].1, "held");
    });
}

/// The pid that the child `name` wrote.
fn child_pid(control: &ControlDir, name: &str) -> ProcessId
{
    ProcessId::new(control.read(&format!("started-{name}")).parse().expect("a pid"))
}

/// Another debugger has attached to a child that was let go. The end of the session neither
/// suspends that child nor takes the other debugger's breakpoint out of it.
#[test]
fn a_released_child_of_another_debugger_is_left_alone()
{
    harness::run(|t| {
        let fixture = fixture!("forked_child");
        for running in [false, true] {
            let what = format!("running: {running}");
            let control = ControlDir::new();
            let mut d = launch_outlived(t, "outlive", "visited", &control);
            let pid = child_pid(&control, "child-0");
            let mut other = t.session();
            other.attach(pid).expect("attach to the child");
            let hit_me = function_address(&mut other, &fixture, "hit_me");
            other.set_breakpoint(BreakpointLocation::Address(hit_me)).expect("breakpoint");
            if running {
                other.resume().expect("resume the child");
            }

            control.release("exit");
            assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 });
            let trap = diagnostics::raw_memory(pid, hit_me, Arm64::TRAP_INSTRUCTION.len()).expect("the child's memory");
            assert_eq!(
                trap,
                Arm64::TRAP_INSTRUCTION,
                "{what}: the other debugger's breakpoint is gone"
            );

            control.release("go");
            if !running {
                other.resume().expect("resume the child");
            }
            let stop = next_stop(&mut other);
            assert!(matches!(stop, StopEvent::Breakpoint { .. }), "{what}: got {stop:?}");
            other.resume().expect("resume from the breakpoint");
            assert_eq!(next_stop(&mut other), StopEvent::Exited { code: 0 }, "{what}");
        }
    });
}

/// The same for a child that never reached a breakpoint: whose the traps in it are cannot be
/// told, so it keeps those it was forked with. That is a documented limit.
#[test]
fn a_child_another_debugger_took_first_is_not_written_to()
{
    harness::run(|t| {
        let fixture = fixture!("forked_child");
        let control = ControlDir::new();
        let mut d = launch_outlived(t, "outlive", "family", &control);
        let pid = child_pid(&control, "child-0");
        let mut other = t.session();
        other.attach(pid).expect("attach to the child");
        let hit_me = function_address(&mut other, &fixture, "hit_me");

        control.release("exit");
        assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 });
        let trap = diagnostics::raw_memory(pid, hit_me, Arm64::TRAP_INSTRUCTION.len()).expect("the child's memory");
        assert_eq!(trap, Arm64::TRAP_INSTRUCTION);
        other.kill().expect("kill the child");
        expect_children_run_on(&control, &["child-1", "grandchild"], "the others");
    });
}

/// Looking for children can take seconds. A detached program runs on before that, so it is not
/// left stopped if ferros is ended meanwhile; one to be left suspended stays so.
#[test]
fn a_detached_program_runs_on_before_its_children_are_looked_for()
{
    harness::run(|t| {
        for mode in [DetachMode::Resume, DetachMode::LeaveSuspended] {
            let control = ControlDir::new();
            let backend = MacOSBackend::new().expect("backend");
            let paused = backend.pause_next_child_search();
            let mut session = ferros_macos::session_with(backend);
            let (mut target, _) = attach_outlived(t, &mut session, "family", &control);
            session.interrupt().expect("interrupt");
            assert!(matches!(next_stop(&mut session), StopEvent::Interrupted { .. }));
            let detach = std::thread::spawn(move || session.detach_with(mode));

            let go_on = paused.recv_timeout(STOP_TIMEOUT).expect("the detach looks for children");
            control.release("exit");
            if mode == DetachMode::Resume {
                let deadline = Instant::now() + Duration::from_secs(4);
                while target.try_wait().expect("status").is_none() {
                    assert!(Instant::now() < deadline, "the program does not run yet");
                    std::thread::sleep(Duration::from_millis(5));
                }
            } else {
                let state = harness::process_state(target.pid().raw());
                assert!(state.starts_with('T'), "state {state}");
            }
            drop(go_on);
            detach.join().expect("the detaching thread").expect("detach");
            if mode == DetachMode::LeaveSuspended {
                let state = harness::process_state(target.pid().raw());
                assert!(state.starts_with('T'), "after the search: state {state}");
            }
            expect_children_run_on(&control, SHAPES[0].1, "detached");
        }
    });
}

/// The program replaces itself while its children, copies of the old program, still run. The
/// session goes on with the new one.
#[test]
fn children_of_the_old_program_run_on_after_an_exec()
{
    harness::run(|t| {
        for (shape, names) in SHAPES {
            let control = ControlDir::new();
            let mut d = launch_outlived(t, "outlive-exec", shape, &control);
            control.release("exit");
            let stop = next_stop(&mut d);
            assert!(matches!(stop, StopEvent::Exec { .. }), "got {stop:?}");
            expect_children_run_on(&control, names, shape);
            d.resume().expect("resume");
            assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 7 });
        }
    });
}

/// The session ends while the program forks one child after the other. A child it was just
/// making is let go as well.
#[test]
fn children_forked_while_the_session_ends_run_on()
{
    harness::run(|t| {
        for kill in [true, false] {
            let control = ControlDir::new();
            let mut d = launch_outlived(t, "outlive", "storm", &control);
            let count = |name: &str| std::fs::metadata(control.path().join(name)).map_or(0, |file| file.len());
            let deadline = Instant::now() + STOP_TIMEOUT;
            while count("started") < 10 {
                assert!(Instant::now() < deadline, "the program does not fork");
                std::thread::sleep(Duration::from_millis(1));
            }
            if kill {
                d.kill().expect("kill");
            } else {
                control.release("exit");
                assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 0 });
            }
            control.release("go");
            while !harness::tagged_pids(d.tag()).is_empty() {
                assert!(Instant::now() < deadline, "the children do not end");
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(count("ended"), count("started"), "kill: {kill}: children were lost");
        }
    });
}
