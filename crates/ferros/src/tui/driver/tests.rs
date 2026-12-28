//! The driver thread over a scripted `MockBackend` controller (design doc test level T3).

use std::io::{self, Cursor};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use crossterm::event::Event;
use ferros_controller::{CaptureEndpoints, CapturedStream, ControllerEvent, Output, OutputStream, ResumeMode, StdioCapture};
use ferros_core::backend::StdioSpec;
use ferros_core::backend::mock::{MockBackend, MockCallKind, MockStop, arm64_registers};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::{Address, BackendError, LaunchSpec, ProcessId, ProcessOwnership, Session, StopEvent};
use ferros_protocol::payloads::QuitAction;

use super::{Driver, Next, coalesce};
use crate::repl::tests::{RemoveOnDrop, TEST_TERMINAL_SIGNALS, THREAD, dwarf_session};
use crate::repl::{Debugger, Target};
use crate::tui::msg::{Cmd, Msg, Update};

/// Long enough for any update on a loaded machine; a hang fails instead of blocking.
const TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn mock() -> MockBackend
{
    let mut registers = arm64_registers();
    registers.pc = Address::new(0x1_0000);
    MockBackend::new().with_pid(ProcessId::new(42)).with_thread(THREAD, registers)
}

/// Start `session` under a driver; returns it, the UI channel's sender (for input-derived
/// messages) and its receiver.
pub(super) fn drive(session: Session, capture: Option<Box<dyn StdioCapture>>) -> (Driver, Sender<Msg>, Receiver<Msg>)
{
    let (debugger, _) = Debugger::start(
        session,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        capture,
    )
    .expect("start");
    let (tx, rx) = mpsc::channel();
    let driver = Driver::spawn(debugger, tx.clone()).expect("spawn the driver");
    (driver, tx, rx)
}

pub(super) fn session(mock: &MockBackend) -> Session
{
    Session::new(Box::new(mock.clone()), MockObjectFormat::shared())
}

/// The next update from the driver.
pub(super) fn next(rx: &Receiver<Msg>) -> Update
{
    match rx.recv_timeout(TIMEOUT).expect("an update from the driver") {
        Msg::Engine(update) => update,
        other => panic!("expected an update, got {other:?}"),
    }
}

/// Every update up to and including the first that `done` accepts.
pub(super) fn until(rx: &Receiver<Msg>, done: impl Fn(&Update) -> bool) -> Vec<Update>
{
    let mut seen = Vec::new();
    loop {
        let update = next(rx);
        let last = done(&update);
        seen.push(update);
        if last {
            return seen;
        }
    }
}

pub(super) fn label(update: &Update) -> &'static str
{
    match update {
        Update::Running { .. } => "running",
        Update::Stopped(_) => "stopped",
        Update::Exited(_) => "exited",
        Update::Program(_) => "program",
        Update::Output(_) => "output",
        Update::OutputDropped { .. } => "output-dropped",
        Update::Log(_) => "log",
        Update::BreakpointChanged(_) => "breakpoint-changed",
        Update::Breakpoints(_) => "breakpoints",
        Update::Watchpoints(_) => "watchpoints",
        Update::BreakOnPanic(_) => "break-on-panic",
        Update::Frame { .. } => "frame",
        Update::Watches { .. } => "watches",
        Update::Stack { .. } => "stack",
        Update::ThreadFrames { .. } => "thread-frames",
        Update::Children { .. } => "children",
        Update::StaticChildren { .. } => "static-children",
        Update::ChildrenFailed { .. } => "children-failed",
        Update::Console(_) => "console",
        Update::Message(_) => "message",
        Update::Refused(_) => "refused",
        Update::Failed(_) => "failed",
        Update::Lost(_) => "lost",
        Update::Released(_) => "released",
        Update::CodeLines { .. } => "code lines",
        Update::Registers { .. } => "registers",
        Update::DebugInfoImages { .. } => "debug-info images",
        Update::Listing { .. } => "listing",
        Update::Memory { .. } => "memory",
        Update::Disassembly { .. } => "disassembly",
        Update::MemoryAddress { .. } => "memory-address",
        Update::AsyncTasks { .. } => "async-tasks",
        Update::TaskSelected { .. } => "task-selected",
        Update::AsyncFrame { .. } => "async-frame",
    }
}

