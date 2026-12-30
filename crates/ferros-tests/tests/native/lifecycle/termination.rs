//! Lifecycle tests: `termination`. `SIGTERM`, `SIGHUP` or a closed terminal ends ferros, in
//! every front end without a terminal UI: an attached program is detached and runs on with no
//! trap left in it, and a launched one is killed (issue #1389). The terminal UI's own tests
//! are in `tui/restore.rs` and `tui/launcher.rs`, and `ferros-mcp`'s in `mcp.rs`.
//!
//! The program waits at `loop_counter`'s exit gate, then passes the breakpoint's line
//! [`PASSES`] times and exits with 0. A trap left behind would end it with `SIGTRAP`.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitStatus;
use std::time::{Duration, Instant};

use ferros_core::ProcessId;
use ferros_macos::diagnostics;
use ferros_tests::control::ControlDir;
use ferros_tests::dap_client::DapClient;
use ferros_tests::harness::{self, Spawned, TestContext};
use ferros_tests::transcript::{self, JsonSession, PROMPT};
use ferros_tests::tui_screen::{self, TuiScreen};
use ferros_tests::{Fixture, fixture};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde_json::{Value, json};

use super::{TIMEOUT, process_state, signal};

/// How often the program passes the breakpoint once its gate is open.
const PASSES: &str = "5";

/// The signals that end ferros, as `kill` options, and the exit status each leads to.
const SIGNALS: [(&str, i32); 2] = [("-TERM", 143), ("-HUP", 129)];

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrontEnd
{
    Repl,
    JsonLines,
    JsonRpc,
    Dap,
}

/// A running `ferros`, driven over pipes that stay open until it has exited.
enum Ferros
{
    Lines(FrontEnd, JsonSession),
    Dap(DapClient),
}

impl Ferros
{
    /// Attach to `pid`, set a breakpoint on `tick_body` and let the program run.
    fn attach(t: &TestContext, front_end: FrontEnd, pid: u32, fixture: &Fixture) -> Self
    {
        let leading: &[&str] = match front_end {
            FrontEnd::Repl => &["attach", "--no-tui"],
            FrontEnd::JsonLines => &["attach", "--json"],
            FrontEnd::JsonRpc => &["rpc", "attach"],
            FrontEnd::Dap => return Self::start_dap("attach", json!({ "pid": pid }), fixture),
        };
        Self::Lines(front_end, JsonSession::attach(t.tag(), leading, pid)).break_and_continue(fixture)
    }

    /// Launch `fixture` with `args`, set a breakpoint on `tick_body` and let it run.
    fn launch(t: &TestContext, tag: &str, front_end: FrontEnd, fixture: &Fixture, args: &[&str]) -> Self
    {
        let mut args = args.to_vec();
        args.push(tag);
        let leading: &[&str] = match front_end {
            FrontEnd::Repl => &["launch", "--no-tui"],
            FrontEnd::JsonLines => &["launch", "--json"],
            FrontEnd::JsonRpc => &["rpc", "launch"],
            FrontEnd::Dap => {
                return Self::start_dap("launch", json!({ "program": fixture.path(), "args": args }), fixture);
            }
        };
        Self::Lines(front_end, JsonSession::launch(t.tag(), fixture, leading, &args)).break_and_continue(fixture)
    }

    fn start_dap(command: &str, arguments: Value, fixture: &Fixture) -> Self
    {
        let mut dap = DapClient::start();
        dap.request("initialize", json!({"adapterID": "ferros"}));
        let started = dap.request(command, arguments);
        assert_eq!(started["success"], true, "{started}");
        let breakpoints = dap.request(
            "setBreakpoints",
            json!({"source": {"path": fixture.source_path()}, "breakpoints": [{"line": fixture.marker_line("tick_body")}]}),
        );
        assert_eq!(breakpoints["body"]["breakpoints"][0]["verified"], true, "{breakpoints}");
        assert_eq!(dap.request("configurationDone", Value::Null)["success"], true);
        dap.wait_event("continued");
        Self::Dap(dap)
    }

