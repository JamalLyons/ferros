//! The debugged process replaces its program (issue #1394).
//!
//! `exec` keeps the pid and gives the process a new task. The stop is reported once, before
//! the new program's first instruction, and everything known about the old program is gone.
//! The issue's acceptance test, `lifecycle::exec_keeps_the_program_alive`, runs `with_every_kind_of_old_site`.

use std::path::Path;

use ferros_core::{BreakpointLocation, Session, SessionState, StopEvent, ThreadId, WatchAccess};
use ferros_tests::control::ControlDir;
use ferros_tests::harness::{self, Debuggee};
use ferros_tests::host_policy::host_enforces_debugging_restrictions;
use ferros_tests::symbols::function_address;
use ferros_tests::{Fixture, fixture};

use super::TIMEOUT;

const SIGTRAP: i32 = 5;

fn next_stop(session: &mut Session) -> StopEvent
{
    session
        .wait(Some(TIMEOUT))
        .expect("wait")
        .unwrap_or_else(|| panic!("no stop within {TIMEOUT:?}"))
}

/// `location` as `file:line` of `marker` in `fixture`.
fn at_marker(fixture: &Fixture, marker: &str) -> BreakpointLocation
{
    BreakpointLocation::Line {
        file: fixture.source_path().display().to_string(),
        line: fixture.marker_line(marker),
    }
}

fn path(fixture: &Fixture) -> &str
{
    fixture.path().to_str().expect("a UTF-8 path")
}

/// `/bin/sh`, or the shell it replaces itself with.
fn is_system_shell(program: &Path) -> bool
{
    program.parent() == Some(Path::new("/bin"))
}

/// Resume to the `exec` stop, which must name `program`, and return the new thread.
fn resume_to_exec(session: &mut Session, program: &Fixture) -> ThreadId
{
    let pid = session.pid();
    session.resume().expect("resume");
    match next_stop(session) {
        StopEvent::Exec {
            thread,
            program: Some(named),
        } if named == program.path() => {
            assert_eq!(session.pid(), pid, "exec keeps the pid");
            assert_eq!(session.threads().expect("threads"), [thread]);
            thread
        }
        other => panic!("expected the exec of {}, got {other:?}", program.name()),
    }
}

fn run_to_exit(d: &mut Debuggee, code: i32)
{
    d.resume().expect("resume");
    assert_eq!(next_stop(d), StopEvent::Exited { code }, "stdout: {}", d.stdout());
}

/// Every kind of old site is armed when the program goes: none is written to the new one,
/// which ends with its own status.
pub(super) fn with_every_kind_of_old_site()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("exit_code");
        let mut d = t.launch_with_args(&fixture, &["exec", path(&program)]);
        d.set_break_on_panic(true).expect("catch panic");
        let old = function_address(&mut d, &fixture, "old_program");
        d.set_breakpoint(BreakpointLocation::Address(old))
            .expect("address breakpoint");
        d.set_hardware_breakpoint(at_marker(&fixture, "in_tick"), None)
            .expect("hardware breakpoint");
        // One more keeps the image-load trap armed: it never resolves.
        let nowhere = d
            .set_breakpoint(BreakpointLocation::Function("no_such_function".into()))
            .expect("pending breakpoint");
        d.run_to_marker(&fixture, "call_exec");

        resume_to_exec(&mut d, &program);
        assert!(
            d.breakpoints()
                .iter()
                .all(|breakpoint| breakpoint.pending.is_some() && breakpoint.sites.is_empty()),
            "a site of the old program was kept: {:?}",
            d.breakpoints()
        );
        assert!(d.breakpoint(nowhere).is_some());
        run_to_exit(&mut d, 7);
        assert_eq!(d.state(), SessionState::Exited);
        assert!(d.wait_for_stdout("before exec", TIMEOUT), "stdout: {}", d.stdout());
    });
}