#[test]
fn the_start_stop_is_sent_first_and_quit_releases_the_process()
{
    let mock = mock();
    let (driver, _tx, rx) = drive(session(&mock), None);
    let Update::Stopped(snapshot) = next(&rx) else {
        panic!("the first update is the start stop")
    };
    assert_eq!(snapshot.event, None);
    assert!(snapshot.status.at_entry);
    assert_eq!(snapshot.selected_thread, Some(THREAD));
    assert_eq!(snapshot.threads, vec![THREAD]);

    let quit = driver.quit().expect("release");
    assert_eq!(quit.action, QuitAction::Killed);
    let Update::Released(released) = next(&rx) else {
        panic!("the release is reported")
    };
    assert_eq!(released, quit);
}

/// A resume answers with `Running`; its stop becomes exactly one snapshot, with the
/// stop's details, the stack and the frame's values, read in the stop's generation.
#[test]
fn a_resume_then_a_stop_produces_one_snapshot()
{
    let (session, mock, _image) = dwarf_session();
    let (driver, _tx, rx) = drive(session, None);
    let Update::Stopped(start) = next(&rx) else {
        panic!("start stop")
    };

    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    }));
    assert!(driver.send(Cmd::Resume(ResumeMode::Continue)));
    let updates = until(&rx, |update| matches!(update, Update::Stopped(_)));
    assert_eq!(updates.iter().map(label).collect::<Vec<_>>(), ["running", "stopped"]);
    let Some(Update::Stopped(snapshot)) = updates.into_iter().last() else {
        unreachable!()
    };
    assert_eq!(
        snapshot.event,
        Some(StopEvent::Signal {
            thread: THREAD,
            signal: 30
        })
    );
    assert!(snapshot.stop_generation > start.stop_generation);
    assert_eq!(snapshot.stop_generation, snapshot.status.stop_generation);
    assert!(!snapshot.status.running);
    assert!(!snapshot.frames.is_empty(), "the stack is read");
    assert_eq!(snapshot.frames[0].pc, snapshot.details.pc.unwrap_or(snapshot.frames[0].pc));
    assert_eq!(snapshot.frames[0].thread, THREAD);
    let names: Vec<&str> = snapshot.nodes.iter().map(|node| node.name.as_str()).collect();
    assert_eq!(names, ["x"], "frame 0's values are read at top level");
    assert_eq!(snapshot.nodes[0].summary, "7");

    // Nothing else follows the stop.
    assert!(driver.send(Cmd::RunCommand("status".to_owned())));
    assert_eq!(label(&next(&rx)), "console");
    driver.quit().expect("release");
}

/// An expansion read before a resume carries the old stop's generation, so the state
/// layer can tell it from the next stop's reads and drop it.
#[test]
fn an_expansion_read_before_a_resume_carries_the_old_generation()
{
    let (session, mock, _image) = dwarf_session();
    let (driver, _tx, rx) = drive(session, None);
    let Update::Stopped(first) = next(&rx) else {
        panic!("start stop")
    };

    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    }));
    assert!(driver.send(Cmd::Expand {
        path: "x".to_owned(),
        start: 0,
        count: 200,
    }));
    assert!(driver.send(Cmd::Resume(ResumeMode::Continue)));
    let updates = until(&rx, |update| matches!(update, Update::Stopped(_)));
    assert_eq!(
        updates.iter().map(label).collect::<Vec<_>>(),
        ["children", "running", "stopped"]
    );
    let Update::Children {
        stop_generation,
        ref path,
        ..
    } = updates[0]
    else {
        unreachable!()
    };
    let Update::Stopped(ref second) = updates[2] else {
        unreachable!()
    };
    assert_eq!(path, "x");
    assert_eq!(stop_generation, first.stop_generation, "read in the stop it was asked in");
    assert_ne!(stop_generation, second.stop_generation, "stale once the next stop arrives");

    // The same expansion asked again is read in the new stop.
    assert!(driver.send(Cmd::Expand {
        path: "x".to_owned(),
        start: 0,
        count: 200,
    }));
    let Update::Children { stop_generation, .. } = next(&rx) else {
        panic!("children")
    };
    assert_eq!(stop_generation, second.stop_generation);
    driver.quit().expect("release");
}