    fn break_and_continue(mut self, fixture: &Fixture) -> Self
    {
        self.command("break", &breakpoint(fixture));
        self.command("continue", "");
        self
    }

    /// Send `command` without waiting for its answer.
    fn command(&mut self, command: &str, args: &str)
    {
        let Self::Lines(front_end, session) = self else {
            panic!("no command lines over DAP")
        };
        let line = match front_end {
            FrontEnd::Repl => format!("{command} {args}"),
            FrontEnd::JsonLines => json!({"version": 1, "id": 1, "command": command, "args": args}).to_string(),
            FrontEnd::JsonRpc | FrontEnd::Dap => {
                json!({"jsonrpc": "2.0", "id": 1, "method": command, "params": {"args": args}}).to_string()
            }
        };
        session.send(&line);
    }

    /// Wait until ferros has reported the stop at the breakpoint.
    fn wait_stopped(&mut self)
    {
        match self {
            Self::Dap(dap) => {
                let stopped = dap.wait_event("stopped");
                assert_eq!(stopped["body"]["reason"], "breakpoint", "{stopped}");
            }
            Self::Lines(FrontEnd::Repl, session) => while !session.next_line().contains("stopped: breakpoint 1 at ") {},
            Self::Lines(_, session) => {
                // The event, not the word in an answer: only a stop names its reason.
                while !session.next_line().contains(r#""reason":"breakpoint""#) {}
            }
        }
    }

    fn pid(&self) -> u32
    {
        match self {
            Self::Lines(_, session) => session.pid(),
            Self::Dap(dap) => dap.pid(),
        }
    }

    /// Wait for ferros to exit by itself. It reports no error on the way out: the signal is
    /// not a failure of the command it cut short.
    fn wait_exit(self) -> ExitStatus
    {
        let (status, output) = match self {
            Self::Lines(_, session) => {
                let before = session.stderr();
                let (status, rest) = session.wait_exit();
                (status, format!("{before}\n{}", rest.join("\n")))
            }
            Self::Dap(mut dap) => (dap.wait_exit(), dap.stderr()),
        };
        assert!(!output.contains("error"), "ferros reported an error: {output}");
        status
    }
}

/// The breakpoint every session sets, as `break` takes it.
pub(crate) fn breakpoint(fixture: &Fixture) -> String
{
    format!("{}.rs:{}", fixture.name(), fixture.marker_line("tick_body"))
}

/// `loop_counter`, waiting for its exit gate.
pub(crate) fn spawn_gated(t: &TestContext, fixture: &Fixture) -> (Spawned, PathBuf)
{
    let (_, gate) = t.scratch_file("ferros-termination", ".gate");
    let target = t.spawn(fixture, &[PASSES, "--exit-gate", gate.to_str().expect("UTF-8 gate path")]);
    (target, gate)
}

/// Wait until the attached program runs: its task is no longer suspended.
pub(crate) fn wait_running(pid: ProcessId)
{
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let counts = diagnostics::process_suspend_counts(pid).expect("suspend counts");
        let threads = counts.threads.expect("threads");
        let threads_run = threads
            .iter()
            .all(|thread| thread.as_ref().is_ok_and(|thread| thread.suspend_count == 0));
        if counts.task.expect("task suspend count") == 0 && threads_run {
            return;
        }
        assert!(Instant::now() < deadline, "the program did not run");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The program outlived ferros: with its gate open it passes the breakpoint's line and exits
/// with 0.
pub(crate) fn assert_runs_to_its_end(target: &mut Spawned, gate: &PathBuf, what: &str)
{
    std::fs::write(gate, b"exit\n").expect("open exit gate");
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = target.try_wait().expect("check target status") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: the program did not run on (state {})",
            process_state(target.pid().raw())
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "{what}: the program ended with {status}");
}

/// Attach with `front_end`, then end ferros by each signal, with the program running and with
/// it stopped at the breakpoint.
fn attached_program_survives(front_end: FrontEnd)
{
    run(move |t| {
        let fixture = fixture!("loop_counter");
        for (name, code) in SIGNALS {
            for stopped in [false, true] {
                let what = format!("{front_end:?}, {name}, stopped: {stopped}");
                let (mut target, gate) = spawn_gated(t, &fixture);
                let mut ferros = Ferros::attach(t, front_end, target.pid().raw(), &fixture);
                // The gate opens only now: a program let go before the attach could end first.
                wait_for_continue(&mut ferros);
                if stopped {
                    std::fs::write(&gate, b"exit\n").expect("open exit gate");
                    ferros.wait_stopped();
                } else {
                    wait_running(target.pid());
                }

                signal(ferros.pid(), name);
                assert_eq!(ferros.wait_exit().code(), Some(code), "{what}");
                assert_runs_to_its_end(&mut target, &gate, &what);
            }
        }
    });
}

/// Wait until ferros took the `continue`: an attached program also runs before the attach.
fn wait_for_continue(ferros: &mut Ferros)
{
    match ferros {
        // Already seen: `start_dap` waits for the event.
        Ferros::Dap(_) => {}
        // The prompt loop echoes the line it is about to run.
        Ferros::Lines(FrontEnd::Repl, session) => while !session.next_line().contains("continue") {},
        Ferros::Lines(_, session) => while !session.next_line().contains("continued") {},
    }
}

#[test]
fn attached_program_survives_sigterm_and_sighup_in_the_repl()
{
    attached_program_survives(FrontEnd::Repl);
}

#[test]
fn attached_program_survives_sigterm_and_sighup_in_json_lines()
{
    attached_program_survives(FrontEnd::JsonLines);
}

#[test]
fn attached_program_survives_sigterm_and_sighup_in_rpc()
{
    attached_program_survives(FrontEnd::JsonRpc);
}

#[test]
fn attached_program_survives_sigterm_and_sighup_in_dap()
{
    attached_program_survives(FrontEnd::Dap);
}

#[test]
fn launched_program_is_killed_by_sigterm_and_sighup_in_every_front_end()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        for front_end in [FrontEnd::Repl, FrontEnd::JsonLines, FrontEnd::JsonRpc, FrontEnd::Dap] {
            for (name, code) in SIGNALS {
                let tag = t.tag();
                let mut ferros = Ferros::launch(t, tag.as_str(), front_end, &fixture, &["1000000"]);
                ferros.wait_stopped();
                assert!(!harness::tagged_pids(tag.as_str()).is_empty(), "the program is not running");

                signal(ferros.pid(), name);
                assert_eq!(ferros.wait_exit().code(), Some(code), "{front_end:?}, {name}");
                let left = harness::tagged_pids(tag.as_str());
                assert!(left.is_empty(), "{front_end:?}, {name}: {left:?} outlived ferros");
            }
        }
    });
}