/// File and function breakpoints of the new program, set while the old one ran, stop there.
/// So does a hardware breakpoint: the debug registers are programmed again.
#[test]
fn breakpoints_resolve_again_in_the_new_program()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("loop_counter");
        let mut d = t.launch_with_args(&fixture, &["exec", path(&program), "3"]);
        // `main` is in both programs.
        let main = d
            .set_breakpoint(BreakpointLocation::Function("main".into()))
            .expect("main breakpoint");
        d.resume().expect("resume");
        assert!(matches!(next_stop(&mut d), StopEvent::Breakpoint { .. }));
        let old_main = d.breakpoint(main).expect("main").sites[0].address;

        resume_to_exec(&mut d, &program);
        let sites = d.breakpoint(main).expect("main").sites.clone();
        assert_eq!(sites.len(), 1, "main resolves in the new program");
        assert_ne!(sites[0].address, old_main);
        let images = d.images().expect("images");
        assert_eq!(images[0].path, program.path(), "the old images are gone");

        let thread = d.selected_thread().expect("a selected thread");
        d.resume().expect("resume");
        let stop = next_stop(&mut d);
        assert!(
            matches!(stop, StopEvent::Breakpoint { thread: at, pc } if at == thread && pc == sites[0].address),
            "got {stop:?}"
        );
        assert_eq!(d.breakpoint_hit().expect("a hit").id, main);
        assert_eq!(d.breakpoint(main).expect("main").hit_count, 2);
        assert!(d.stack_trace(8).expect("stack").len() > 1);
    });
}

/// Debug registers do not cross an `exec`; a hardware breakpoint and a watchpoint work in the
/// new program.
#[test]
fn hardware_breakpoints_and_watchpoints_work_in_the_new_program()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("hello");
        let args = vec!["exec", path(&fixture), "exec", path(&program)];
        let mut d = t.launch_with_args(&fixture, &args);
        d.set_hardware_breakpoint(at_marker(&fixture, "call_exec"), None)
            .expect("hardware breakpoint");
        // Twice in the same file: the program replaces itself with itself first.
        for next in [&fixture, &program] {
            d.resume().expect("resume");
            let stop = next_stop(&mut d);
            assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
            let variables = d.selected_frame_variables().expect("variables");
            let args = variables.iter().find(|variable| variable.name == "args").expect("args");
            d.set_watchpoint(
                args,
                &ferros_core::values::Path::parse("args.length").expect("path"),
                WatchAccess::Write,
            )
            .expect("watchpoint");
            resume_to_exec(&mut d, next);
            assert!(d.watchpoints().is_empty(), "a watchpoint of the old program was kept");
        }
        run_to_exit(&mut d, 0);
        assert!(
            d.wait_for_stdout("hello from ferros fixture", TIMEOUT),
            "stdout: {}",
            d.stdout()
        );
    });
}

/// `exec` of a path that does not exist returns to the old program, which changes nothing.
#[test]
fn a_failed_exec_keeps_the_old_breakpoints()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        for how in ["exec", "setexec"] {
            let mut d = t.launch_with_args(&fixture, &[how, "/no/such/program"]);
            d.run_to_marker(&fixture, "old_program");
            assert!(d.wait_for_stdout("exec failed", TIMEOUT), "stdout: {}", d.stdout());
            run_to_exit(&mut d, 3);
        }
    });
}

/// `posix_spawn` with `POSIX_SPAWN_SETEXEC` replaces the program just the same.
#[test]
fn a_spawn_that_replaces_the_program_is_an_exec()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("exit_code");
        let mut d = t.launch_with_args(&fixture, &["setexec", path(&program)]);
        resume_to_exec(&mut d, &program);
        run_to_exit(&mut d, 7);
    });
}

/// A step over the line that replaces the program ends at the new program, and its trap on the
/// line after is not put into it.
#[test]
fn stepping_over_an_exec_stops_in_the_new_program()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("exit_code");
        let mut d = t.launch_with_args(&fixture, &["exec", path(&program)]);
        d.run_to_marker(&fixture, "call_exec");
        d.step_over().expect("next");
        let stop = next_stop(&mut d);
        assert!(matches!(stop, StopEvent::Exec { .. }), "got {stop:?}");
        d.step_over().expect("next in the new program");
        let stop = next_stop(&mut d);
        assert!(matches!(stop, StopEvent::SingleStep { .. }), "got {stop:?}");
        run_to_exit(&mut d, 7);
    });
}

/// Any thread can replace the program. The others end with it, also while they keep hitting a
/// breakpoint whose condition never holds.
#[test]
fn an_exec_from_another_thread_ends_the_busy_ones()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("exit_code");
        let mut d = t.launch_with_args(&fixture, &["thread", path(&program)]);
        d.set_breakpoint_with_condition(
            at_marker(&fixture, "in_tick"),
            Some(ferros_core::HitCondition::Equal(u64::MAX)),
        )
        .expect("breakpoint");
        resume_to_exec(&mut d, &program);
        run_to_exit(&mut d, 7);
    });
}