/// While a step runs the controller refuses breakpoint edits; the driver answers at once
/// with a message instead of waiting for the step, and still serves the interrupt.
#[test]
fn an_edit_while_a_step_runs_is_rejected_with_a_message()
{
    let mock = mock();
    let (driver, _tx, rx) = drive(session(&mock), None);
    next(&rx);

    assert!(driver.send(Cmd::Resume(ResumeMode::StepInstruction(THREAD))));
    assert_eq!(label(&next(&rx)), "running");
    assert!(driver.send(Cmd::ToggleBreakpoint {
        file: PathBuf::from("src/main.rs"),
        line: 3,
    }));
    let Update::Message(message) = next(&rx) else {
        panic!("the edit is refused with a message")
    };
    assert_eq!(message, super::STEP_EDIT_REFUSED);
    for edit in [
        Cmd::SetBreakpointEnabled {
            id: 1.into(),
            enabled: false,
        },
        Cmd::DeleteBreakpoint(1.into()),
        Cmd::SetBreakOnPanic(true),
    ] {
        assert!(driver.send(edit.clone()));
        let Update::Message(message) = next(&rx) else {
            panic!("{edit:?} is refused with a message")
        };
        assert_eq!(message, super::STEP_EDIT_REFUSED, "{edit:?}");
    }

    assert!(driver.send(Cmd::Interrupt));
    let Update::Stopped(snapshot) = next(&rx) else {
        panic!("the interrupt stops the step")
    };
    assert!(
        matches!(snapshot.event, Some(StopEvent::Interrupted { .. })),
        "{:?}",
        snapshot.event
    );
    driver.quit().expect("release");
}

/// A toggle removes the breakpoint asked for at the line and answers with the new list;
/// a toggle that cannot add one there answers with why.
#[test]
fn a_toggle_while_stopped_removes_the_breakpoint_or_says_why_none_was_added()
{
    let mock = mock();
    let mut session = session(&mock);
    let location = ferros_core::BreakpointLocation::Line {
        file: "src/main.rs".to_owned(),
        line: 3,
    };
    session.set_breakpoint(location).expect("a pending breakpoint");
    let (driver, _tx, rx) = drive(session, None);
    let Update::Stopped(start) = next(&rx) else {
        panic!("start stop")
    };
    assert_eq!(start.breakpoints.len(), 1, "the snapshot lists the breakpoints");
    let toggle = || Cmd::ToggleBreakpoint {
        file: PathBuf::from("src/main.rs"),
        line: 3,
    };

    assert!(driver.send(toggle()));
    let update = next(&rx);
    let Update::Breakpoints(breakpoints) = update else {
        panic!("the new list: {update:?}")
    };
    assert!(breakpoints.is_empty(), "removed");
    let Update::Message(message) = next(&rx) else {
        panic!("the toggle is confirmed")
    };
    assert_eq!(message, "breakpoint 1 deleted");

    // The mock image has no line table: the preview says why nothing can be added.
    assert!(driver.send(toggle()));
    let Update::Message(message) = next(&rx) else {
        panic!("why none was added")
    };
    assert!(message.starts_with("no breakpoint at line 3: "), "{message}");

    // Neither has any line of the file code.
    assert!(driver.send(Cmd::CodeLines {
        file: "src/main.rs".to_owned(),
        start: 1,
        end: 3,
    }));
    let Update::CodeLines { lines, .. } = next(&rx) else {
        panic!("the code lines")
    };
    assert_eq!(lines, [(1, false), (2, false), (3, false)]);
    driver.quit().expect("release");
}

/// A toggle while the program runs has no preview: the edit is applied under the
/// controller's interrupt and confirmed on the message line, and the program keeps running.
#[test]
fn a_toggle_while_running_applies_the_edit_and_confirms_it()
{
    let (session, _mock, _image) = dwarf_session();
    let (driver, _tx, rx) = drive(session, None);
    next(&rx);
    assert!(driver.send(Cmd::Resume(ResumeMode::Continue)));
    assert_eq!(label(&next(&rx)), "running");

    let toggle = || Cmd::ToggleBreakpoint {
        file: PathBuf::from("src/main.rs"),
        line: 3,
    };
    assert!(driver.send(toggle()));
    let updates = until(&rx, |update| matches!(update, Update::Message(_)));
    let Some(Update::Message(message)) = updates.last() else {
        unreachable!()
    };
    // No image has the file: the breakpoint is kept pending, and says so.
    assert!(message.starts_with("breakpoint 1 pending: "), "{message}");
    let lists: Vec<_> = updates
        .iter()
        .filter_map(|update| match update {
            Update::Breakpoints(list) => Some(list),
            _ => None,
        })
        .collect();
    assert_eq!(lists.len(), 1, "{:?}", updates.iter().map(label).collect::<Vec<_>>());
    assert_eq!(lists[0].len(), 1);
    assert!(
        !updates.iter().any(|update| matches!(update, Update::Stopped(_))),
        "the edit's interrupt is not shown as a stop"
    );

    // Toggling again removes it.
    assert!(driver.send(toggle()));
    let updates = until(&rx, |update| matches!(update, Update::Message(_)));
    let Some(Update::Message(message)) = updates.last() else {
        unreachable!()
    };
    assert_eq!(message, "breakpoint 1 deleted");
    driver.quit().expect("release");
}