/// Forked copies of the program with the breakpoint's trap run on when a signal ends ferros
/// (issue #1470): of an attached program one that has moved to the background, as daemons do;
/// of a launched one, which is killed, children in its own process group, which the kernel must
/// not send a `SIGHUP`.
#[test]
fn forked_children_survive_sigterm_and_sighup()
{
    run(|t| {
        let fixture = fixture!("forked_child");
        let location = format!("{}.rs:{}", fixture.name(), fixture.marker_line("in_hit_me"));
        for (name, code) in SIGNALS {
            for attach in [true, false] {
                let what = format!("{name}, attach: {attach}");
                let control = ControlDir::new();
                let directory = control.path().to_str().expect("a UTF-8 path");
                let (shape, child) = if attach { ("daemon", "daemon") } else { ("family", "child-0") };
                let args = ["outlive-gated", shape, directory];
                // Kept until the end, as the session is: dropping it ends the program's copies.
                let target = attach.then(|| t.spawn(&fixture, &args));
                let mut session = match &target {
                    Some(target) => JsonSession::attach(t.tag(), &["attach", "--json"], target.pid().raw()),
                    None => JsonSession::launch(t.tag(), &fixture, &["launch", "--json"], &args),
                };
                session.send(&json!({"version": 1, "id": 1, "command": "break", "args": location}).to_string());
                while !session.next_line().contains(r#""type":"breakpoint""#) {}
                session.send(&json!({"version": 1, "id": 2, "command": "continue", "args": ""}).to_string());
                while !session.next_line().contains("continued") {}
                control.release("fork");
                control.wait("forked");

                signal(session.pid(), name);
                let deadline = Instant::now() + TIMEOUT;
                while !process_state(session.pid()).starts_with('Z') {
                    assert!(Instant::now() < deadline, "{what}: ferros did not exit");
                    std::thread::sleep(Duration::from_millis(10));
                }
                control.release("go");
                while !control.path().join(format!("ended-{child}")).exists() {
                    assert!(Instant::now() < deadline, "{what}: the child did not get past the breakpoint");
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(session.wait_exit().0.code(), Some(code), "{what}");
            }
        }
    });
}

/// The signal arrives while the program keeps hitting a breakpoint whose condition is false:
/// whichever step of passing it is under way, the detach leaves neither a trap nor a stop.
/// The program passes the breakpoint until the gate opens, so the signal cannot come too late.
#[test]
fn attached_program_survives_sigterm_while_it_hits_a_conditional_breakpoint()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        for delay in [40, 55, 73, 90] {
            let (_, gate) = t.scratch_file("ferros-termination", ".gate");
            let mut target = t.spawn(&fixture, &[PASSES, "--tick-gate", gate.to_str().expect("UTF-8 gate path")]);
            let mut session = JsonSession::attach(t.tag(), &["attach", "--json"], target.pid().raw());
            let location = format!("{} if counter == 1000000", breakpoint(&fixture));
            session.send(&json!({"version": 1, "id": 1, "command": "break", "args": location}).to_string());
            while !session.next_line().contains(r#""type":"breakpoint""#) {}
            session.send(&json!({"version": 1, "id": 2, "command": "continue", "args": ""}).to_string());
            while !session.next_line().contains("continued") {}
            // The delays put the signal at different steps of a pass.
            std::thread::sleep(Duration::from_millis(delay));

            signal(session.pid(), "-TERM");
            assert_eq!(session.wait_exit().0.code(), Some(143), "after {delay} ms");
            assert_runs_to_its_end(&mut target, &gate, &format!("after {delay} ms"));
        }
    });
}