/// macOS takes the debugger's exception port away from a program it protects, and then ends it
/// with the `SIGTRAP` of the `exec`. The end says so. A host without debugging restrictions
/// leaves the port, and the program is followed like any other.
#[test]
fn a_protected_program_ends_with_an_explanation()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let mut d = t.launch_with_args(&fixture, &["exec", "/usr/bin/true"]);
        d.set_breakpoint(at_marker(&fixture, "old_program")).expect("breakpoint");
        d.resume().expect("resume");
        let stop = next_stop(&mut d);
        if !host_enforces_debugging_restrictions() {
            assert!(
                matches!(&stop, StopEvent::Exec { program: Some(named), .. } if named == Path::new("/usr/bin/true")),
                "got {stop:?}"
            );
            run_to_exit(&mut d, 0);
            return;
        }
        match stop {
            StopEvent::Killed {
                signal: SIGTRAP,
                detail: Some(why),
            } => assert!(why.contains("/usr/bin/true") && why.contains("macOS"), "{why}"),
            other => panic!("expected an explained end, got {other:?}"),
        }
        assert_eq!(d.state(), SessionState::Exited);
    });
}

/// An attached process can replace its program too, and is let go from the new one: by a
/// detach at the stop, or by dropping the session before the stop is taken.
#[test]
fn an_attached_program_runs_on_after_an_exec()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("exit_code");
        for take_the_stop in [true, false] {
            let control = ControlDir::new();
            let gate = control.path().join("gate");
            let mut process = t.spawn(&fixture, &["gated", gate.to_str().expect("a UTF-8 path"), path(&program)]);
            let mut session = t.session();
            session.attach(process.pid()).expect("attach");
            session
                .set_breakpoint(at_marker(&fixture, "old_program"))
                .expect("breakpoint");
            session
                .set_breakpoint(at_marker(&program, "before_exit"))
                .expect("breakpoint");
            session.resume().expect("resume");
            control.release("gate");
            if take_the_stop {
                let stop = next_stop(&mut session);
                assert!(matches!(stop, StopEvent::Exec { .. }), "got {stop:?}");
                session.detach().expect("detach");
            } else {
                // Long enough for the exec to have happened, unseen by the session.
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            drop(session);
            let deadline = std::time::Instant::now() + TIMEOUT;
            let status = loop {
                if let Some(status) = process.try_wait().expect("wait for the process") {
                    break status;
                }
                assert!(std::time::Instant::now() < deadline, "the new program did not run on");
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            assert_eq!(status.code(), Some(7), "take_the_stop = {take_the_stop}: {status:?}");
        }
    });
}

/// `kill` at the stop, and dropping a launched session there, end the process.
#[test]
fn a_program_is_killed_at_its_exec()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("exit_code");
        for kill in [true, false] {
            let mut d = t.launch_with_args(&fixture, &["exec", path(&program)]);
            let pid = d.pid().raw();
            resume_to_exec(&mut d, &program);
            if kill {
                assert_eq!(d.kill().expect("kill"), StopEvent::killed(super::SIGKILL));
            }
            drop(d);
            super::assert_reaped(pid);
        }
    });
}

/// Interrupts and signals at any moment of a chain of `exec`s: each new program is reported
/// once, and the last one ends with its own status.
#[test]
fn interrupts_and_signals_around_an_exec_lose_nothing()
{
    const EXECS: usize = 6;

    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("exit_code");
        let mut args = Vec::new();
        for _ in 1..EXECS {
            args.extend(["exec", path(&fixture)]);
        }
        args.extend(["thread", path(&program)]);
        let mut d = t.launch_with_args(&fixture, &args);
        d.set_breakpoint(at_marker(&fixture, "old_program")).expect("breakpoint");
        let pid = d.pid().raw();
        let (mut execs, mut round) = (0, 0_u64);
        loop {
            d.resume().expect("resume");
            // From inside the kernel's exec to well after the new program's start.
            std::thread::sleep(std::time::Duration::from_micros(round * 397 % 6000));
            if round.is_multiple_of(2) {
                d.interrupt().expect("interrupt");
            } else {
                // The process may have ended.
                let _ = std::process::Command::new("/bin/kill")
                    .args(["-INT", &pid.to_string()])
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            round += 1;
            match next_stop(&mut d) {
                StopEvent::Exec { .. } => execs += 1,
                StopEvent::Interrupted { .. } | StopEvent::Signal { signal: 2, .. } => {}
                StopEvent::Exited { code } => {
                    assert_eq!(code, 7, "stdout: {}", d.stdout());
                    break;
                }
                other => panic!("unexpected {other:?} after {execs} execs"),
            }
        }
        assert_eq!(execs, EXECS);
    });
}