/// Disabling and deleting a breakpoint answer with the new list, a failed edit with why;
/// catch panic
/// answers with its new state, which the next snapshot also carries.
#[test]
fn breakpoint_edits_answer_with_the_list_and_catch_panic_with_its_state()
{
    let mock = mock();
    let mut session = session(&mock);
    let location = ferros_core::BreakpointLocation::Line {
        file: "src/main.rs".to_owned(),
        line: 3,
    };
    let id = session.set_breakpoint(location).expect("a pending breakpoint");
    let (driver, _tx, rx) = drive(session, None);
    let Update::Stopped(start) = next(&rx) else {
        panic!("start stop")
    };
    assert!(!start.break_on_panic, "catch panic starts off");

    assert!(driver.send(Cmd::SetBreakpointEnabled { id, enabled: false }));
    let Update::Breakpoints(breakpoints) = next(&rx) else {
        panic!("the list after disabling")
    };
    assert!(!breakpoints[0].enabled);
    // Enabling resolves it again; the mock reports no image, so that fails and says why.
    assert!(driver.send(Cmd::SetBreakpointEnabled { id, enabled: true }));
    let Update::Message(message) = next(&rx) else {
        panic!("a failed enable says why")
    };
    assert!(message.starts_with("cannot change the breakpoint:"), "{message}");

    assert!(driver.send(Cmd::SetBreakOnPanic(true)));
    assert!(matches!(next(&rx), Update::BreakOnPanic(true)));

    assert!(driver.send(Cmd::DeleteBreakpoint(id)));
    let Update::Breakpoints(breakpoints) = next(&rx) else {
        panic!("the list after deleting")
    };
    assert_eq!(breakpoints.len(), 0, "deleted: {breakpoints:?}");
    assert!(driver.send(Cmd::DeleteBreakpoint(id)));
    let Update::Message(message) = next(&rx) else {
        panic!("deleting an unknown id says why")
    };
    assert!(message.starts_with("cannot change the breakpoint:"), "{message}");

    assert!(driver.send(Cmd::SelectThread(THREAD)));
    let Update::Stopped(snapshot) = next(&rx) else {
        panic!("a thread selection is a snapshot")
    };
    assert!(snapshot.break_on_panic, "the snapshot reads catch panic");
    driver.quit().expect("release");
}

#[test]
fn a_failed_wait_becomes_an_update()
{
    let mock = mock();
    mock.hold_scripted_stops(usize::MAX);
    let (driver, _tx, rx) = drive(session(&mock), None);
    next(&rx);
    assert!(driver.send(Cmd::Resume(ResumeMode::Continue)));
    assert_eq!(label(&next(&rx)), "running");
    for _ in 0..8 {
        mock.fail_next(MockCallKind::Wait, BackendError::Unsupported("wait boom".to_owned()));
    }
    let Update::Lost(message) = next(&rx) else {
        panic!("the failed wait is reported")
    };
    assert!(message.contains("waiting for the program failed"), "{message}");
    assert!(message.contains("can no longer be followed"), "{message}");
    assert!(message.contains("wait boom"), "{message}");
    drop(driver);
}

#[test]
fn a_transient_failed_wait_does_not_lose_the_program()
{
    let mock = mock();
    mock.hold_scripted_stops(usize::MAX);
    let (driver, _tx, rx) = drive(session(&mock), None);
    next(&rx);
    assert!(driver.send(Cmd::Resume(ResumeMode::Continue)));
    assert_eq!(label(&next(&rx)), "running");
    mock.fail_next(MockCallKind::Wait, BackendError::Unsupported("one glitch".to_owned()));
    mock.script(MockStop::new(StopEvent::Interrupted { thread: Some(THREAD) }));
    mock.hold_scripted_stops(0);
    let update = next(&rx);
    assert_eq!(
        label(&update),
        "stopped",
        "transient failure must not lose the program: {update:?}"
    );
    drop(driver);
}

/// Captured output the program wrote before it ran.
struct MemoryCapture;

impl StdioCapture for MemoryCapture
{
    fn open(&mut self) -> io::Result<CaptureEndpoints>
    {
        let stream = |path: &str, text: &'static [u8]| CapturedStream {
            spec: StdioSpec::Path(path.into()),
            reader: Box::new(Cursor::new(text)),
            probe: None,
        };
        Ok(CaptureEndpoints {
            stdout: stream("/capture/stdout", b"one\ntwo\n"),
            stderr: stream("/capture/stderr", b"oops\n"),
            stdin: None,
            launch_guard: Box::new(()),
            handoff: None,
        })
    }
}