/// The signal arrives before, during or just after the attach. The delays are the test: each
/// starts a ferros of its own and ends it at another point of its start.
#[test]
fn attached_program_survives_sigterm_during_the_attach()
{
    run(|t| {
        let fixture = fixture!("loop_counter");
        for delay in (0..=70).step_by(10) {
            let (mut target, gate) = spawn_gated(t, &fixture);
            let session = JsonSession::attach(t.tag(), &["attach", "--json"], target.pid().raw());
            std::thread::sleep(Duration::from_millis(delay));

            signal(session.pid(), "-TERM");
            let (status, _) = session.wait_exit();
            assert!(!status.success(), "after {delay} ms: {status}");
            assert_runs_to_its_end(&mut target, &gate, &format!("after {delay} ms"));
        }
    });
}

/// `SIGTERM` at the prompt, where the line editor holds the terminal in raw mode: the shell
/// gets it back cooked, with echo.
#[test]
fn sigterm_at_the_prompt_restores_the_terminal()
{
    run(|t| {
        let tag = t.tag();
        let mut terminal = TuiScreen::launch_plain(&tag, &fixture!("loop_counter"), &["launch", "--no-tui"], &[]);
        terminal.wait_for(r"^\(ferros\)", tui_screen::TIMEOUT);
        let deadline = Instant::now() + TIMEOUT;
        while !terminal.terminal_modes_now().has("-icanon") {
            assert!(
                Instant::now() < deadline,
                "the prompt is not in raw mode\n{}",
                terminal.dump()
            );
        }

        signal(terminal.ferros_pid(), "-TERM");
        let status = terminal.wait_exit();
        assert_eq!(status.exit_code(), 143, "{}", terminal.dump());
        let modes = terminal.terminal_modes();
        for flag in ["icanon", "echo", "isig"] {
            assert!(modes.has(flag), "`{flag}` is off:\n{}", modes.text());
        }
    });
}