/// With `SIGTRAP` blocked the kernel announces no new program. It is found all the same, and
/// its breakpoints are set while it runs: also after two `exec`s in a row, and behind a
/// protected program, which took the exception port away (or, on a host without debugging
/// restrictions, was followed itself).
#[test]
fn a_program_with_signals_blocked_is_found_after_its_exec()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("loop_counter");
        let counts = [path(&program), "100000"];
        let through_shell = format!("sleep 0.1; exec {} 100000", path(&program));
        let shells_are_followed = !host_enforces_debugging_restrictions();
        let chains = vec![
            counts.to_vec(),
            [&[path(&fixture), "blocked"][..], &counts].concat(),
            vec!["/bin/sh", "-c", &through_shell],
        ];
        for chain in chains {
            let args = [&["blocked"][..], &chain].concat();
            let mut d = t.launch_with_args(&fixture, &args);
            let tick = d.set_breakpoint(at_marker(&program, "tick_body")).expect("breakpoint");
            d.resume().expect("resume");
            loop {
                match next_stop(&mut d) {
                    StopEvent::Exec {
                        program: Some(named), ..
                    } if named == program.path() => break,
                    // The first of two in a row may be seen on its own.
                    StopEvent::Exec {
                        program: Some(named), ..
                    } if named == fixture.path() || (shells_are_followed && is_system_shell(&named)) => {
                        d.resume().expect("resume");
                    }
                    other => panic!("{chain:?}: got {other:?}"),
                }
            }
            for _ in 0..2 {
                d.resume().expect("resume");
                let stop = next_stop(&mut d);
                assert!(matches!(stop, StopEvent::Breakpoint { .. }), "{chain:?}: got {stop:?}");
            }
            d.delete_breakpoint(tick).expect("delete");
            d.resume().expect("resume");
            d.interrupt().expect("interrupt");
            let stop = next_stop(&mut d);
            assert!(matches!(stop, StopEvent::Interrupted { .. }), "{chain:?}: got {stop:?}");
        }
    });
}

/// A new program found late may have installed an exception handler by then. It keeps it.
#[test]
fn a_program_found_after_its_exec_keeps_its_own_exception_handler()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let program = fixture!("forked_child");
        let mut d = t.launch_with_args(&fixture, &["blocked", path(&program), "own-handler"]);
        resume_to_exec(&mut d, &program);
        run_to_exit(&mut d, 0);
        assert!(d.wait_for_stdout("own handler kept: true", TIMEOUT), "stdout: {}", d.stdout());
    });
}

/// A protected program with `SIGTRAP` blocked is not ended by macOS. It runs on out of reach:
/// an interrupt says so instead of waiting, and its own status is reported. On a host without
/// debugging restrictions it is followed, and ends with the same status.
#[test]
fn a_protected_program_with_signals_blocked_runs_on()
{
    harness::run(|t| {
        let fixture = fixture!("exec_program");
        let args = vec!["blocked", "/bin/sh", "-c", "echo after exec; sleep 0.5; exit 7"];
        let mut d = t.launch_with_args(&fixture, &args);
        d.resume().expect("resume");
        if !host_enforces_debugging_restrictions() {
            let mut execs = 0;
            loop {
                match next_stop(&mut d) {
                    StopEvent::Exec {
                        program: Some(named), ..
                    } if is_system_shell(&named) => execs += 1,
                    StopEvent::Exited { code: 7 } => break,
                    other => panic!("got {other:?} after {execs} execs"),
                }
                d.resume().expect("resume");
            }
            assert!(execs > 0, "the shell was not followed");
            assert!(d.wait_for_stdout("after exec", TIMEOUT), "stdout: {}", d.stdout());
            return;
        }
        assert!(d.wait_for_stdout("after exec", TIMEOUT), "stdout: {}", d.stdout());
        let error = d.interrupt().expect_err("nothing can stop it").to_string();
        // `/bin/sh` replaces itself with the shell the system uses.
        assert!(error.contains("macOS protects"), "{error}");
        assert_eq!(next_stop(&mut d), StopEvent::Exited { code: 7 });
    });
}