/// The program's output reaches the UI as `Output` updates (one per run of output
/// events), all before its exit.
#[test]
fn an_output_burst_becomes_coalesced_output_updates()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let (driver, _tx, rx) = drive(session(&mock), Some(Box::new(MemoryCapture)));
    next(&rx);
    assert!(driver.send(Cmd::Resume(ResumeMode::Continue)));
    let updates = until(&rx, |update| matches!(update, Update::Exited(_)));
    // The readers publish as they read, so output can come before or after `running`;
    // all of it comes before the exit, and never two output updates in a row.
    let labels: Vec<&str> = updates.iter().map(label).collect();
    assert!(labels.contains(&"running"), "{labels:?}");
    assert!(labels.windows(2).all(|pair| pair != ["output", "output"]), "{labels:?}");
    assert_eq!(labels.last(), Some(&"exited"), "{labels:?}");
    let mut stdout = String::new();
    let mut stderr = String::new();
    for update in &updates {
        if let Update::Output(chunks) = update {
            for chunk in chunks {
                match chunk.stream {
                    OutputStream::Stdout => stdout.push_str(&chunk.text),
                    OutputStream::Stderr => stderr.push_str(&chunk.text),
                }
            }
        }
    }
    assert_eq!((stdout.as_str(), stderr.as_str()), ("one\ntwo\n", "oops\n"));
    drop(driver);
}

#[test]
fn consecutive_output_events_become_one_update_in_place()
{
    let out = |text: &str| {
        ControllerEvent::Output(Output {
            stream: OutputStream::Stdout,
            text: text.to_owned(),
        })
    };
    let next = coalesce(vec![
        out("a"),
        out("b"),
        ControllerEvent::OutputDropped { bytes: 9 },
        out("c"),
        ControllerEvent::Stopped(StopEvent::Interrupted { thread: None }),
        ControllerEvent::WaitStopped(ferros_core::DebuggerError::NotRunning),
        out("d"),
        out("e"),
    ]);
    let shape: Vec<String> = next
        .iter()
        .map(|next| match next {
            Next::Send(Update::Output(chunks)) => {
                chunks.iter().map(|chunk| chunk.text.as_str()).collect::<Vec<_>>().join("+")
            }
            Next::Send(update) => label(update).to_owned(),
            Next::Stop(_) => "stop".to_owned(),
            Next::WaitStopped(_) => "wait-stopped".to_owned(),
        })
        .collect();
    assert_eq!(shape, vec!["a+b", "output-dropped", "c", "stop", "wait-stopped", "d+e"]);
}