/// `ferros attach --no-tui` on a pseudo-terminal whose other end is then closed. With
/// `ignore_hangup`, ferros is started as `nohup` would, with `SIGHUP` ignored.
fn close_the_terminal(t: &TestContext, stopped: bool, ignore_hangup: bool) -> portable_pty::ExitStatus
{
    let fixture = fixture!("loop_counter");
    let (mut target, gate) = spawn_gated(t, &fixture);
    let pid = target.pid();
    let (_, log) = t.scratch_file("ferros-termination", ".log");
    let (_, history) = t.scratch_file("ferros-termination", ".history");

    let pair = native_pty_system().openpty(PtySize::default()).expect("open a pty");
    let mut command = CommandBuilder::new("/bin/sh");
    let trap = if ignore_hangup { "trap '' HUP; " } else { "" };
    command.args(["-c", &format!(r#"{trap}exec "$0" "$@""#)]);
    command.arg(transcript::ferros_bin());
    command.args(["attach", "--no-tui", &pid.raw().to_string()]);
    for (name, value) in transcript::isolation() {
        command.env(name, value);
    }
    command.env("FERROS_LOG_FILE", &log);
    command.env("FERROS_HISTORY", &history);
    command.env("TERM", "xterm-256color");
    let mut child = pair.slave.spawn_command(command).expect("spawn ferros on the pty");
    drop(pair.slave);
    // Read on this thread, not a helper: a blocked read would keep the terminal open.
    let mut reader = pair.master.try_clone_reader().expect("pty reader");
    let mut writer = pair.master.take_writer().expect("pty writer");
    let mut seen = String::new();
    let mut expect = |needle: &str| {
        let mut chunk = vec![0u8; 1024];
        while !seen.contains(needle) {
            let read = reader.read(&mut chunk).expect("read the pty");
            assert_ne!(read, 0, "the terminal ended before {needle:?}: {seen}");
            seen.push_str(&String::from_utf8_lossy(&chunk[..read]));
        }
        let end = seen.find(needle).expect("just found") + needle.len();
        seen.drain(..end);
    };
    expect(PROMPT);
    write!(writer, "break {}\r", breakpoint(&fixture)).expect("type break");
    expect("breakpoint 1 at ");
    expect(PROMPT);
    if stopped {
        std::fs::write(&gate, b"exit\n").expect("open exit gate");
    }
    write!(writer, "continue\r").expect("type continue");
    if stopped {
        expect("stopped: breakpoint 1 at ");
        expect(PROMPT);
    } else {
        // The line editor waits until its output is read before the command runs; turning
        // bracketed paste off is the last of it.
        expect("\x1b[?2004l");
        wait_running(pid);
    }

    drop((reader, writer, pair.master));
    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for ferros") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("ferros outlived its terminal (stopped: {stopped}, SIGHUP ignored: {ignore_hangup})");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_runs_to_its_end(&mut target, &gate, "closed terminal");
    status
}

#[test]
fn attached_program_survives_a_closed_terminal_in_the_repl()
{
    run(|t| {
        for stopped in [false, true] {
            let status = close_the_terminal(t, stopped, false);
            assert!(!status.success(), "stopped: {stopped}: ferros exited with {status:?}");
        }
    });
}

/// `nohup ferros ...` stays deaf to `SIGHUP`. At its prompt it still sees the terminal end,
/// and exits with the status of a failed read (1), not of the signal (129).
#[test]
fn an_ignored_sighup_stays_ignored()
{
    run(|t| assert_eq!(close_the_terminal(t, true, true).exit_code(), 1));
}