/// A slow request holds only the driver: the UI channel still delivers input-derived
/// messages, and commands are queued without blocking.
#[test]
fn a_slow_request_does_not_block_the_ui_channel()
{
    let mock = mock();
    let (debugger, _) = Debugger::start(
        session(&mock),
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    let requester = debugger.controller.requester();
    let (tx, rx) = mpsc::channel();
    let driver = Driver::spawn(debugger, tx.clone()).expect("spawn the driver");
    next(&rx);

    // Hold the controller worker until released, so the driver's next request waits.
    let (release, held) = mpsc::channel::<()>();
    let (busy, is_busy) = mpsc::channel();
    let blocker = std::thread::spawn(move || {
        requester
            .with_session(move |_| {
                let _ = busy.send(());
                let _ = held.recv_timeout(TIMEOUT);
            })
            .expect("hold the worker");
    });
    is_busy.recv_timeout(TIMEOUT).expect("the worker is held");
    assert!(driver.send(Cmd::SelectFrame(0)), "queued without blocking");
    assert!(driver.send(Cmd::RunCommand("status".to_owned())));
    assert!(!driver.settled(), "two requests wait");

    // The input thread's messages still reach the UI thread at once.
    tx.send(Msg::Input(Event::Resize(80, 24))).expect("send input");
    match rx.recv_timeout(Duration::from_secs(1)) {
        Ok(Msg::Input(Event::Resize(80, 24))) => {}
        other => panic!("input was blocked behind the slow request: {other:?}"),
    }

    release.send(()).expect("release the worker");
    blocker.join().expect("blocker");
    assert_eq!(label(&next(&rx)), "frame", "the slow request is answered after the hold");
    assert_eq!(label(&next(&rx)), "console");
    let deadline = std::time::Instant::now() + TIMEOUT;
    while !driver.settled() {
        assert!(std::time::Instant::now() < deadline, "never settled after the answers");
        std::thread::yield_now();
    }
    driver.quit().expect("release");
}

#[test]
fn an_expansion_of_an_unknown_variable_is_a_failed_page_with_a_message()
{
    let (session, _mock, _image): (Session, MockBackend, RemoveOnDrop) = dwarf_session();
    let (driver, _tx, rx) = drive(session, None);
    next(&rx);
    assert!(driver.send(Cmd::Expand {
        path: "nope".to_owned(),
        start: 0,
        count: 10,
    }));
    let Update::ChildrenFailed { path, start, message } = next(&rx) else {
        panic!("a failed page, so the pane can ask again")
    };
    assert_eq!((path.as_str(), start), ("nope", 0));
    assert!(message.contains("cannot expand nope"), "{message}");
    drop(driver);
}

/// Startup lines (`--tui -c`) run before the first snapshot; the first that fails becomes
/// a message ahead of it and the lines after it are skipped.
#[test]
fn a_failing_startup_command_becomes_a_message_before_the_first_stop()
{
    let (session, _mock, _image) = dwarf_session();
    let (debugger, _) = Debugger::start(
        session,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    let (tx, rx) = mpsc::channel();
    let startup = ["status", "bogus-command", "break nowhere.rs:1"].map(str::to_owned).to_vec();
    let driver = Driver::spawn_with(debugger, tx, startup).expect("spawn the driver");

    let Update::Message(message) = next(&rx) else {
        panic!("the failing line is reported first")
    };
    assert!(message.contains("startup command `bogus-command` failed"), "{message}");
    assert!(message.contains("unknown command"), "{message}");
    let Update::Stopped(snapshot) = next(&rx) else {
        panic!("then the stop the program is in")
    };
    assert!(snapshot.breakpoints.is_empty(), "the line after the failure was skipped");
    driver.quit().expect("release");
}

/// Start `session` under a driver that first runs `startup`.
fn drive_startup(session: Session, startup: &[&str]) -> (Driver, Receiver<Msg>)
{
    let (debugger, _) = Debugger::start(
        session,
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        None,
    )
    .expect("start");
    let (tx, rx) = mpsc::channel();
    let startup = startup.iter().map(|line| (*line).to_owned()).collect();
    let driver = Driver::spawn_with(debugger, tx, startup).expect("spawn the driver");
    (driver, rx)
}

/// A startup `continue` that runs the program to its end shows the exit, not a stop.
#[test]
fn a_startup_line_that_ends_the_process_shows_the_exit()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 3 }));
    let (driver, rx) = drive_startup(session(&mock), &["continue"]);
    assert_eq!(label(&next(&rx)), "program", "what outlives the program comes first");
    match next(&rx) {
        Update::Exited(StopEvent::Exited { code: 3 }) => {}
        other => panic!("expected the exit, got {other:?}"),
    }
    drop(driver);
}

/// A startup line that ends the process still sends what the panes can show without a
/// stop: the program, its pid and `launched` for the status bar, and the breakpoints the
/// lines set (#959).
#[test]
fn a_startup_line_that_ends_the_process_sends_the_program_and_its_breakpoints()
{
    let (session, mock, _image) = dwarf_session();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let (driver, rx) = drive_startup(session, &["break function", "continue"]);
    let updates = until(&rx, |update| matches!(update, Update::Exited(_)));
    let labels: Vec<&str> = updates.iter().map(label).collect();
    let program = updates
        .iter()
        .find_map(|update| match update {
            Update::Program(program) => Some(program),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no program update before the exit: {labels:?}"));
    assert_eq!(labels.last(), Some(&"exited"), "{labels:?}");
    assert_eq!(program.status.pid, Some(ProcessId::new(42)));
    assert_eq!(program.status.ownership, Some(ProcessOwnership::Launched));
    assert!(
        matches!(program.status.target, Some(Target::Launch(_))),
        "{:?}",
        program.status.target
    );
    assert_eq!(program.breakpoints.len(), 1, "{:?}", program.breakpoints);
    assert!(!labels.contains(&"stopped"), "no stop is recorded: {labels:?}");
    drop(driver);
}

/// Output the program writes while the startup lines run it (`--tui -c continue`) reaches
/// the Output pane ahead of the stop or exit they leave it in.
#[test]
fn output_written_during_the_startup_lines_is_shown()
{
    let mock = mock();
    mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
    let (debugger, _) = Debugger::start(
        session(&mock),
        Target::Launch(LaunchSpec::new("/bin/prog")),
        TEST_TERMINAL_SIGNALS,
        Some(Box::new(MemoryCapture)),
    )
    .expect("start");
    let (tx, rx) = mpsc::channel();
    let driver = Driver::spawn_with(debugger, tx, vec!["continue".to_owned()]).expect("spawn the driver");
    let updates = until(&rx, |update| matches!(update, Update::Exited(_)));
    let mut stdout = String::new();
    for update in &updates {
        if let Update::Output(chunks) = update {
            stdout.extend(
                chunks
                    .iter()
                    .filter(|chunk| chunk.stream == OutputStream::Stdout)
                    .map(|chunk| chunk.text.as_str()),
            );
        }
    }
    let labels: Vec<&str> = updates.iter().map(label).collect();
    assert_eq!(stdout, "one\ntwo\n", "{labels:?}");
    drop(driver);
}

/// `quit`, `q`, `exit` and `detach` are refused before they run: the process stays
/// launched and stopped, and the lines after them are skipped.
#[test]
fn quit_and_detach_are_refused_as_startup_lines_before_they_run()
{
    for line in ["quit", "q", "exit", "detach"] {
        let mock = mock();
        let (driver, rx) = drive_startup(session(&mock), &[line, "break nowhere.rs:1"]);
        let Update::Message(message) = next(&rx) else {
            panic!("`{line}`: the refusal comes first")
        };
        assert!(message.contains(&format!("startup command `{line}` failed")), "{message}");
        let Update::Stopped(snapshot) = next(&rx) else {
            panic!("`{line}`: then the stop the program is still in")
        };
        assert!(snapshot.breakpoints.is_empty(), "`{line}`: the next line was skipped");
        assert!(
            !mock
                .calls()
                .iter()
                .any(|call| matches!(call.kind(), MockCallKind::Kill | MockCallKind::Detach)),
            "`{line}` released the process"
        );
        driver.quit().expect("release");
    }
}

/// `more` reads the stack again for the stop the snapshot belongs to, past the first page.
#[test]
fn more_frames_rereads_the_stack_for_this_stop()
{
    let (session, _mock, _image) = dwarf_session();
    let (driver, _tx, rx) = drive(session, None);
    let Update::Stopped(start) = next(&rx) else {
        panic!("start stop")
    };

    assert!(driver.send(Cmd::MoreFrames));
    let Update::Stack {
        stop_generation,
        frames,
        truncated,
    } = next(&rx)
    else {
        panic!("expected the rest of the stack")
    };
    assert_eq!(stop_generation, start.stop_generation);
    assert!(!frames.is_empty(), "the stack is read");
    assert!(!truncated, "the fixture's stack is shorter than two pages");
    driver.quit().expect("release");
}

#[test]
fn registers_reads_the_thread_registers_for_frame_0_stamped_with_the_stop()
{
    let mock = mock();
    let (driver, _tx, rx) = drive(session(&mock), None);
    let Update::Stopped(start) = next(&rx) else {
        panic!("start stop")
    };

    assert!(driver.send(Cmd::Registers {
        thread: THREAD,
        frame: 0
    }));
    let Update::Registers {
        stop_generation,
        thread,
        frame,
        registers,
    } = next(&rx)
    else {
        panic!("expected registers")
    };
    assert_eq!((stop_generation, thread, frame), (start.stop_generation, THREAD, 0));
    let registers = registers.expect("frame 0's registers are read");
    assert_eq!(registers[0].name, "pc");
    assert_eq!(registers[0].value, 0x1_0000);

    // A frame the stack does not have is an error, not a panic.
    assert!(driver.send(Cmd::Registers {
        thread: THREAD,
        frame: 999
    }));
    let Update::Registers { registers, .. } = next(&rx) else {
        panic!("expected registers")
    };
    assert!(registers.is_err(), "{registers:?}");
    driver.quit().expect("release");
}

#[test]
fn debug_info_images_is_answered_stamped_with_the_stop()
{
    let mock = mock();
    let (driver, _tx, rx) = drive(session(&mock), None);
    let Update::Stopped(start) = next(&rx) else {
        panic!("start stop")
    };

    assert!(driver.send(Cmd::DebugInfoImages));
    let Update::DebugInfoImages { stop_generation, images } = next(&rx) else {
        panic!("expected debug-info images")
    };
    assert_eq!(stop_generation, start.stop_generation);
    assert!(images.is_ok(), "{images:?}");
    driver.quit().expect("release");
}

#[test]
fn listing_reads_the_files_and_functions_stamped_with_the_stop()
{
    let (session, _mock, _image) = dwarf_session();
    let (driver, _tx, rx) = drive(session, None);
    let Update::Stopped(start) = next(&rx) else {
        panic!("start stop")
    };

    assert!(driver.send(Cmd::Listing));
    let Update::Listing {
        stop_generation,
        listing,
    } = next(&rx)
    else {
        panic!("expected the listing")
    };
    assert_eq!(stop_generation, start.stop_generation);
    // The mock image has no line table, so nothing has a line to list; the pty test
    // `tui::open_file` reads a real program's.
    let listing = listing.expect("the listing");
    assert_eq!(listing.total, listing.files.len() + listing.functions.len());
    driver.quit().expect("release");
}

/// Each notice is one Console line, before the update it goes with: the process and the start
/// stop's frame at once, a stop's own at the first stop that has it. A later stop, a frame
/// selected again and a relaunch do not repeat them, and a `:` line prints them as the REPL does.
#[test]
fn notices_reach_the_console_once_and_every_command_line_that_asks()
{
    use crate::notices::tests::{FRAME, PROCESS, STOP, attach};

    let (session, mock, _image) = dwarf_session();
    for _ in 0..3 {
        mock.script(MockStop::new(StopEvent::Signal {
            thread: THREAD,
            signal: 30,
        }));
    }
    let target = Target::Launch(LaunchSpec::new("/bin/prog"));
    let (debugger, _) = Debugger::start(session, target, TEST_TERMINAL_SIGNALS, None).expect("start");
    attach(&debugger.controller);
    let (tx, rx) = mpsc::channel();
    let driver = Driver::spawn(debugger, tx).expect("spawn the driver");
    // Every update up to a stop, a Console one as its text.
    let until_stop = |rx: &Receiver<Msg>| -> Vec<String> {
        until(rx, |update| matches!(update, Update::Stopped(_)))
            .iter()
            .map(|update| match update {
                Update::Console(entry) => entry.output.clone(),
                other => label(other).to_owned(),
            })
            .collect()
    };
    let [process, stop, frame] = [PROCESS, STOP, FRAME].map(|text| format!("{text}\n"));
    assert_eq!(until_stop(&rx), [process.as_str(), &frame, "stopped"]);

    assert!(driver.send(Cmd::Resume(ResumeMode::Continue)));
    assert_eq!(until_stop(&rx), ["running", &stop, "stopped"]);
    assert!(driver.send(Cmd::Resume(ResumeMode::Continue)));
    assert_eq!(until_stop(&rx), ["running", "stopped"]);
    assert!(driver.send(Cmd::SelectFrame(0)));
    assert_eq!(label(&next(&rx)), "frame");

    let console = |rx: &Receiver<Msg>| match next(rx) {
        Update::Console(entry) => entry.output,
        other => panic!("expected a Console entry, got {other:?}"),
    };
    assert!(driver.send(Cmd::RunCommand("locals".to_owned())));
    assert_eq!(console(&rx), format!("x: u8 = 7\n{frame}"));
    assert!(driver.send(Cmd::RunCommand("continue".to_owned())));
    assert_eq!(console(&rx), "", "the resume prints nothing");
    assert_eq!(until_stop(&rx), ["running", "stopped"]);
    let signal = ferros_protocol::stop::describe_signal(30, crate::platform::signal_name(30));
    assert_eq!(console(&rx), format!("stopped: {signal} (thread 7)\n{stop}"));
    assert!(driver.send(Cmd::Relaunch));
    assert_eq!(until_stop(&rx), ["exited", "stopped"]);
    driver.quit().expect("release");
}

/// The first stop a `:` line runs into has its notice in the stop's own lines, once.
#[test]
fn a_command_lines_stop_does_not_repeat_its_notice()
{
    use crate::notices::tests::{STOP, attach};

    let (session, mock, _image) = dwarf_session();
    mock.script(MockStop::new(StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    }));
    let target = Target::Launch(LaunchSpec::new("/bin/prog"));
    let (debugger, _) = Debugger::start(session, target, TEST_TERMINAL_SIGNALS, None).expect("start");
    attach(&debugger.controller);
    let (tx, rx) = mpsc::channel();
    let driver = Driver::spawn(debugger, tx).expect("spawn the driver");
    until(&rx, |update| matches!(update, Update::Stopped(_)));
    assert!(driver.send(Cmd::RunCommand("continue".to_owned())));
    assert!(driver.send(Cmd::RunCommand("threads".to_owned())));
    let updates = until(
        &rx,
        |update| matches!(update, Update::Console(entry) if entry.output.contains("stopped: signal")),
    );
    let notes: usize = updates
        .iter()
        .filter_map(|update| match update {
            Update::Console(entry) => Some(entry.output.matches(STOP).count()),
            _ => None,
        })
        .sum();
    assert_eq!(notes, 1, "{updates:#?}");
    driver.quit().expect("release");
}
